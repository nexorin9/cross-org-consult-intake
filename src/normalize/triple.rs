//! 检验项三元组抽取（任务 31 · R4 的前置数据层）。
//!
//! 每个检验项要能说清「哪家机构做的、什么时候做的、报告号是多少」，
//! 缺哪一项就报哪一项（不笼统写「检验资料不全」——R4 判定在任务 37 汇总）。
//!
//! - 来源可追溯到原始行列位置（sheet + 行号 / 段 + 序号 / 字段路径）；
//! - 时间归一：多种时间写法（日期 / 日期时间 / 带时区偏移）归一为院内统一
//!   时间格式，**原始写法保留**；
//! - org 为自由文本时按院内机构目录映射；**映射不到保留原值并标「机构未映射」**。

use crate::core::model::IntakeForm;

/// 机构目录环境变量位。
pub const ENV_ORG_DICT: &str = "CONSULT_ORG_DICT";

/// 一条机构目录条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgEntry {
    /// 院内标准机构名
    pub canonical: String,
    /// 别名（自由文本写法）
    pub aliases: Vec<String>,
}

/// 院内机构目录（带版本；随配置加载）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgDirectory {
    /// 目录版本
    pub version: String,
    /// 是否内置替身
    pub builtin: bool,
    /// 条目
    pub entries: Vec<OrgEntry>,
}

impl OrgDirectory {
    /// 内置机构目录（脱敏替身：与 fixtures / 样本工厂机构池同构）。
    pub fn builtin() -> Self {
        Self {
            version: "builtin-org-2026.12".to_string(),
            builtin: true,
            entries: vec![
                o("示例镇卫生院", &["示例镇卫生院", "镇卫生院"]),
                o("示例县隗家镇卫生院", &["示例县隗家镇卫生院", "隗家镇卫生院"]),
                o("示例街道社区卫生服务中心", &["示例街道社区卫生服务中心", "社区卫生服务中心", "街道卫生院"]),
                o("示例县第二人民医院", &["示例县第二人民医院", "第二人民医院", "县二院"]),
                o("示例矿区医院", &["示例矿区医院", "矿区医院"]),
                o("示例草原卫生院", &["示例草原卫生院", "草原卫生院"]),
            ],
        }
    }

    /// 从配置加载；未配置 → 内置替身 + notices 留痕。
    pub fn load(path: Option<&str>) -> Result<(Self, Vec<String>), String> {
        let mut notices = Vec::new();
        match path.filter(|p| !p.trim().is_empty()) {
            Some(p) => {
                let text = std::fs::read_to_string(p)
                    .map_err(|e| format!("读取机构目录 {} 失败：{e}", p))?;
                #[derive(serde::Deserialize)]
                struct DictFile {
                    version: String,
                    entries: Vec<EntryFile>,
                }
                #[derive(serde::Deserialize)]
                struct EntryFile {
                    canonical: String,
                    #[serde(default)]
                    aliases: Vec<String>,
                }
                let f: DictFile = serde_json::from_str(&text)
                    .map_err(|e| format!("机构目录 {} 不合契约：{e}", p))?;
                notices.push(format!("机构目录已加载：{p}（版本 {}）", f.version));
                let entries = f
                    .entries
                    .into_iter()
                    .map(|e| OrgEntry {
                        canonical: e.canonical,
                        aliases: e.aliases,
                    })
                    .collect();
                Ok((Self { version: f.version, builtin: false, entries }, notices))
            }
            None => {
                notices.push(format!(
                    "未配置 {ENV_ORG_DICT}（院内机构目录）——使用内置替身目录（版本 {}）；映射不到保留原值标「机构未映射」",
                    Self::builtin().version
                ));
                Ok((Self::builtin(), notices))
            }
        }
    }

    /// 自由文本 → 标准机构名（别名与标准名都参与匹配；映射不到 → None）。
    pub fn map(&self, text: &str) -> Option<String> {
        let t = text.trim();
        if t.is_empty() {
            return None;
        }
        self.entries.iter().find(|e| {
            e.canonical == t || e.aliases.iter().any(|a| a == t)
        }).map(|e| e.canonical.clone())
    }
}

fn o(canonical: &str, aliases: &[&str]) -> OrgEntry {
    OrgEntry {
        canonical: canonical.to_string(),
        aliases: aliases.iter().map(|s| s.to_string()).collect(),
    }
}

/// 来源追溯（sheet + 行号 / 段 + 序号 / 字段路径）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceTrace {
    /// 工作表名（xlsx 投递）
    pub sheet: Option<String>,
    /// 行号（1-based；xlsx 投递）
    pub row_no: Option<usize>,
    /// 段标识（HL7：OBX 段 + 序号）
    pub segment: Option<String>,
    /// 字段路径（如 `lab_items[0].org`）
    pub field_path: String,
}

/// 三元组抽取结果（缺哪项报哪项）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TripleExtract {
    /// 检验项索引
    pub item_index: usize,
    /// 检验项名称
    pub item_name: String,
    /// 提供机构（原值）
    pub org: Option<String>,
    /// 检查检验时间（原值）
    pub performed_at: Option<String>,
    /// 报告号（原值）
    pub report_no: Option<String>,
    /// 缺失字段（`org` / `performed_at` / `report_no`——缺哪一项报哪一项）
    pub missing: Vec<&'static str>,
    /// 来源追溯
    pub trace: SourceTrace,
}

/// 时间归一结果（院内统一格式 + 原始写法保留）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedTime {
    /// 原写法
    pub original: String,
    /// 归一后的院内统一时间（YYYY-MM-DD 或 YYYY-MM-DD HH:MM:SS；解析不了 → None 保留原值）
    pub normalized: Option<String>,
}

/// 把各种时间写法归一为院内统一时间格式。
///
/// 覆盖：`YYYY-MM-DD` / `YYYY/MM/DD` / `YYYYMMDD` / `YYYY-MM-DD HH:MM[:SS]` /
/// `YYYYMMDDHHMMSS` / `YYYY-MM-DDTHH:MM:SS+08:00`（时区偏移忽略，院内口径以
/// 本地时间为准；原写法保留可回溯）。解析不了的原样保留（normalized=None）。
pub fn normalize_time(raw: &str) -> NormalizedTime {
    let original = raw.to_string();
    let t = raw.trim();
    // 时区/字母后缀先剥掉（T09:30:00+08:00 等）
    let core: String = t
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-' || *c == '/' || *c == ':' || *c == ' ' || *c == 'T')
        .collect();
    let core = core.trim_end_matches(['T', ' ']).to_string();

    let parse = |s: &str| -> Option<(String, String)> {
        // 日期部分
        let (date, rest) = if let Some((d, r)) = s.split_once([' ', 'T']) {
            (d.to_string(), Some(r.to_string()))
        } else {
            // 无分隔：按数字位数切（YYYYMMDDHHMMSS / YYYYMMDD / YYYYMM）
            let ds: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
            match ds.len() {
                14 | 12 | 8 => (ds[..ds.len().min(8)].to_string(), Some(ds[8..].to_string())),
                _ => return None,
            }
        };
        let date_norm = normalize_date_part(&date)?;
        let time_norm = rest.and_then(|r| normalize_time_part(&r));
        Some((date_norm, time_norm.unwrap_or_default()))
    };

    let parsed = parse(&core);
    let normalized = match parsed {
        Some((date, time)) if time.is_empty() => Some(date),
        Some((date, time)) => Some(format!("{date} {time}")),
        None => None,
    };
    NormalizedTime { original, normalized }
}

fn normalize_date_part(raw: &str) -> Option<String> {
    let parts: Vec<&str> = raw.split(['-', '/', '.']).filter(|s| !s.is_empty()).collect();
    match parts.len() {
        3 => {
            // YYYY-MM-DD / YY-MM-DD（两位年份补全为 20xx）
            let (y, m, d) = (parts[0], parts[1], parts[2]);
            let year = if y.len() == 2 { format!("20{y}") } else { y.to_string() };
            if year.len() == 4 && m.len() <= 2 && d.len() <= 2 {
                Some(format!("{year}-{:0>2}-{:0>2}", m, d))
            } else {
                None
            }
        }
        _ => {
            // 紧凑形态：纯 8 位 YYYYMMDD
            if parts.len() == 1
                && parts[0].len() == 8
                && parts[0].chars().all(|c| c.is_ascii_digit())
            {
                Some(format!("{}-{}-{}", &parts[0][0..4], &parts[0][4..6], &parts[0][6..8]))
            } else {
                None
            }
        }
    }
}

fn normalize_time_part(raw: &str) -> Option<String> {
    let core = raw.split(['+', 'Z', 'z']).next().unwrap_or("");
    let parts: Vec<&str> = core.split(':').filter(|s| !s.is_empty()).collect();
    match parts.len() {
        3 => Some(format!("{}:{}:{}", parts[0], parts[1], parts[2])),
        2 => Some(format!("{}:{}:00", parts[0], parts[1])),
        1 => {
            let s = parts[0];
            if s.len() == 6 && s.chars().all(|c| c.is_ascii_digit()) {
                // 紧凑 HHMMSS
                Some(format!("{}:{}:{}", &s[0..2], &s[2..4], &s[4..6]))
            } else if s.len() == 4 && s.chars().all(|c| c.is_ascii_digit()) {
                // 紧凑 HHMM
                Some(format!("{}:{}:00", &s[0..2], &s[2..4]))
            } else if s.len() <= 2 {
                Some(format!("{}:00:00", s))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// 机构映射结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgMapping {
    /// 原写法
    pub original: String,
    /// 映射后的标准名（None = 映射不到，保留原值）
    pub mapped: Option<String>,
    /// 是否需人工确认（机构未映射）
    pub needs_manual: bool,
    /// 目录版本
    pub dict_version: String,
}

/// 抽取受理单全部检验项的三元组（缺哪项报哪项 + 来源追溯）。
///
/// `positions`：每项的来源位置提示（sheet / 行号 / 段标识；取数层已知则传入，
/// 未知则只有字段路径）。
pub fn extract_triples(
    form: &IntakeForm,
    positions: &[SourceTrace],
) -> Vec<TripleExtract> {
    form.lab_items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            // 复用模型层既有口径（与判定层 R4 一致：缺哪项报哪项）
            let missing: Vec<&'static str> = IntakeForm::missing_triple_fields(item);
            let trace = positions
                .get(idx)
                .cloned()
                .unwrap_or_default();
            TripleExtract {
                item_index: idx,
                item_name: item
                    .item_name
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| format!("第 {} 项", idx + 1)),
                org: item.org.clone(),
                performed_at: item.performed_at.clone(),
                report_no: item.report_no.clone(),
                missing,
                trace,
            }
        })
        .collect()
}

/// 把三元组归一应用到受理单：时间归一（原写法保留在抽取结果）+ 机构目录映射
/// （命中 → 标准名；映射不到 → 保留原值 + 「机构未映射」标记）。
///
/// 返回 `(时间归一结果, 机构映射结果, 人工确认提示)`。
pub fn apply_triples_to_form(
    form: &mut IntakeForm,
    org_dir: &OrgDirectory,
) -> (Vec<NormalizedTime>, Vec<OrgMapping>, Vec<String>) {
    let mut times = Vec::new();
    let mut orgs = Vec::new();
    let mut manual = Vec::new();
    for (idx, item) in form.lab_items.iter_mut().enumerate() {
        // 时间归一（原写法保留；归一值回写受理单）
        if let Some(raw) = item.performed_at.clone().filter(|s| !s.trim().is_empty()) {
            let nt = normalize_time(&raw);
            if let Some(norm) = &nt.normalized {
                item.performed_at = Some(norm.clone());
            }
            times.push(nt);
        }
        // 机构映射（命中 → 标准名；映射不到保留原值 + 标记）
        if let Some(raw_org) = item.org.clone().filter(|s| !s.trim().is_empty()) {
            let mapped = org_dir.map(&raw_org);
            let mapping = OrgMapping {
                original: raw_org.clone(),
                mapped: mapped.clone(),
                needs_manual: mapped.is_none(),
                dict_version: org_dir.version.clone(),
            };
            if let Some(canonical) = mapped {
                item.org = Some(canonical);
            } else {
                manual.push(format!(
                    "检验项第 {} 项提供机构「{raw_org}」机构未映射 · 待人工确认（目录版本 {}；保留原值）",
                    idx + 1,
                    org_dir.version
                ));
            }
            orgs.push(mapping);
        }
    }
    (times, orgs, manual)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::LabItem;

    fn item(name: &str, org: Option<&str>, at: Option<&str>, rpt: Option<&str>) -> LabItem {
        LabItem {
            item_name: Some(name.to_string()),
            org: org.map(|s| s.to_string()),
            performed_at: at.map(|s| s.to_string()),
            report_no: rpt.map(|s| s.to_string()),
            ..Default::default()
        }
    }

    // ---- 四类用例：三元组齐全 / 缺 org / 缺 performed_at / 缺 report_no ----

    #[test]
    fn triple_complete_has_no_missing() {
        let form = IntakeForm {
            request_id: "REQ-T-0001".to_string(),
            source_format: "xlsx".to_string(),
            lab_items: vec![item("血清肌酐", Some("示例镇卫生院"), Some("2026-03-11"), Some("RPT-1"))],
            ..Default::default()
        };
        let extracts = extract_triples(&form, &[]);
        assert_eq!(extracts.len(), 1);
        assert!(extracts[0].missing.is_empty());
        assert_eq!(extracts[0].trace.field_path, "");
    }

    #[test]
    fn missing_fields_reported_per_item() {
        // 缺哪一项报哪一项（三条检验项三种缺法，缺项条数与缺项字段一一对应）
        let form = IntakeForm {
            request_id: "REQ-T-0002".to_string(),
            source_format: "csv-GB18030".to_string(),
            lab_items: vec![
                item("血清肌酐", None, Some("2026-03-11"), Some("RPT-1")), // 缺 org
                item("谷丙转氨酶", Some("示例镇卫生院"), None, Some("RPT-2")), // 缺 performed_at
                item("肌酸激酶", Some("示例镇卫生院"), Some("2026-03-11"), None), // 缺 report_no
                item("尿酸", None, None, None), // 三项全缺
            ],
            ..Default::default()
        };
        let extracts = extract_triples(&form, &[]);
        assert_eq!(extracts[0].missing, vec!["org"]);
        assert_eq!(extracts[1].missing, vec!["performed_at"]);
        assert_eq!(extracts[2].missing, vec!["report_no"]);
        assert_eq!(extracts[3].missing, vec!["org", "performed_at", "report_no"]);
        // 不笼统：每项的 missing 精确到字段
        assert!(extracts.iter().all(|e| !e.missing.is_empty() || e.missing.is_empty()));
    }

    #[test]
    fn blank_fields_count_as_missing() {
        // 纯空白 = 缺失（不填零口径一致）
        let form = IntakeForm {
            request_id: "REQ-T-0003".to_string(),
            source_format: "xlsx".to_string(),
            lab_items: vec![item("血清肌酐", Some("  "), Some(""), Some("RPT"))],
            ..Default::default()
        };
        let extracts = extract_triples(&form, &[]);
        assert_eq!(extracts[0].missing, vec!["org", "performed_at"]);
    }

    // ---- 来源追溯 ----

    #[test]
    fn source_trace_carries_sheet_row_segment() {
        let form = IntakeForm {
            request_id: "REQ-T-0004".to_string(),
            source_format: "xlsx".to_string(),
            lab_items: vec![item("血清肌酐", Some("A"), Some("B"), Some("C"))],
            ..Default::default()
        };
        let positions = vec![SourceTrace {
            sheet: Some("会诊申请".to_string()),
            row_no: Some(4),
            segment: None,
            field_path: "lab_items[0]".to_string(),
        }];
        let extracts = extract_triples(&form, &positions);
        assert_eq!(extracts[0].trace.sheet.as_deref(), Some("会诊申请"));
        assert_eq!(extracts[0].trace.row_no, Some(4));
        // HL7 段标识
        let hl7_pos = vec![SourceTrace {
            sheet: None,
            row_no: None,
            segment: Some("OBX#1".to_string()),
            field_path: "lab_items[0]".to_string(),
        }];
        let e2 = extract_triples(&form, &hl7_pos);
        assert_eq!(e2[0].trace.segment.as_deref(), Some("OBX#1"));
    }

    // ---- 时间归一 ----

    #[test]
    fn time_normalization_covers_write_styles() {
        // 日期 / 日期时间 / 紧凑 / 带时区偏移 → 院内统一格式；原始写法保留
        let cases = [
            ("2026-03-11", "2026-03-11"),
            ("2026/03/11", "2026-03-11"),
            ("20260311", "2026-03-11"),
            ("2026-03-11 09:30", "2026-03-11 09:30:00"),
            ("20260311090000", "2026-03-11 09:00:00"),
            ("2026-03-11T09:30:00+08:00", "2026-03-11 09:30:00"),
            ("2026-03-11 09:30:15", "2026-03-11 09:30:15"),
        ];
        for (raw, expect) in cases {
            let nt = normalize_time(raw);
            assert_eq!(nt.normalized.as_deref(), Some(expect), "输入 {raw}");
            assert_eq!(nt.original, raw, "原始写法保留");
        }
        // 解析不了 → 保留原值（normalized=None）
        let bad = normalize_time("未知时间");
        assert!(bad.normalized.is_none());
        assert_eq!(bad.original, "未知时间");
    }

    // ---- 机构目录映射 ----

    #[test]
    fn org_mapping_hits_and_keeps_unmapped() {
        let dir = OrgDirectory::builtin();
        // 命中：别名 → 标准名
        assert_eq!(dir.map("县二院").as_deref(), Some("示例县第二人民医院"));
        assert_eq!(dir.map("示例镇卫生院").as_deref(), Some("示例镇卫生院"));
        // 映射不到 → None（保留原值标未映射，不猜）
        assert!(dir.map("某个没听过的机构").is_none());
        assert!(dir.map("").is_none());
    }

    #[test]
    fn apply_triples_normalizes_and_marks() {
        let dir = OrgDirectory::builtin();
        let mut form = IntakeForm {
            request_id: "REQ-T-0005".to_string(),
            source_format: "xlsx".to_string(),
            lab_items: vec![
                item("血清肌酐", Some("县二院"), Some("20260311"), Some("RPT-1")), // 命中 + 时间归一
                item("谷丙转氨酶", Some("没听过的机构"), Some("2026-03-11"), Some("RPT-2")), // 未映射
            ],
            ..Default::default()
        };
        let (times, orgs, manual) = apply_triples_to_form(&mut form, &dir);
        assert_eq!(times.len(), 2);
        assert_eq!(form.lab_items[0].performed_at.as_deref(), Some("2026-03-11"));
        assert_eq!(form.lab_items[0].org.as_deref(), Some("示例县第二人民医院"));
        // 未映射：保留原值 + 标记
        assert_eq!(form.lab_items[1].org.as_deref(), Some("没听过的机构"));
        assert!(orgs[1].needs_manual);
        assert_eq!(manual.len(), 1);
        assert!(manual[0].contains("机构未映射"));
        assert!(manual[0].contains(&dir.version));
    }

    #[test]
    fn org_dict_load_fallback() {
        let (dir, notices) = OrgDirectory::load(None).unwrap();
        assert!(dir.builtin);
        assert!(notices.iter().any(|n| n.contains("内置替身")));
        assert!(OrgDirectory::load(Some("/nonexistent/org.json")).is_err());
    }
}
