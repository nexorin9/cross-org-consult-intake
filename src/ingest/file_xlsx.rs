//! 取数 B（其一）：基层 HIS 导出的 xlsx 会诊申请单。
//!
//! 现场真实形态：表头不是第一行（上面压着标题行与分组行）、单值列用**合并单元格**
//! 纵向压住多行、检验项每行一条、末尾混着空值脏行。
//!
//! 处理纪律：
//! - 多表头：表头行 = 命中已知表头名最多的那一行，其前面的行**记录行号后跳过**；
//! - 合并单元格：单值列**向下填充**（合并区只在上格有值），并保留行号可回溯；
//! - 空值：统一标「缺失」，**绝不**填 `0` / 空串 / 当天日期。
//!
//! ## 实现说明（环境适配，2026-12-20）
//!
//! xlsx 读取为**自写最小实现**（替代原计划的 `calamine` crate）：
//! ZIP 中央目录解析 + `flate2` raw-deflate 解压 + 自写 mini XML 解析
//! （只覆盖 xlsx 机器生成 XML 的结构子集：`<si>/<t>`、`<row>/<c>/<v>/<is>`）。
//! 本机离线构建环境取不到 calamine 依赖子树（详见 progress.txt Task 4）。
//! 对外行为不变：产出与 calamine 等价的 `Vec<Vec<String>>` 单元格网格
//! （空单元格 → 空串，数值单元格 → 原样文本），下游表头识别 / 合并填充逻辑不动。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use flate2::read::DeflateDecoder;

use super::{
    IngestError, IngestMeta, Record, SourceMarker, TruncationMark, build_intake_form,
    canonical_header, missing_core_fields, truncate_cell, SCALAR_FIELDS,
};
use crate::core::model::IntakeForm;

/// 读一份 xlsx 会诊申请单。
pub fn read(path: &Path) -> Result<(IntakeForm, IngestMeta), IngestError> {
    let data = std::fs::read(path).map_err(|e| {
        IngestError::Unreachable(format!("打开工作簿 {} 失败：{e}", path.display()))
    })?;
    let entries = parse_zip_central_directory(&data)?;

    // sharedStrings 可以缺（全 inlineStr 的工作簿）；缺了就是空表
    let shared_strings = match unzip_entry(&data, &entries, "xl/sharedStrings.xml") {
        Ok(bytes) => parse_shared_strings(&String::from_utf8_lossy(&bytes)),
        Err(_) => Vec::new(),
    };
    let (sheet_name, sheet_path) = resolve_first_sheet(&data, &entries)?;
    let sheet_bytes = unzip_entry(&data, &entries, &sheet_path)?;
    let sheet_xml = String::from_utf8_lossy(&sheet_bytes).into_owned();

    let rows = parse_sheet_grid(&sheet_xml, &shared_strings);
    if rows.is_empty() {
        return Err(IngestError::MissingContent(format!(
            "工作表「{sheet_name}」没有任何行"
        )));
    }

    // 1) 找表头行：命中已知表头名最多的那一行
    let mut best_idx: usize = 0;
    let mut best_hits: usize = 0;
    for (i, row) in rows.iter().enumerate() {
        let hits = row
            .iter()
            .filter(|c| !c.is_empty())
            .filter(|c| canonical_header(c).is_some())
            .count();
        if hits > best_hits {
            best_hits = hits;
            best_idx = i;
        }
    }
    if best_hits < 2 {
        return Err(IngestError::Malformed(format!(
            "工作表「{sheet_name}」表头无法识别：没有任何一行能对上已知表头名"
        )));
    }

    // 2) 列 → 内部字段名映射（重名列取第一个，其余记为未知列）
    let mut col_map: Vec<(usize, &'static str)> = Vec::new();
    let mut seen: BTreeMap<&'static str, ()> = BTreeMap::new();
    let mut unknown_columns: Vec<String> = Vec::new();
    for (ci, cell) in rows[best_idx].iter().enumerate() {
        if cell.trim().is_empty() {
            continue;
        }
        match canonical_header(cell) {
            Some(f) => {
                if seen.insert(f, ()).is_none() {
                    col_map.push((ci, f));
                } else {
                    unknown_columns.push(format!("{cell}（重复列）"));
                }
            }
            None => unknown_columns.push(cell.clone()),
        }
    }

    // 缺核心列 → 逐个点名（列名 + 期望含义），不静默跳过、不用默认值顶替（任务 23）
    let present: BTreeSet<&str> = col_map.iter().map(|(_, f)| *f).collect();
    let missing = missing_core_fields(&present);
    if !missing.is_empty() {
        let listed: Vec<String> = missing
            .iter()
            .map(|(f, meaning)| format!("{f}（期望含义：{meaning}）"))
            .collect();
        return Err(IngestError::Malformed(format!(
            "工作表「{sheet_name}」缺核心列 {} 列：{}——不静默跳过、不用默认值顶替；请核对基层导出模板",
            missing.len(),
            listed.join("、")
        )));
    }

    // 3) 数据行 → 记录
    let mut records: Vec<Record> = Vec::new();
    let mut truncations: Vec<TruncationMark> = Vec::new();
    for (ri, row) in rows.iter().enumerate().skip(best_idx + 1) {
        let mut cells: BTreeMap<String, String> = BTreeMap::new();
        for (ci, fname) in &col_map {
            if let Some(v) = row.get(*ci) {
                let v = v.trim();
                if !v.is_empty() {
                    // 超长字段截断并打标（原长可回溯，不静默改数）
                    let v = truncate_cell(fname, v, ri + 1, &mut truncations);
                    cells.insert((*fname).to_string(), v);
                }
            }
        }
        records.push(Record {
            row_no: ri + 1,
            cells,
        });
    }

    // 4) 合并区域解析与来源标记（任务 8：向下填充的值要能回溯原值位置）
    let merged_ranges = parse_merge_ranges(&sheet_xml);
    let mut source_markers: Vec<SourceMarker> = Vec::new();
    for range in &merged_ranges {
        for rec in &records {
            for (col_idx, fname) in &col_map {
                // 只对单值列做标记（合并填充的语义只覆盖单值列；检验列每行一条）
                if !SCALAR_FIELDS.contains(fname) {
                    continue;
                }
                if rec.row_no >= range.row_start
                    && rec.row_no <= range.row_end
                    && *col_idx >= range.col_start
                    && *col_idx <= range.col_end
                {
                    source_markers.push(SourceMarker {
                        sheet: sheet_name.clone(),
                        field: (*fname).to_string(),
                        row_no: rec.row_no,
                        value_row: range.row_start,
                        from_merged_region: true,
                        range_ref: range.reference.clone(),
                    });
                }
            }
        }
    }
    let mut meta = IngestMeta {
        source_format: "xlsx".to_string(),
        encoding: None,
        skipped_header_rows: (1..=best_idx).collect(),
        dirty_rows: Vec::new(),
        unknown_columns,
        merged_ranges: merged_ranges.iter().map(|r| r.reference.clone()).collect(),
        source_markers,
        truncations,
        notices: Vec::new(),
    };
    let (form, dirty_rows) = build_intake_form(records, &meta);
    meta.dirty_rows = dirty_rows;
    Ok((form, meta))
}

/// 合并区域（worksheet XML `<mergeCells><mergeCell ref="A4:A6"/></mergeCells>`）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct MergedRange {
    /// 原始引用（如 `A4:A6`）
    reference: String,
    /// 起始列（0-based）
    col_start: usize,
    /// 结束列（0-based）
    col_end: usize,
    /// 起始行（1-based）
    row_start: usize,
    /// 结束行（1-based）
    row_end: usize,
}

/// 解析合并区域列表（认不出的引用跳过并记录，不静默吞掉整表）。
fn parse_merge_ranges(sheet_xml: &str) -> Vec<MergedRange> {
    let mut ranges = Vec::new();
    for hit in scan_tags(sheet_xml, "mergeCell") {
        let Some(reference) = attr_of(&hit.attrs, "ref") else {
            continue;
        };
        let Some((start, end)) = reference.split_once(':') else {
            continue;
        };
        let (Some(cs), Some(rs)) = (col_index_from_ref(start), row_number_from_ref(start)) else {
            continue;
        };
        let (Some(ce), Some(re_)) = (col_index_from_ref(end), row_number_from_ref(end)) else {
            continue;
        };
        ranges.push(MergedRange {
            reference,
            col_start: cs,
            col_end: ce,
            row_start: rs,
            row_end: re_,
        });
    }
    ranges
}

// ---------------------------------------------------------------- ZIP 解析（最小集）

struct ZipEntry {
    name: String,
    method: u16,
    comp_size: u64,
    local_offset: u64,
}

/// 解析 ZIP 中央目录（EOCD → central directory entries）。
///
/// 只支持 xlsx 实际用到的形态：deflate / stored、非 zip64。
fn parse_zip_central_directory(data: &[u8]) -> Result<Vec<ZipEntry>, IngestError> {
    // EOCD：从尾部向前找 0x06054b50（最多 64KB 注释 + 22 字节固定头）
    let eocd_pos = (data.len().saturating_sub(22 + 0xFFFF)..data.len())
        .rev()
        .find(|&i| {
            data[i..].len() >= 22
                && data[i] == 0x50
                && data[i + 1] == 0x4b
                && data[i + 2] == 0x05
                && data[i + 3] == 0x06
        })
        .ok_or_else(|| {
            IngestError::Malformed("不是合法的 xlsx（找不到 ZIP 结束记录 EOCD）".to_string())
        })?;
    let read_u16 = |off: usize| u16::from_le_bytes([data[off], data[off + 1]]);
    let read_u32 = |off: usize| {
        u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
    };
    let total_entries = read_u16(eocd_pos + 10) as usize;
    let cd_size = read_u32(eocd_pos + 12) as u64;
    let cd_offset = read_u32(eocd_pos + 16) as u64;
    if cd_offset == u32::MAX as u64 || cd_size == u32::MAX as u64 {
        return Err(IngestError::Malformed(
            "zip64 工作簿暂不支持（本轮样例与基层导出均为常规 zip）".to_string(),
        ));
    }
    let cd_start = cd_offset as usize;
    let cd_end = (cd_start + cd_size as usize).min(data.len());

    let mut entries = Vec::with_capacity(total_entries);
    let mut p = cd_start;
    while p + 46 <= cd_end {
        if !(data[p] == 0x50
            && data[p + 1] == 0x4b
            && data[p + 2] == 0x01
            && data[p + 3] == 0x02)
        {
            break;
        }
        let method = u16::from_le_bytes([data[p + 10], data[p + 11]]);
        let comp_size = u32::from_le_bytes([
            data[p + 20],
            data[p + 21],
            data[p + 22],
            data[p + 23],
        ]) as u64;
        let name_len = u16::from_le_bytes([data[p + 28], data[p + 29]]) as usize;
        let extra_len = u16::from_le_bytes([data[p + 30], data[p + 31]]) as usize;
        let comment_len = u16::from_le_bytes([data[p + 32], data[p + 33]]) as usize;
        let local_offset = u32::from_le_bytes([
            data[p + 42],
            data[p + 43],
            data[p + 44],
            data[p + 45],
        ]) as u64;
        let name = String::from_utf8_lossy(&data[p + 46..p + 46 + name_len]).into_owned();
        entries.push(ZipEntry {
            name,
            method,
            comp_size,
            local_offset,
        });
        p += 46 + name_len + extra_len + comment_len;
    }
    if entries.is_empty() {
        return Err(IngestError::Malformed(
            "ZIP 中央目录为空或损坏".to_string(),
        ));
    }
    Ok(entries)
}

/// 解压单个条目（local header → deflate / stored）。
fn unzip_entry(data: &[u8], entries: &[ZipEntry], name: &str) -> Result<Vec<u8>, IngestError> {
    let e = entries
        .iter()
        .find(|e| e.name == name)
        .ok_or_else(|| IngestError::Malformed(format!("工作簿里缺少部件 {name}")))?;
    let off = e.local_offset as usize;
    if off + 30 > data.len() || data[off..off + 4] != [0x50, 0x4b, 0x03, 0x04] {
        return Err(IngestError::Malformed(format!("部件 {name} 的本地文件头损坏")));
    }
    let name_len = u16::from_le_bytes([data[off + 26], data[off + 27]]) as usize;
    let extra_len = u16::from_le_bytes([data[off + 28], data[off + 29]]) as usize;
    let start = off + 30 + name_len + extra_len;
    let end = start + e.comp_size as usize;
    if end > data.len() {
        return Err(IngestError::Malformed(format!("部件 {name} 的数据越界")));
    }
    match e.method {
        0 => Ok(data[start..end].to_vec()),
        8 => {
            let mut decoder = DeflateDecoder::new(&data[start..end]);
            let mut out = Vec::new();
            std::io::Read::read_to_end(&mut decoder, &mut out).map_err(|err| {
                IngestError::Malformed(format!("部件 {name} deflate 解压失败：{err}"))
            })?;
            Ok(out)
        }
        other => Err(IngestError::Malformed(format!(
            "部件 {name} 使用了不支持的压缩方式 {other}"
        ))),
    }
}

/// 解析工作簿：取第一个工作表的名称与部件路径。
fn resolve_first_sheet(data: &[u8], entries: &[ZipEntry]) -> Result<(String, String), IngestError> {
    let workbook = unzip_entry(data, entries, "xl/workbook.xml")?;
    let workbook_xml = String::from_utf8_lossy(&workbook).into_owned();
    let sheets = scan_tags(&workbook_xml, "sheet");
    let first_sheet = sheets
        .first()
        .ok_or_else(|| IngestError::MissingContent("工作簿里没有工作表".to_string()))?;
    let name = attr_of(&first_sheet.attrs, "name").unwrap_or_else(|| "Sheet1".to_string());

    // r:id → 关系文件里的 Target
    let rid = attr_of(&first_sheet.attrs, "r:id");
    let rels = unzip_entry(data, entries, "xl/_rels/workbook.xml.rels").ok();
    if let (Some(rid), Some(rels_bytes)) = (rid, rels) {
        let rels_xml = String::from_utf8_lossy(&rels_bytes).into_owned();
        if let Some(rel) = scan_tags(&rels_xml, "Relationship").into_iter().find(|r| {
            attr_of(&r.attrs, "Id").as_deref() == Some(rid.as_str())
        }) {
            if let Some(target) = attr_of(&rel.attrs, "Target") {
                let path = if target.starts_with('/') {
                    target.trim_start_matches('/').to_string()
                } else {
                    format!("xl/{target}")
                };
                return Ok((name, path));
            }
        }
    }
    // 兜底：openpyxl / Excel 的常规第一表路径
    Ok((name, "xl/worksheets/sheet1.xml".to_string()))
}

// ---------------------------------------------------------------- mini XML 解析

struct TagHit {
    attrs: String,
    content: Option<String>,
}

/// 扫描 xml 里 `<tag ...>...</tag>` 与 `<tag ... />`，按文档顺序返回。
///
/// 只处理 xlsx 机器生成 XML 的实际形态：同名标签不嵌套（`<si>` 内不会有 `<si>`，
/// `<c>` 内不会有 `<c>`），注释与 CDATA 原样保留在 content 里由调用方忽略。
fn scan_tags(xml: &str, tag: &str) -> Vec<TagHit> {
    let mut hits = Vec::new();
    let mut cursor = 0;
    let open_marker = format!("<{tag}");
    let close_marker = format!("</{tag}>");
    while let Some(rel) = xml[cursor..].find(&open_marker) {
        let start = cursor + rel;
        let after = start + open_marker.len();
        // 标签名边界：下一个字符必须是空白、'/' 或 '>'
        let next = xml[after..].chars().next();
        if !matches!(next, Some(c) if c.is_whitespace() || c == '/' || c == '>') {
            cursor = after;
            continue;
        }
        // 找到开标签的 '>'（尊重引号内的 '>'）
        let mut in_quote: Option<char> = None;
        let mut end: Option<usize> = None;
        let mut i = after;
        let bytes = xml.as_bytes();
        while i < bytes.len() {
            let c = bytes[i] as char;
            match in_quote {
                Some(q) => {
                    if c == q {
                        in_quote = None;
                    }
                }
                None => {
                    if c == '"' || c == '\'' {
                        in_quote = Some(c);
                    } else if c == '>' {
                        end = Some(i);
                        break;
                    }
                }
            }
            i += 1;
        }
        let Some(end) = end else {
            break;
        };
        let attrs = xml[after..end].trim().to_string();
        if xml[after..end].trim_end().ends_with('/') {
            // 自闭合
            hits.push(TagHit {
                attrs,
                content: None,
            });
            cursor = end + 1;
            continue;
        }
        // 找闭标签
        match xml[end + 1..].find(&close_marker) {
            Some(close_rel) => {
                let content_start = end + 1;
                let content_end = content_start + close_rel;
                hits.push(TagHit {
                    attrs,
                    content: Some(xml[content_start..content_end].to_string()),
                });
                cursor = content_end + close_marker.len();
            }
            None => break,
        }
    }
    hits
}

/// 从属性串里取 `name="value"`（双引号或单引号）。
fn attr_of(attrs: &str, name: &str) -> Option<String> {
    scan_tags_name_value(attrs, name)
}

fn scan_tags_name_value(attrs: &str, name: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let mut cursor = 0;
    while let Some(rel) = attrs[cursor..].find(name) {
        let key_start = cursor + rel;
        // 键前必须是空白或串首（避免 "rid" 匹配 "r:id" 之类）
        let before_ok = key_start == 0 || bytes[key_start - 1].is_ascii_whitespace();
        let after = key_start + name.len();
        if before_ok && bytes.get(after) == Some(&b'=') {
            let value_start = after + 1;
            let quote_byte = *bytes.get(value_start)?;
            if quote_byte == b'"' || quote_byte == b'\'' {
                // 闭引号是 ASCII 字节，find 不会落在多字节字符内部
                if let Some(close_rel) = attrs[value_start + 1..].find(quote_byte as char) {
                    let value_end = value_start + 1 + close_rel;
                    return Some(attrs[value_start + 1..value_end].to_string());
                }
            }
        }
        cursor = after;
    }
    None
}

/// XML 实体还原（预定义五实体 + 数字字符引用）。
fn xml_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '&' {
            out.push(c);
            continue;
        }
        let mut entity = String::new();
        while let Some(&e) = chars.peek() {
            if e == ';' {
                chars.next();
                break;
            }
            entity.push(e);
            chars.next();
            if entity.len() > 10 {
                break;
            }
        }
        match entity.as_str() {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ => {
                if let Some(hex) = entity.strip_prefix('#') {
                    let cp = if let Some(h) = hex.strip_prefix('x').or(hex.strip_prefix('X')) {
                        u32::from_str_radix(h, 16).ok()
                    } else {
                        hex.parse::<u32>().ok()
                    };
                    if let Some(cp) = cp {
                        if let Some(ch) = char::from_u32(cp) {
                            out.push(ch);
                            continue;
                        }
                    }
                }
                // 不认识的实体原样保留（不静默吞掉）
                out.push('&');
                out.push_str(&entity);
                out.push(';');
            }
        }
    }
    out
}

// ---------------------------------------------------------------- sharedStrings / sheet

/// 解析 xl/sharedStrings.xml → 字符串表（`<si>` 内所有 `<t>` 拼接，含富文本 `<r><t>`）。
fn parse_shared_strings(xml: &str) -> Vec<String> {
    scan_tags(xml, "si")
        .iter()
        .map(|si| {
            let content = si.content.as_deref().unwrap_or("");
            scan_tags(content, "t")
                .iter()
                .map(|t| xml_unescape(t.content.as_deref().unwrap_or("")))
                .collect::<String>()
        })
        .collect()
}

/// 单元格引用 "AB12" → 0-based 列号。
fn col_index_from_ref(r: &str) -> Option<usize> {
    let letters: String = r.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    if letters.is_empty() {
        return None;
    }
    let mut idx = 0usize;
    for c in letters.chars() {
        idx = idx * 26 + (c as usize - 'A' as usize + 1);
    }
    Some(idx - 1)
}

/// 行引用 "AB12" → 1-based 行号。
fn row_number_from_ref(r: &str) -> Option<usize> {
    r.chars()
        .skip_while(|c| c.is_ascii_alphabetic())
        .collect::<String>()
        .parse::<usize>()
        .ok()
}

/// 解析 worksheet XML → 单元格网格（缺失单元格 → 空串，与 calamine 的 Empty 对齐）。
fn parse_sheet_grid(xml: &str, shared: &[String]) -> Vec<Vec<String>> {
    let mut grid: Vec<Vec<String>> = Vec::new();
    for row in scan_tags(xml, "row") {
        let row_no = attr_of(&row.attrs, "r")
            .and_then(|r| row_number_from_ref(&r))
            .unwrap_or_else(|| grid.len() + 1);
        while grid.len() < row_no {
            grid.push(Vec::new());
        }
        let row_cells = &mut grid[row_no - 1];
        for c in scan_tags(row.content.as_deref().unwrap_or(""), "c") {
            let col = attr_of(&c.attrs, "r")
                .and_then(|r| col_index_from_ref(&r))
                .unwrap_or(row_cells.len());
            // 补到 len > col（含 col=0 且行空的情形），再赋值
            while row_cells.len() <= col {
                row_cells.push(String::new());
            }
            let value = cell_value(&c, shared);
            row_cells[col] = value;
        }
    }
    // 网格按最大列宽补齐（下游 row.get(ci) 语义：越界 → None）
    let width = grid.iter().map(|r| r.len()).max().unwrap_or(0);
    for row in grid.iter_mut() {
        row.resize(width, String::new());
    }
    grid
}

/// 单元格取值：按 t 属性分派（s=共享字符串 / inlineStr / str=公式结果 / b=布尔 / 默认=原样）。
fn cell_value(c: &TagHit, shared: &[String]) -> String {
    let content = c.content.as_deref().unwrap_or("");
    let t = attr_of(&c.attrs, "t").unwrap_or_default();
    match t.as_str() {
        "s" => {
            let idx = scan_tags(content, "v")
                .first()
                .and_then(|v| v.content.as_deref())
                .and_then(|s| s.trim().parse::<usize>().ok());
            match idx {
                Some(i) => shared.get(i).cloned().unwrap_or_default(),
                None => String::new(),
            }
        }
        "inlineStr" => scan_tags(content, "is")
            .first()
            .map(|is| {
                scan_tags(is.content.as_deref().unwrap_or(""), "t")
                    .iter()
                    .map(|t| xml_unescape(t.content.as_deref().unwrap_or("")))
                    .collect::<String>()
            })
            .unwrap_or_default(),
        "str" => scan_tags(content, "v")
            .first()
            .map(|v| xml_unescape(v.content.as_deref().unwrap_or("")))
            .unwrap_or_default(),
        "b" => scan_tags(content, "v")
            .first()
            .and_then(|v| v.content.as_deref())
            .map(|s| if s.trim() == "1" { "true" } else { "false" })
            .unwrap_or_default()
            .to_string(),
        _ => scan_tags(content, "v")
            .first()
            .map(|v| xml_unescape(v.content.as_deref().unwrap_or("")))
            .unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fixture_is_config_error_not_panic() {
        let err = read(Path::new("fixtures/does-not-exist.xlsx")).unwrap_err();
        assert_eq!(err.code(), "E_UNREACHABLE");
    }

    #[test]
    fn xml_unescape_covers_entities_and_numeric_refs() {
        assert_eq!(xml_unescape("a &amp; b &lt;c&gt;"), "a & b <c>");
        assert_eq!(xml_unescape("&#26041;&#x65B9;"), "方方");
        assert_eq!(xml_unescape("quot&quot;apos&apos;"), "quot\"apos'");
        assert_eq!(xml_unescape("&unknown;"), "&unknown;", "不认识的实体原样保留");
    }

    #[test]
    fn scan_tags_handles_self_closing_and_quotes() {
        let xml = r#"<row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1"/><c r="C1"><v>a&gt;b</v></c></row>"#;
        let hits = scan_tags(xml, "c");
        assert_eq!(hits.len(), 3);
        assert_eq!(attr_of(&hits[0].attrs, "r").as_deref(), Some("A1"));
        assert!(hits[1].content.is_none(), "自闭合标签无内容");
        assert_eq!(attr_of(&hits[2].attrs, "t"), None);
    }

    #[test]
    fn attr_of_respects_key_boundary() {
        let attrs = r#"r="A1" t="s" rr="x""#;
        assert_eq!(attr_of(attrs, "r").as_deref(), Some("A1"));
        assert_eq!(attr_of(attrs, "t").as_deref(), Some("s"));
        // "rid" 不应被 "r:id" 误匹配（键前必须空白或串首）
        let attrs2 = r#"r:id="rId1""#;
        assert_eq!(attr_of(attrs2, "id"), None);
        assert_eq!(attr_of(attrs2, "r:id").as_deref(), Some("rId1"));
    }

    #[test]
    fn col_row_ref_parsing() {
        assert_eq!(col_index_from_ref("A4"), Some(0));
        assert_eq!(col_index_from_ref("Z4"), Some(25));
        assert_eq!(col_index_from_ref("AA4"), Some(26));
        assert_eq!(row_number_from_ref("AB12"), Some(12));
        assert_eq!(row_number_from_ref("no-digits"), None);
    }

    #[test]
    fn shared_strings_and_grid_roundtrip() {
        let sst = r#"<?xml version="1.0"?><sst><si><t>血清肌酐</t></si><si><r><t>丙氨酸</t></r><r><t>氨基转移酶</t></r></si></sst>"#;
        let shared = parse_shared_strings(sst);
        assert_eq!(shared, vec!["血清肌酐", "丙氨酸氨基转移酶"]);

        let sheet = r#"<sheetData><row r="3"><c r="A3" t="s"><v>0</v></c><c r="B3"><v>96</v></c></row><row r="4"><c r="A4" t="inlineStr"><is><t>乜医师</t></is></c></row></sheetData>"#;
        let grid = parse_sheet_grid(sheet, &shared);
        assert_eq!(grid[2], vec!["血清肌酐", "96"]);
        assert_eq!(grid[3][0], "乜医师");
        assert!(grid[0].is_empty() || grid[0].iter().all(|c| c.is_empty()));
    }

    #[test]
    fn real_fixture_reads_expected_grid() {
        // 真实夹具回归：表头行识别 + 合并单元格空位 + 生僻字（字符串单元格）
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/basic_his_export.xlsx");
        let (form, meta) = read(&path).expect("夹具应能读取");
        assert_eq!(meta.source_format, "xlsx");
        assert_eq!(meta.skipped_header_rows, vec![1, 2], "标题行与分组行应被跳过");
        assert_eq!(form.request_id, "REQ-SAMPLE-0001");
        assert_eq!(form.lab_items.len(), 2, "空值脏行应被排除");
        assert_eq!(
            form.lab_items[0].item_name.as_deref(),
            Some("血清肌酐")
        );
        // 「96 umol/L」值单位同格 → 取数层拆分（与任务 1 竖切口径一致）
        assert_eq!(form.lab_items[0].value.as_deref(), Some("96"));
        assert_eq!(form.lab_items[0].unit.as_deref(), Some("umol/L"));
        assert_eq!(form.lab_items[0].unit_split_applied, Some(true));
        assert_eq!(form.diagnosis_code.as_deref(), Some("N18.9"));
    }

    #[test]
    fn merged_cells_are_parsed_and_marked() {
        // 任务 8：合并区域解析 + 来源标记（sheet + 行号 + 是否来自合并区 + 原值行）
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/basic_his_export.xlsx");
        let (_form, meta) = read(&path).expect("夹具应能读取");
        // 合并区域引用：标题行 A1:R1、单值列纵向合并 A4:A6 … R4:R6
        assert!(meta.merged_ranges.contains(&"A1:R1".to_string()));
        assert!(meta.merged_ranges.contains(&"A4:A6".to_string()));
        assert!(meta.merged_ranges.contains(&"R4:R6".to_string()));
        // 来源标记：第 5 行的 request_id 值来自合并区 A4:A6（原值在第 4 行）
        let m = meta
            .source_markers
            .iter()
            .find(|m| m.field == "request_id" && m.row_no == 5)
            .expect("第 5 行 request_id 应有来源标记");
        assert!(m.from_merged_region, "必须标记来自合并区域");
        assert_eq!(m.value_row, 4, "原值行 = 合并区左上角");
        assert_eq!(m.range_ref, "A4:A6");
        assert_eq!(m.sheet, "会诊申请");
        // 检验列（每行一条）不做单值列标记
        assert!(
            !meta
                .source_markers
                .iter()
                .any(|m| m.field == "item_name"),
            "检验列不应有合并来源标记"
        );
        // 脏行行号 surfaced（第 6 行检验列全空 → 逐行报出，不静默丢弃）
        assert!(
            meta.dirty_rows.contains(&6),
            "空值脏行应逐行报行号：{:?}",
            meta.dirty_rows
        );
    }

    #[test]
    fn null_values_are_marked_missing_not_zero() {
        // 任务 8：空值统一标「缺失」，绝不填 0 / 空串 / 当天日期
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/basic_his_export.xlsx");
        let (form, _meta) = read(&path).expect("夹具应能读取");
        assert!(form.received_at.is_none(), "夹具无「收到时间」列 → 缺失");
        assert!(
            form.invitation.invited_physician.title.is_none(),
            "列在但单元格空 → 缺失（竖切的判定对象）"
        );
        assert!(form.lab_items[0].item_code.is_none());
        assert!(form.lab_items[0].ref_range.is_none());
        // 展示口径：缺失显示「缺失」
        assert_eq!(IntakeForm::display(&form.received_at), "缺失");
        assert_eq!(
            IntakeForm::display(&form.invitation.invited_physician.title),
            "缺失"
        );
    }
}
