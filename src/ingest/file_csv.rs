//! 取数 B（其二）：基层 HIS 导出的 csv（常见 **GB18030** 编码）。
//!
//! 现场真实形态：基层导出的明细 csv 多为 GB18030，姓名与机构名里的生僻字最容易
//! 在解码环节被悄悄换成替换符（U+FFFD）。本模块要求**无损**：
//! 解码后字符与原始字节一一对应。
//!
//! 编码判定顺序：BOM → UTF-8 严格解码 → 回退 GB18030，并把**实际使用的编码**
//! 记进 `source_format` 与日志（不静默兜底）。
//!
//! ## 实现说明（环境适配，2026-12-20）
//!
//! csv 解析为**自写 RFC4180 解析器**（替代原计划的 `csv` crate：本机离线构建
//! 环境取不到该 crate，详见 progress.txt Task 4）。语义对齐：
//! 引号字段还原（含字段内逗号与换行、`""` 转义）、分隔符探测、
//! 空行跳过、列数不符计脏行。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8};

use super::{
    IngestError, IngestMeta, Record, TruncationMark, build_intake_form, canonical_header,
    missing_core_fields, truncate_cell,
};
use crate::core::model::IntakeForm;

/// 读一份 csv 会诊申请明细。
pub fn read(path: &Path) -> Result<(IntakeForm, IngestMeta), IngestError> {
    let bytes = std::fs::read(path).map_err(|e| {
        IngestError::ConfigMissing(format!("读取文件 {} 失败：{e}", path.display()))
    })?;
    let (text, encoding_name, had_errors) = decode_bytes(&bytes);
    if had_errors {
        return Err(IngestError::Malformed(format!(
            "文件 {} 按 {encoding_name} 解码出现非法字节序列，无法无损解码",
            path.display()
        )));
    }

    let delimiter = detect_delimiter(&text);
    let all_records = parse_csv(&text, delimiter)
        .map_err(|e| IngestError::Malformed(format!("csv 解析失败：{e}")))?;
    let mut iter = all_records.into_iter();
    let headers: Vec<String> = match iter.next() {
        Some(h) => h.iter().map(|s| s.trim().to_string()).collect(),
        None => {
            return Err(IngestError::Malformed(
                "文件为空：没有表头行".to_string(),
            ))
        }
    };

    let mut col_map: Vec<(usize, &'static str)> = Vec::new();
    let mut seen: BTreeMap<&'static str, ()> = BTreeMap::new();
    let mut unknown_columns: Vec<String> = Vec::new();
    for (ci, h) in headers.iter().enumerate() {
        if h.is_empty() {
            continue;
        }
        match canonical_header(h) {
            Some(f) => {
                if seen.insert(f, ()).is_none() {
                    col_map.push((ci, f));
                } else {
                    unknown_columns.push(format!("{h}（重复列）"));
                }
            }
            None => unknown_columns.push(h.clone()),
        }
    }
    if col_map.is_empty() {
        return Err(IngestError::Malformed(
            "表头无法识别：没有一列能对上已知表头名".to_string(),
        ));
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
            "缺核心列 {} 列：{}——不静默跳过、不用默认值顶替；请核对基层导出模板",
            missing.len(),
            listed.join("、")
        )));
    }

    let mut records: Vec<Record> = Vec::new();
    let mut dirty_rows: Vec<usize> = Vec::new();
    let mut truncations: Vec<TruncationMark> = Vec::new();
    for (ri, rec) in iter.enumerate() {
        let row_no = ri + 2; // 1-based，含表头行
        if rec.len() != headers.len() {
            dirty_rows.push(row_no);
            eprintln!(
                "[ingest] 脏行第 {row_no} 行：列数 {} ≠ 表头列数 {}（已排除，未静默丢弃）",
                rec.len(),
                headers.len()
            );
            continue;
        }
        let mut cells: BTreeMap<String, String> = BTreeMap::new();
        for (ci, fname) in &col_map {
            let v = rec.get(*ci).map(|s| s.as_str()).unwrap_or("").trim();
            if !v.is_empty() {
                // 超长字段截断并打标（原长可回溯，不静默改数）
                let v = truncate_cell(fname, v, row_no, &mut truncations);
                cells.insert((*fname).to_string(), v);
            }
        }
        records.push(Record {
            row_no,
            cells,
        });
    }

    let mut meta = IngestMeta {
        source_format: format!("csv-{encoding_name}"),
        encoding: Some(encoding_name.to_string()),
        skipped_header_rows: Vec::new(),
        dirty_rows,
        unknown_columns,
        merged_ranges: Vec::new(), // csv 无合并单元格概念
        source_markers: Vec::new(),
        truncations,
        notices: Vec::new(),
    };
    let (form, build_dirty) = build_intake_form(records, &meta);
    // 装配层报的脏行与解析层脏行合并（去重排序，逐行报出，不静默丢弃）
    for r in build_dirty {
        if !meta.dirty_rows.contains(&r) {
            meta.dirty_rows.push(r);
        }
    }
    meta.dirty_rows.sort_unstable();
    Ok((form, meta))
}

/// 解码：按 BOM → UTF-8 严格解码 → GB18030 回退的顺序判定。
///
/// 返回 `(文本, 实际使用的编码名, 是否出现非法字节)`。
pub fn decode_bytes(bytes: &[u8]) -> (String, &'static str, bool) {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        let (s, _, had_errors) = UTF_8.decode(&bytes[3..]);
        return (s.into_owned(), "UTF-8", had_errors);
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let (s, _, had_errors) = UTF_16LE.decode(&bytes[2..]);
        return (s.into_owned(), "UTF-16LE", had_errors);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let (s, _, had_errors) = UTF_16BE.decode(&bytes[2..]);
        return (s.into_owned(), "UTF-16BE", had_errors);
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return (s.to_string(), "UTF-8", false);
    }
    let gb = Encoding::for_label(b"gb18030").expect("GB18030 编码表内置");
    let (s, had_errors) = gb.decode_without_bom_handling(bytes);
    (s.into_owned(), "GB18030", had_errors)
}

/// 分隔符探测：逗号 / 制表符 / 分号，取出现次数最多者。
pub fn detect_delimiter(text: &str) -> u8 {
    let first_line = text.lines().next().unwrap_or("");
    let counts = [b',', b'\t', b';'];
    let mut best = b',';
    let mut best_n = 0usize;
    for c in counts {
        let n = first_line.bytes().filter(|b| *b == c).count();
        if n > best_n {
            best_n = n;
            best = c;
        }
    }
    best
}

/// 自写 RFC4180 解析：文本 → 记录列表（含表头行；空行跳过）。
///
/// 规则：
/// - 字段以分隔符分割；`"` 开头的字段进入引号模式，可含分隔符与换行；
/// - 引号模式内 `""` 还原为字面 `"`；
/// - 行终止符 `\r\n` 或 `\n`；
/// - 未闭合引号 → 返回错误（由调用方归类为格式不合，不静默吞掉）。
pub fn parse_csv(text: &str, delimiter: u8) -> Result<Vec<Vec<String>>, String> {
    let delim = delimiter as char;
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut state = CsvState::default();
    let mut chars = text.chars().peekable();

    while let Some(c) = chars.next() {
        if state.in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    state.field.push('"');
                } else {
                    state.in_quotes = false;
                }
            } else {
                state.field.push(c);
            }
            continue;
        }
        match c {
            '"' if state.field.is_empty() && !state.field_quoted => {
                state.field_quoted = true;
                state.in_quotes = true;
            }
            _ if c == delim => {
                state.record_saw_delim = true;
                state.end_field();
            }
            '\n' => state.end_record(&mut records),
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                state.end_record(&mut records);
            }
            _ => state.field.push(c),
        }
    }
    if state.in_quotes {
        return Err("存在未闭合的引号字段（文件可能被截断）".to_string());
    }
    // 文件末尾没有换行符时，收尾最后一个字段与记录
    if !state.field.is_empty() || state.field_quoted || !state.record.is_empty() {
        state.end_record(&mut records);
    }
    Ok(records)
}

/// csv 解析状态机（字段 / 记录 / 引号 / 空行判定）。
#[derive(Default)]
struct CsvState {
    /// 当前字段 accumulated 文本
    field: String,
    /// 当前记录已完成的字段
    record: Vec<String>,
    /// 是否处于引号模式
    in_quotes: bool,
    /// 本字段是否以引号开始（区分真空行与 `""` 空引号字段行）
    field_quoted: bool,
    /// 本记录是否出现过分隔符
    record_saw_delim: bool,
}

impl CsvState {
    fn end_field(&mut self) {
        self.record.push(std::mem::take(&mut self.field));
        self.field_quoted = false;
    }

    /// 收尾一条记录。真空行跳过（行内无任何字符，与 csv crate 默认行为一致）；
    /// "," 行是 2 个空字段、`""` 行是 1 个空引号字段——都保留，
    /// 交由上层按列数不符计脏行，不静默吞掉。
    fn end_record(&mut self, records: &mut Vec<Vec<String>>) {
        let is_blank_line = !self.record_saw_delim
            && !self.field_quoted
            && self.field.is_empty()
            && self.record.is_empty();
        self.end_field();
        if !is_blank_line {
            records.push(std::mem::take(&mut self.record));
        } else {
            self.record.clear();
        }
        self.record_saw_delim = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gb18030_roundtrip_has_no_replacement_char() {
        // 「请求编号,示例县隗家镇卫生院,示例乜医师,龘,𰻝」的 GB18030 字节
        // （含四字节序列 9A 37 86 37，用于回归四字节 GB18030 字符）
        let bytes: &[u8] = &[
            0xC7, 0xEB, 0xC7, 0xF3, 0xB1, 0xE0, 0xBA, 0xC5, 0x2C, 0xCA, 0xBE, 0xC0, 0xFD, 0xCF,
            0xD8, 0xDA, 0xF3, 0xBC, 0xD2, 0xD5, 0xF2, 0xCE, 0xC0, 0xC9, 0xFA, 0xD4, 0xBA, 0x2C, 0xCA,
            0xBE, 0xC0, 0xFD, 0xD8, 0xBF, 0xD2, 0xBD, 0xCA, 0xA6, 0x2C, 0xFD, 0x93, 0x2C, 0x9A, 0x37,
            0x86, 0x37,
        ];
        let (decoded, enc, had_errors) = decode_bytes(bytes);
        assert_eq!(enc, "GB18030");
        assert!(!had_errors, "GB18030 内容必须能无损解码");
        assert!(!decoded.contains('\u{FFFD}'), "解码后不得出现替换符");
        assert!(decoded.contains("隗家镇"));
        assert!(decoded.contains("乜医师"));
        assert!(decoded.contains('龘'));
        assert!(decoded.contains('𰻝'));
    }

    #[test]
    fn real_fixture_decodes_without_replacement_char() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/basic_his_export_gb18030.csv");
        let bytes = std::fs::read(&path).expect("样例文件应存在");
        let (decoded, enc, had_errors) = decode_bytes(&bytes);
        assert_eq!(enc, "GB18030");
        assert!(!had_errors);
        assert!(!decoded.contains('\u{FFFD}'));
        assert!(decoded.contains("乜医师"));
    }

    #[test]
    fn utf8_is_detected_first() {
        let bytes = "请求编号\nREQ-1\n".as_bytes();
        let (_, enc, _) = decode_bytes(bytes);
        assert_eq!(enc, "UTF-8");
    }

    #[test]
    fn delimiter_detection() {
        assert_eq!(detect_delimiter("a,b,c\n1,2,3"), b',');
        assert_eq!(detect_delimiter("a\tb\tc\n"), b'\t');
        assert_eq!(detect_delimiter("a;b;c\n"), b';');
    }

    #[test]
    fn rfc4180_quoted_fields_with_commas_and_newlines() {
        // 字段内含逗号与换行：按引号规则还原
        let text = "事由,备注\r\n\"慢性肾脏病,合并高血压\",\"第一行\r\n第二行\"\r\n";
        let recs = parse_csv(text, b',').unwrap();
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[1][0], "慢性肾脏病,合并高血压");
        assert_eq!(recs[1][1], "第一行\r\n第二行");
    }

    #[test]
    fn rfc4180_escaped_quotes() {
        let recs = parse_csv("a,\"say \"\"hi\"\"\"\n", b',').unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0][1], "say \"hi\"");
    }

    #[test]
    fn blank_lines_are_skipped_but_empty_fields_kept() {
        // 空行跳过；"," 行是 2 个空字段（不是空行）
        let recs = parse_csv("a,b\n\n1,2\n,\n", b',').unwrap();
        assert_eq!(recs.len(), 3);
        assert_eq!(recs[2], vec!["", ""]);
    }

    #[test]
    fn unclosed_quote_is_an_error_not_silent() {
        let err = parse_csv("a,\"unclosed\n", b',').unwrap_err();
        assert!(err.contains("未闭合"));
    }

    #[test]
    fn semicolon_and_tab_delimiters() {
        let recs = parse_csv("a;b\n1;2\n", b';').unwrap();
        assert_eq!(recs.len(), 2);
        let recs = parse_csv("a\tb\n1\t2\n", b'\t').unwrap();
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[1][1], "2");
    }

    // ---------------------------------------------------------------- 端到端（read 全链路）

    fn temp_csv(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("consult-csv-e2e");
        std::fs::create_dir_all(&dir).ok();
        let p = dir.join(name);
        std::fs::write(&p, bytes).expect("写临时 csv");
        p
    }

    /// 核心列齐备的表头（任务 23：缺核心列会显式报错，端到端样例须带齐）。
    const CORE_HEADER: &str =
        "请求编号,区域患者主索引,邀请事由,目的,时间安排,病历摘要,拟邀请医师专业,技术职务任职资格,检验项目,检验值";

    fn core_row(req: &str, ref_: &str, item: &str, value: &str) -> String {
        format!("{req},{ref_},事由,目的,时间安排,摘要,肾内科,副主任医师,{item},{value}")
    }

    #[test]
    fn utf8_chinese_file_is_not_misdetected_as_gb18030() {
        // UTF-8 被误判的防线：含中文的 UTF-8 文件 → 实际编码记录为 UTF-8
        // （BOM → UTF-8 严格解码 → GB18030 回退的判定顺序可核对）
        let text = format!(
            "{CORE_HEADER}\n{}\n",
            core_row("REQ-U-1", "RP-U-1", "血清肌酐", "96")
        );
        let p = temp_csv("utf8_chinese.csv", text.as_bytes());
        let (form, meta) = read(&p).expect("UTF-8 csv 应能读取");
        assert_eq!(meta.encoding.as_deref(), Some("UTF-8"), "实际编码必须被记录");
        assert_eq!(form.source_format, "csv-UTF-8");
        assert_eq!(form.request_id, "REQ-U-1");
        assert_eq!(form.invitation.invitation_reason.as_deref(), Some("事由"));
        assert_eq!(form.region_patient_ref.as_deref(), Some("RP-U-1"));
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn gb18030_fallback_records_actual_encoding() {
        // GB18030 文件（非法 UTF-8 字节序列）→ 回退探测，实际编码记录为 GB18030
        let text = format!(
            "{CORE_HEADER}\n{}\n",
            core_row("REQ-G-1", "RP-G-1", "血清肌酐", "96")
        );
        let gb = Encoding::for_label(b"gb18030").expect("GB18030 编码表内置");
        let (bytes, _, _) = gb.encode(&text);
        let p = temp_csv("gb18030_fallback.csv", &bytes);
        let (form, meta) = read(&p).expect("GB18030 csv 应能读取");
        assert_eq!(meta.encoding.as_deref(), Some("GB18030"));
        assert_eq!(form.source_format, "csv-GB18030");
        assert_eq!(form.request_id, "REQ-G-1");
        assert_eq!(form.lab_items[0].item_name.as_deref(), Some("血清肌酐"));
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn dirty_rows_report_row_numbers_end_to_end() {
        // 列数不符的行计入脏行并逐行报行号（不静默丢弃）；有效行仍进受理单
        let text = format!(
            "{CORE_HEADER}\n{}\n{}\n{}\n",
            core_row("REQ-D-1", "RP-D-1", "血清肌酐", "96"),
            // 第二数据行缺「检验值」列 → 列数不符 → 脏行（行号 3）
            "REQ-D-1,RP-D-1,事由,目的,时间安排,摘要,肾内科,副主任医师,谷丙转氨酶",
            core_row("REQ-D-1", "RP-D-1", "肌酸激酶", "186"),
        );
        let p = temp_csv("dirty_rows.csv", text.as_bytes());
        let (form, meta) = read(&p).expect("csv 应能读取");
        // 行号 = 记录序号 + 2（含表头行）：第 3 行物理行是列数不符的脏行
        assert_eq!(meta.dirty_rows, vec![3], "脏行行号必须逐行报出");
        assert_eq!(form.lab_items.len(), 2, "有效行不被脏行牵连");
        assert_eq!(form.request_id, "REQ-D-1");
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn tab_and_semicolon_end_to_end() {
        // 制表符与分号分隔自动探测（端到端）
        let tab_header = CORE_HEADER.replace(',', "\t");
        let tab_row = core_row("REQ-T-1", "RP-T-1", "血清肌酐", "96").replace(',', "\t");
        let tab = format!("{tab_header}\n{tab_row}\n");
        let p = temp_csv("tab.csv", tab.as_bytes());
        let (form, _meta) = read(&p).expect("tab csv 应能读取");
        assert_eq!(form.request_id, "REQ-T-1");
        assert_eq!(form.lab_items[0].item_name.as_deref(), Some("血清肌酐"));
        std::fs::remove_file(&p).ok();

        let semi_header = CORE_HEADER.replace(',', ";");
        let semi_row = core_row("REQ-S-1", "RP-S-1", "血清肌酐", "96").replace(',', ";");
        let semi = format!("{semi_header}\n{semi_row}\n");
        let p = temp_csv("semicolon.csv", semi.as_bytes());
        let (form, _meta) = read(&p).expect("分号 csv 应能读取");
        assert_eq!(form.request_id, "REQ-S-1");
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn quoted_fields_with_commas_survive_end_to_end() {
        // 字段内含逗号与引号：按 RFC4180 还原后进受理单
        // 邀请事由字段含逗号 → 引号包裹还原
        let row = format!(
            "REQ-Q-1,RP-Q-1,\"慢性肾脏病,合并高血压\",目的,时间安排,摘要,肾内科,副主任医师,血清肌酐,96"
        );
        let text = format!("{CORE_HEADER}\n{row}\n");
        let p = temp_csv("quoted.csv", text.as_bytes());
        let (form, _meta) = read(&p).expect("引号 csv 应能读取");
        assert_eq!(
            form.invitation.invitation_reason.as_deref(),
            Some("慢性肾脏病,合并高血压")
        );
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn empty_fields_are_missing_not_zero() {
        // 空字段标「缺失」不填 0：列在但单元格空 → None
        let row = "REQ-E-1,,事由,目的,时间安排,摘要,肾内科,副主任医师,血清肌酐,96";
        let text = format!("{CORE_HEADER}\n{row}\n");
        let p = temp_csv("empty_fields.csv", text.as_bytes());
        let (form, _meta) = read(&p).expect("csv 应能读取");
        assert!(form.region_patient_ref.is_none(), "空字段 → 缺失，不填 0/空串");
        assert_eq!(form.request_id, "REQ-E-1");
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn missing_core_columns_are_listed_explicitly() {
        // 任务 23：缺列 → 错误信息逐个列出缺哪几列（列名 + 期望含义），
        // 不静默跳过、不用默认值顶替；文案可读且不含数据值（患者可识别明细）
        let text = "请求编号,检验项目\nREQ-1,血清肌酐\n";
        let p = temp_csv("missing_core.csv", text.as_bytes());
        let err = read(&p).unwrap_err();
        assert_eq!(err.code(), "E_MALFORMED");
        let msg = err.to_string();
        assert!(msg.contains("invitation_reason"), "必须点名缺哪列：{msg}");
        assert!(msg.contains("邀请事由"), "缺列必须带期望含义：{msg}");
        assert!(msg.contains("purpose") && msg.contains("physician_title"));
        assert!(!msg.contains("血清肌酐"), "错误文案不得携带数据值：{msg}");
        assert!(!msg.contains("REQ-1"), "错误文案不得携带单据数据：{msg}");
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn overlong_fields_are_truncated_and_marked() {
        // 任务 23：超长字段 → 截断并打标（字段 + 原长 + 截断后长 + 行号），
        // 截断计数进结果摘要（meta.truncations），不静默改数
        let summary = "患者病情复杂，基层多次处理效果不佳，需上级专科会诊意见。".repeat(40);
        assert!(summary.chars().count() > crate::ingest::MAX_FIELD_LEN);
        let header = "请求编号,邀请事由,目的,时间安排,病历摘要,拟邀请医师,拟邀请医师专业,技术职务任职资格,检验项目,检验值,单位,提供机构,检查检验时间,报告号,诊断名称,诊断代码";
        let row = format!(
            "REQ-L-1,事由,目的,时间安排,{summary},示例医师甲,肾内科,副主任医师,血清肌酐,96,umol/L,示例镇卫生院,2026-03-11,SAMPLE-RPT-L1,慢性肾脏病,N18.9"
        );
        let p = temp_csv("overlong.csv", format!("{header}\n{row}\n").as_bytes());
        let (form, meta) = read(&p).expect("超长字段应能读取（截断保护）");
        assert_eq!(meta.truncations.len(), 1, "截断计数必须进结果摘要");
        let t = &meta.truncations[0];
        assert_eq!(t.field, "record_summary");
        assert_eq!(t.original_len, summary.chars().count());
        assert_eq!(t.truncated_len, crate::ingest::MAX_FIELD_LEN);
        assert_eq!(t.row_no, 2);
        // 受理单里的值已截断（原长可回溯标记）
        assert_eq!(
            form.invitation
                .record_summary
                .as_deref()
                .map(|s| s.chars().count()),
            Some(crate::ingest::MAX_FIELD_LEN)
        );
        std::fs::remove_file(&p).ok();
    }
}
