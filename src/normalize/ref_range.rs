//! 参考区间归一（任务 28 · R10：院内字典 · 经验推断，进待确认清单）。
//!
//! 参考区间按年龄性别分组，跨机构拿来的区间常常缺分组。**缺分组就标
//! 「分组未确认」，不套用默认分组**——套错分组比不归一更危险。
//!
//! 纪律：
//! - 表内区间 → 归一为 `{下限, 上限, 单位, 分组}` 四元组（留痕）；
//! - 表外区间 → **原样保留并标「未归一」**，不按上下限语义猜
//!   （反写如「<0.4 或 >7.0」**不做区间拆分**）；
//! - 分组信息缺失（无年龄 / 性别）→ 标「分组未确认 · 待人工确认」；
//! - 区间表版本随配置加载（`CONSULT_REF_RANGE_DICT`），结论里记录所用表版本。

use crate::core::model::IntakeForm;

use super::alias::{self, AliasOutcome};
use super::dict::LabDict;

/// 区间表环境变量位。
pub const ENV_REF_RANGE_DICT: &str = "CONSULT_REF_RANGE_DICT";

/// 一条区间表条目（按项目码 + 年龄 + 性别分组）。
#[derive(Debug, Clone, PartialEq)]
pub struct RefRangeEntry {
    /// 检验项目字典键
    pub item_key: String,
    /// 年龄分组（如「成人」「儿童」；None = 不限年龄）
    pub age_group: Option<String>,
    /// 性别分组（「男」「女」；None = 不限性别）
    pub sex: Option<String>,
    /// 下限
    pub lower: f64,
    /// 上限
    pub upper: f64,
    /// 单位
    pub unit: String,
}

impl RefRangeEntry {
    /// 分组展示串（四元组的 grouping 字段）。
    pub fn grouping_label(&self) -> String {
        let age = self.age_group.as_deref().unwrap_or("不限年龄");
        let sex = self.sex.as_deref().unwrap_or("不限性别");
        format!("{age}{sex}")
    }
}

/// 区间表（带版本；随配置加载）。
#[derive(Debug, Clone, PartialEq)]
pub struct RefRangeTable {
    /// 表版本（结论里记录所用表版本，便于事后回溯）
    pub version: String,
    /// 条目
    pub entries: Vec<RefRangeEntry>,
    /// 是否内置替身
    pub builtin: bool,
}

impl RefRangeTable {
    /// 内置区间表（脱敏替身：常见项目的分组区间示例；正式数值以院内检验科
    /// 区间表为准——R10 待确认清单登记，不伪装成国家规范）。
    pub fn builtin() -> Self {
        Self {
            version: "builtin-ref-range-2026.12".to_string(),
            builtin: true,
            entries: vec![
                // 血清肌酐：按成人男/成人女/儿童分组（性别与年龄缺一会落「分组未确认」）
                r("LAB-CREA-01", Some("成人"), Some("男"), 57.0, 97.0, "umol/L"),
                r("LAB-CREA-01", Some("成人"), Some("女"), 44.0, 97.0, "umol/L"),
                r("LAB-CREA-01", Some("儿童"), None, 44.0, 66.0, "umol/L"),
                r("LAB-CREA-02", Some("成人"), Some("男"), 57.0, 97.0, "umol/L"),
                r("LAB-CREA-02", Some("成人"), Some("女"), 44.0, 97.0, "umol/L"),
                r("LAB-CREA-02", Some("儿童"), None, 44.0, 66.0, "umol/L"),
                // 血糖 / 转氨酶 / 糖化：单条目不限分组（无分组依赖 → 可直接归一）
                r("LAB-GLU-01", None, None, 3.9, 6.1, "mmol/L"),
                r("LAB-ALT-01", None, None, 0.0, 40.0, "U/L"),
                r("LAB-HBA1C-01", None, None, 4.0, 6.0, "%"),
            ],
        }
    }

    /// 从配置加载；未配置 → 内置替身 + notices 留痕。
    pub fn load(path: Option<&str>) -> Result<(Self, Vec<String>), String> {
        let mut notices = Vec::new();
        match path.filter(|p| !p.trim().is_empty()) {
            Some(p) => {
                let text = std::fs::read_to_string(p)
                    .map_err(|e| format!("读取区间表 {} 失败：{e}", p))?;
                #[derive(serde::Deserialize)]
                struct TableFile {
                    version: String,
                    entries: Vec<EntryFile>,
                }
                #[derive(serde::Deserialize)]
                struct EntryFile {
                    item_key: String,
                    #[serde(default)]
                    age_group: Option<String>,
                    #[serde(default)]
                    sex: Option<String>,
                    lower: f64,
                    upper: f64,
                    unit: String,
                }
                let f: TableFile = serde_json::from_str(&text)
                    .map_err(|e| format!("区间表 {} 不合契约：{e}", p))?;
                notices.push(format!("参考区间表已加载：{p}（版本 {}）", f.version));
                Ok((
                    Self {
                        version: f.version,
                        builtin: false,
                        entries: f
                            .entries
                            .into_iter()
                            .map(|e| RefRangeEntry {
                                item_key: e.item_key,
                                age_group: e.age_group,
                                sex: e.sex,
                                lower: e.lower,
                                upper: e.upper,
                                unit: e.unit,
                            })
                            .collect(),
                    },
                    notices,
                ))
            }
            None => {
                notices.push(format!(
                    "未配置 {ENV_REF_RANGE_DICT}（院内区间表）——使用内置替身区间表（版本 {}）；表外区间一律原样保留标未归一",
                    Self::builtin().version
                ));
                Ok((Self::builtin(), notices))
            }
        }
    }

    /// 按项目键取全部条目（分组匹配在归一时做）。
    pub fn entries_for(&self, item_key: &str) -> Vec<&RefRangeEntry> {
        self.entries
            .iter()
            .filter(|e| e.item_key == item_key)
            .collect()
    }
}

fn r(
    item_key: &str,
    age: Option<&str>,
    sex: Option<&str>,
    lower: f64,
    upper: f64,
    unit: &str,
) -> RefRangeEntry {
    RefRangeEntry {
        item_key: item_key.to_string(),
        age_group: age.map(|s| s.to_string()),
        sex: sex.map(|s| s.to_string()),
        lower,
        upper,
        unit: unit.to_string(),
    }
}

/// 归一后的区间四元组。
#[derive(Debug, Clone, PartialEq)]
pub struct RefRangeQuad {
    /// 下限
    pub lower: f64,
    /// 上限
    pub upper: f64,
    /// 单位
    pub unit: String,
    /// 分组（年龄 + 性别）
    pub grouping: String,
}

/// 区间归一结果（原样保留 + 归一四元组 + 标记）。
#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedRefRange {
    /// 原文（表外原样保留；判定依据可回溯）
    pub original: String,
    /// 归一四元组（None = 未归一）
    pub normalized: Option<RefRangeQuad>,
    /// 是否需人工确认
    pub needs_manual: bool,
    /// 标记文案（「未归一」/「分组未确认 · 待人工确认」）
    pub note: Option<String>,
    /// 所用表版本
    pub table_version: String,
}

/// 参考区间归一。
///
/// `item_key`：检验项目字典键（由别名归因得到；未归因 → 表外处理）。
/// `age_group` / `sex`：患者分组信息（缺失 → 分组未确认路径，不套默认分组）。
pub fn normalize_ref_range(
    raw: &str,
    item_key: Option<&str>,
    age_group: Option<&str>,
    sex: Option<&str>,
    table: &RefRangeTable,
) -> NormalizedRefRange {
    let original = raw.to_string();
    let miss = |note: &str| NormalizedRefRange {
        original: original.clone(),
        normalized: None,
        needs_manual: true,
        note: Some(note.to_string()),
        table_version: table.version.clone(),
    };

    // 反写 / 单侧区间（含 < > 或「或」或上下限倒挂）→ 不做区间拆分、不按语义猜
    if looks_non_interval(&raw) {
        return miss("未归一（反写或单侧区间不做拆分，不按上下限语义猜）");
    }
    // 简单「下限-上限」解析
    let Some((lo_s, hi_s)) = parse_simple_interval(&raw) else {
        return miss("未归一（区间写法不在表内匹配范围，原样保留）");
    };
    let (Ok(lo), Ok(hi)) = (lo_s.parse::<f64>(), hi_s.parse::<f64>()) else {
        return miss("未归一（端点非数值，原样保留）");
    };
    if lo > hi {
        // 上下限反写（如「200-0」）→ 不猜
        return miss("未归一（上下限反写不按语义猜，原样保留）");
    }

    // 表内匹配：项目键 + 分组
    let Some(key) = item_key else {
        return miss("未归一（项目未归因到字典键，区间不套用）");
    };
    let candidates = table.entries_for(key);
    if candidates.is_empty() {
        return miss("未归一（表外项目，原样保留）");
    }
    // 分组匹配：患者分组信息缺失时，只有「不依赖分组」的条目才能直接归一；
    // 依赖分组的条目多于一条 → 分组未确认 · 待人工确认（不套默认分组）
    let grouped: Vec<&RefRangeEntry> = candidates
        .iter()
        .copied()
        .filter(|e| e.age_group.is_some() || e.sex.is_some())
        .collect();
    let ungrouped: Vec<&RefRangeEntry> = candidates
        .iter()
        .copied()
        .filter(|e| e.age_group.is_none() && e.sex.is_none())
        .collect();

    let matched = if age_group.is_none() && sex.is_none() {
        // 无分组信息：只有唯一不限分组条目时才可归一
        if ungrouped.len() == 1 && grouped.is_empty() {
            Some(ungrouped[0])
        } else {
            None // 分组依赖条目存在或无不限分组条目 → 分组未确认
        }
    } else {
        // 有分组信息：按年龄 + 性别筛（唯一命中 → 归一；多条或零条 → 未确认）
        let filtered: Vec<&&RefRangeEntry> = grouped
            .iter()
            .filter(|e| {
                (e.age_group.is_none() || e.age_group.as_deref() == age_group)
                    && (e.sex.is_none() || e.sex.as_deref() == sex)
            })
            .collect();
        if filtered.len() == 1 {
            Some(*filtered[0])
        } else if filtered.is_empty() && ungrouped.len() == 1 {
            Some(ungrouped[0])
        } else {
            None
        }
    };

    match matched {
        Some(e) => NormalizedRefRange {
            original,
            normalized: Some(RefRangeQuad {
                lower: e.lower,
                upper: e.upper,
                unit: e.unit.clone(),
                grouping: e.grouping_label(),
            }),
            needs_manual: false,
            note: None,
            table_version: table.version.clone(),
        },
        None => {
            // 分组信息缺失且表内该项目依赖分组 → 分组未确认 · 待人工确认
            let grouped_count = if grouped.is_empty() {
                ungrouped.len()
            } else {
                grouped.len()
            };
            if grouped_count > 1 || !grouped.is_empty() {
                miss("分组未确认 · 待人工确认（表内该项目区间依赖年龄/性别分组，不套默认分组）")
            } else {
                miss("未归一（表内无匹配分组条目，原样保留）")
            }
        }
    }
}

/// 反写 / 单侧区间判定：含 `<` `>` 或「或」→ 不做区间拆分。
fn looks_non_interval(raw: &str) -> bool {
    raw.contains('<') || raw.contains('>') || raw.contains('或')
}

/// 解析「下限-上限」简单区间（仅当形如 `a-b` 且端点可数值化时）。
fn parse_simple_interval(raw: &str) -> Option<(&str, &str)> {
    let s = raw.trim();
    // 只接受「数字-数字」形态（避免把「0-40 mmol/L」这类带单位后缀的误拆——
    // 带单位后缀的写法由表内匹配承接，此处保守处理）
    let (lo, hi) = s.split_once('-')?;
    let lo = lo.trim();
    let hi = hi.trim();
    if lo.is_empty() || hi.is_empty() {
        return None;
    }
    if !lo.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    if !hi.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    Some((lo, hi))
}

/// 把区间归一应用到受理单：逐检验项「别名归因 → 区间归一」；
/// 表内命中 → 四元组结果留痕；表外 / 分组未确认 → 原样保留 + 人工提示。
///
/// 返回 `(归一结果, 人工确认提示)`——提示进 notices（与缺项清单分开）。
pub fn apply_ref_ranges_to_form(
    form: &mut IntakeForm,
    table: &RefRangeTable,
    lab_dict: &LabDict,
    age_group: Option<&str>,
    sex: Option<&str>,
) -> (Vec<NormalizedRefRange>, Vec<String>) {
    let mut results = Vec::new();
    let mut manual = Vec::new();
    for (idx, item) in form.lab_items.iter().enumerate() {
        let Some(raw) = item.ref_range.clone().filter(|s| !s.trim().is_empty()) else {
            continue; // 区间缺失：不是 R10 归一对象（无区间可归一）
        };
        // 项目归因（别名表唯一命中才取字典键；歧义/字典外 → 表外处理）
        let item_key = item
            .item_name
            .as_deref()
            .and_then(|name| match alias::resolve_alias(name, lab_dict) {
                Some(AliasOutcome::Hit { normalized_key, .. }) => Some(normalized_key),
                _ => None,
            });
        let result = normalize_ref_range(&raw, item_key.as_deref(), age_group, sex, table);
        if result.needs_manual {
            manual.push(format!(
                "检验项第 {} 项参考区间「{raw}」：{}（表版本 {}）",
                idx + 1,
                result.note.as_deref().unwrap_or("待人工确认"),
                result.table_version
            ));
        }
        results.push(result);
    }
    (results, manual)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::LabItem;

    fn table() -> RefRangeTable {
        RefRangeTable::builtin()
    }

    // ---- 表内归一：四元组断言 ----

    #[test]
    fn in_table_range_normalizes_to_quad() {
        let t = table();
        // 血清肌酐(酶法) → LAB-CREA-01；成人男 → 57-97
        let r = normalize_ref_range(
            "57-97",
            Some("LAB-CREA-01"),
            Some("成人"),
            Some("男"),
            &t,
        );
        assert!(!r.needs_manual);
        let q = r.normalized.expect("表内应归一");
        assert_eq!(q.lower, 57.0);
        assert_eq!(q.upper, 97.0);
        assert_eq!(q.unit, "umol/L");
        assert_eq!(q.grouping, "成人男");
        assert_eq!(r.original, "57-97", "原样保留可回溯");
        assert_eq!(r.table_version, t.version, "结论记录表版本");

        // 不限分组项目（血糖）：无分组信息也可归一（唯一不限分组条目）
        let r2 = normalize_ref_range("3.9-6.1", Some("LAB-GLU-01"), None, None, &t);
        assert!(!r2.needs_manual);
        let q2 = r2.normalized.expect("血糖应归一");
        assert_eq!(q2.lower, 3.9);
        assert_eq!(q2.upper, 6.1);
        assert_eq!(q2.grouping, "不限年龄不限性别");
    }

    // ---- 分组未确认：不套默认分组 ----

    #[test]
    fn missing_grouping_marks_unconfirmed_not_defaulted() {
        let t = table();
        // 血清肌酐在表内依赖分组（成人男/成人女/儿童）；患者分组缺失
        // → 分组未确认 · 待人工确认（不套默认分组——套错分组比不归一更危险）
        let r = normalize_ref_range("44-97", Some("LAB-CREA-01"), None, None, &t);
        assert!(r.needs_manual);
        assert_eq!(r.normalized, None, "分组未确认不得给出四元组");
        assert!(r.note.as_deref().unwrap().contains("分组未确认"));
        assert_eq!(r.original, "44-97", "原样保留");

        // 只缺性别（有年龄）→ 成人男/成人女两条仍歧义 → 分组未确认
        let r2 = normalize_ref_range("44-97", Some("LAB-CREA-01"), Some("成人"), None, &t);
        assert!(r2.needs_manual);
        assert!(r2.note.as_deref().unwrap().contains("分组未确认"));
    }

    // ---- 表外与反写：原样保留不猜 ----

    #[test]
    fn reversed_and_single_sided_ranges_are_not_split() {
        let t = table();
        // 反写「<0.4 或 >7.0」→ 不做区间拆分（任务 28 明令）
        let r = normalize_ref_range("<0.4 或 >7.0", Some("LAB-CREA-01"), Some("成人"), Some("男"), &t);
        assert!(r.needs_manual);
        assert_eq!(r.normalized, None);
        assert!(r.note.as_deref().unwrap().contains("未归一"));
        assert_eq!(r.original, "<0.4 或 >7.0");

        // 单侧「>5.1」/「<3.5」→ 未归一
        assert!(normalize_ref_range(">5.1", Some("LAB-GLU-01"), None, None, &t).needs_manual);
        assert!(normalize_ref_range("<3.5", Some("LAB-GLU-01"), None, None, &t).needs_manual);

        // 上下限反写「200-0」→ 不按语义猜
        let rev = normalize_ref_range("200-0", Some("LAB-GLU-01"), None, None, &t);
        assert!(rev.needs_manual);
        assert!(rev.note.as_deref().unwrap().contains("反写"));

        // 表外项目 → 未归一原样保留
        let out = normalize_ref_range("1-2", Some("LAB-UNKNOWN-99"), None, None, &t);
        assert!(out.needs_manual);
        assert!(out.note.as_deref().unwrap().contains("表外"));
    }

    // ---- 端到端应用 ----

    #[test]
    fn apply_to_form_keeps_original_and_queues_manual() {
        let t = table();
        let d = LabDict::builtin();
        let mut form = IntakeForm {
            request_id: "REQ-RR-0001".to_string(),
            source_format: "xlsx".to_string(),
            lab_items: vec![
                LabItem {
                    item_name: Some("空腹血糖".to_string()), // 不限分组 → 可归一
                    ref_range: Some("3.9-6.1".to_string()),
                    ..Default::default()
                },
                LabItem {
                    item_name: Some("血清肌酐(酶法)".to_string()), // 依赖分组 → 分组未确认
                    ref_range: Some("44-97".to_string()),
                    ..Default::default()
                },
                LabItem {
                    item_name: Some("肌酸激酶".to_string()), // 表外项目
                    ref_range: Some("0-200".to_string()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let (results, manual) = apply_ref_ranges_to_form(
            &mut form,
            &t,
            &d,
            Some("成人"),
            Some("男"),
        );
        assert_eq!(results.len(), 3);
        // 血糖：归一成功
        assert!(!results[0].needs_manual);
        assert!(results[0].normalized.is_some());
        // 肌酐（成人男在表内）：归一成功
        assert!(!results[1].needs_manual);
        // 肌酸激酶：表外 → 未归一 + 人工提示
        assert!(results[2].needs_manual);
        assert_eq!(manual.len(), 1);
        assert!(manual[0].contains("表外"));
        // 原文原样保留（受理单 ref_range 不被改写）
        assert_eq!(form.lab_items[0].ref_range.as_deref(), Some("3.9-6.1"));
        assert_eq!(form.lab_items[2].ref_range.as_deref(), Some("0-200"));
    }

    // ---- 配置加载与版本 ----

    #[test]
    fn table_load_fallback_and_version() {
        let (t, notices) = RefRangeTable::load(None).unwrap();
        assert!(t.builtin);
        assert!(notices.iter().any(|n| n.contains("内置替身")));
        assert!(!t.version.is_empty());
        assert!(RefRangeTable::load(Some("/nonexistent/ref_range.json")).is_err());
    }

    #[test]
    fn interval_parser_is_conservative() {
        // 仅「数字-数字」形态参与拆分；带单位后缀/非数值端点保守不拆
        assert!(parse_simple_interval("3.9-6.1").is_some());
        assert!(parse_simple_interval("0-40 U/L").is_none());
        assert!(parse_simple_interval("abc-def").is_none());
        assert!(parse_simple_interval("-5").is_none());
    }
}