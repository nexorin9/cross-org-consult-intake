//! 单位语义归一（任务 25）：同一单位三种写法是跨机构材料最常见的口径差。
//!
//! 归一要留痕：保留 `original_unit` 与 `normalized_unit` 两个字段，判定依据可
//! 回溯到原写法。无法归一的单位**不猜**：保留原值并标「单位未归一 · 待人工
//! 确认」，不静默替换。
//!
//! 归一覆盖：大小写 / 全半角 / 希腊字母变体（μ U+03BC / µ U+00B5 / u）/
//! 前缀别名（毫摩尔 → mmol、微摩尔 → umol）。单位码表随配置加载
//! （`CONSULT_UNIT_DICT`），表外单位走拒识分支，来源标注院内字典版本。

use crate::core::model::{IntakeForm, LabItem};

use super::alias::{self, AliasOutcome};
use super::dict::LabDict;

/// 单位码表环境变量位。
pub const ENV_UNIT_DICT: &str = "CONSULT_UNIT_DICT";

/// 一条单位码表条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitEntry {
    /// 院内单位码（归一目标，如 `umol/L`）
    pub code: String,
    /// 写法变体（大小写 / 全半角 / 希腊字母 / 前缀别名等，归一后比对）
    pub variants: Vec<String>,
}

/// 单位码表（带版本；随配置加载）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitTable {
    /// 码表版本（结论里记录所用表版本，便于事后回溯）
    pub version: String,
    /// 条目
    pub entries: Vec<UnitEntry>,
    /// 是否内置替身（未配置院内码表时降级落点）
    pub builtin: bool,
}

impl UnitTable {
    /// 内置单位码表（脱敏替身：常见检验单位与写法变体）。
    pub fn builtin() -> Self {
        Self {
            version: "builtin-units-2026.12".to_string(),
            builtin: true,
            entries: vec![
                u("umol/L", &["umol/L", "μmol/L", "µmol/L", "UMOL/L", "umol/l", "微摩尔每升", "微摩尔/升", "μmol/l"]),
                u("nmol/L", &["nmol/L", "NMOL/L", "nmol/l", "纳摩尔每升", "纳摩尔/升"]),
                u("mmol/L", &["mmol/L", "MMOL/L", "mmol/l", "毫摩尔每升", "毫摩尔/升", "mM"]),
                u("U/L", &["U/L", "u/L", "IU/L", "U/l", "units/L", "单位每升", "国际单位每升"]),
                u("mIU/L", &["mIU/L", "MIU/L", "mIU/l", "毫国际单位每升", "mu/L"]),
                u("mg/dL", &["mg/dL", "MG/DL", "mg/dl", "毫克每分升"]),
                u("g/L", &["g/L", "G/L", "g/l", "克每升"]),
                u("mg/L", &["mg/L", "MG/L", "mg/l", "毫克每升"]),
                u("%", &["%", "百分比", "percent"]),
                u("10^9/L", &["10^9/L", "×10^9/L", "10*9/L", "个每升", "×10⁹/L"]),
                u("s", &["s", "秒"]),
                u("min", &["min", "分钟"]),
            ],
        }
    }

    /// 从配置加载：`path` 有值 → 读 JSON 码表；否则内置替身（notices 留痕）。
    pub fn load(path: Option<&str>) -> Result<(Self, Vec<String>), String> {
        let mut notices = Vec::new();
        match path.filter(|p| !p.trim().is_empty()) {
            Some(p) => {
                let text = std::fs::read_to_string(p)
                    .map_err(|e| format!("读取单位码表 {} 失败：{e}", p))?;
                #[derive(serde::Deserialize)]
                struct TableFile {
                    version: String,
                    entries: Vec<EntryFile>,
                }
                #[derive(serde::Deserialize)]
                struct EntryFile {
                    code: String,
                    #[serde(default)]
                    variants: Vec<String>,
                }
                let f: TableFile = serde_json::from_str(&text)
                    .map_err(|e| format!("单位码表 {} 不合契约：{e}", p))?;
                notices.push(format!("单位码表已加载：{p}（版本 {}）", f.version));
                Ok((
                    Self {
                        version: f.version,
                        builtin: false,
                        entries: f
                            .entries
                            .into_iter()
                            .map(|e| UnitEntry {
                                code: e.code,
                                variants: e.variants,
                            })
                            .collect(),
                    },
                    notices,
                ))
            }
            None => {
                notices.push(format!(
                    "未配置 {ENV_UNIT_DICT}（院内单位码表）——使用内置替身码表（版本 {}）；表外单位一律拒识不猜",
                    Self::builtin().version
                ));
                Ok((Self::builtin(), notices))
            }
        }
    }
}

fn u(code: &str, variants: &[&str]) -> UnitEntry {
    UnitEntry {
        code: code.to_string(),
        variants: variants.iter().map(|s| s.to_string()).collect(),
    }
}

/// 单位写法归一（比对前）：去空格 / 全角转半角 / 大小写统一 /
/// 希腊字母变体统一（μ U+03BC、µ U+00B5 → u）。
pub fn normalize_unit_form(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        let c = if ('\u{FF01}'..='\u{FF5E}').contains(&c) {
            char::from_u32(c as u32 - 0xFEE0).unwrap_or(c)
        } else {
            c
        };
        let c = match c {
            '\u{03BC}' | '\u{00B5}' => 'u', // 希腊 mu / 微记号 → u
            c if c.is_whitespace() => continue,
            c => c,
        };
        if c.is_ascii_uppercase() {
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// 单位归一结果（留痕两字段：original_unit / normalized_unit）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedUnit {
    /// 原写法（判定依据回溯到原写法）
    pub original_unit: String,
    /// 归一后的院内单位码（None = 未归一）
    pub normalized_unit: Option<String>,
    /// 是否需人工确认（表外单位）
    pub needs_manual: bool,
    /// 标注文案（「单位未归一 · 待人工确认」）
    pub note: Option<String>,
    /// 所用码表版本（来源可标注）
    pub table_version: String,
}

/// 单位语义归一：命中码表 → 归一单位码；表外 → 拒识不猜（保留原值 + 标记）。
pub fn normalize_unit(raw: &str, table: &UnitTable) -> NormalizedUnit {
    let normalized_form = normalize_unit_form(raw);
    let hit = table.entries.iter().find(|e| {
        normalize_unit_form(&e.code) == normalized_form
            || e.variants
                .iter()
                .any(|v| normalize_unit_form(v) == normalized_form)
    });
    match hit {
        Some(e) => NormalizedUnit {
            original_unit: raw.to_string(),
            normalized_unit: Some(e.code.clone()),
            needs_manual: false,
            note: None,
            table_version: table.version.clone(),
        },
        None => NormalizedUnit {
            original_unit: raw.to_string(),
            normalized_unit: None, // 不猜：保留原值
            needs_manual: true,
            note: Some("单位未归一 · 待人工确认".to_string()),
            table_version: table.version.clone(),
        },
    }
}

/// 把单位归一应用到受理单：逐项归一 → 命中替换为单位码（留痕在返回值），
/// 表外**保留原值**并产出人工确认提示（口径问题 ≠ 材料缺项，与缺项清单分开）。
///
/// 返回 `(归一结果列表, 人工确认提示列表)`——原写法可回溯（`original_unit`）。
pub fn apply_units_to_form(
    form: &mut IntakeForm,
    table: &UnitTable,
) -> (Vec<NormalizedUnit>, Vec<String>) {
    let mut results = Vec::new();
    let mut manual = Vec::new();
    for (idx, item) in form.lab_items.iter_mut().enumerate() {
        // 单位缺失（None）不在本层处理：缺失口径由取数层「值单位待人工确认」
        // 与任务 27 的换算拒识承接
        let Some(original) = item.unit.clone().filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        let result = normalize_unit(&original, table);
        if let Some(code) = &result.normalized_unit {
            item.unit = Some(code.clone());
        }
        // 表外 → 保留原值（item.unit 不动）+ 人工确认提示
        if result.needs_manual {
            manual.push(format!(
                "检验项第 {} 项单位「{original}」未归一 · 待人工确认（码表版本 {}；保留原值不猜）",
                idx + 1,
                result.table_version
            ));
        }
        results.push(result);
    }
    (results, manual)
}

/// 检验项单位是否已归一（供判定层引用：未归一项不得被判「合格」——任务 27 闸门）。
pub fn item_unit_unresolved(item: &LabItem, table: &UnitTable) -> bool {
    match item.unit.as_deref() {
        None => false, // 缺失不在本层判（口径见 apply_units_to_form 注释）
        Some(u) => normalize_unit(u, table).needs_manual,
    }
}

// ---------------------------------------------------------------- 单位换算（任务 26）

/// 换算码表环境变量位（系数精度默认 2 位，可配）。
pub const ENV_CONVERSION_DICT: &str = "CONSULT_CONVERSION_DICT";
pub const ENV_CONVERSION_DECIMALS: &str = "CONSULT_CONVERSION_DECIMALS";

/// 一条换算关系（来源与系数逐条登记——事后能解释「这个数为什么被改了」）。
#[derive(Debug, Clone, PartialEq)]
pub struct ConversionEntry {
    /// 源单位码
    pub from_unit: String,
    /// 目标单位码（院内标准）
    pub to_unit: String,
    /// 系数（to = from × factor）
    pub factor: f64,
    /// 规则编号（R9：院内字典 · 经验推断，进待确认清单）
    pub rule_id: String,
    /// 依据来源（字典版本 / 条目说明）
    pub source: String,
    /// 适用项目类别（空 = 不限制；非空且与项目类别不匹配 → 量纲拒识）
    pub applicable_categories: Vec<String>,
}

/// 换算码表（带版本）。
#[derive(Debug, Clone, PartialEq)]
pub struct ConversionTable {
    /// 码表版本（换算留痕的 source 引用）
    pub version: String,
    /// 换算关系
    pub entries: Vec<ConversionEntry>,
    /// 是否内置替身
    pub builtin: bool,
}

impl ConversionTable {
    /// 内置换算码表（脱敏替身：常见浓度单位配对；系数为常用近似口径，
    /// 正式数值以院内检验科字典为准——R9 待确认清单登记）。
    pub fn builtin() -> Self {
        Self {
            version: "builtin-conversions-2026.12".to_string(),
            builtin: true,
            entries: vec![
                c("mg/dL", "mmol/L", 0.0555, &["生化"], "血糖/脂类浓度常用配对（院内检验科字典替身）"),
                c("mg/dL", "umol/L", 88.4, &["生化"], "肌酐等浓度常用配对（院内检验科字典替身）"),
                c("mmol/L", "umol/L", 1000.0, &["生化"], "摩尔前缀配对 mmol→umol"),
                c("umol/L", "mmol/L", 0.001, &["生化"], "摩尔前缀配对 umol→mmol"),
                c("g/L", "mg/L", 1000.0, &[], "质量浓度前缀配对 g→mg"),
                c("mg/L", "g/L", 0.001, &[], "质量浓度前缀配对 mg→g"),
            ],
        }
    }

    /// 从配置加载（`CONSULT_CONVERSION_DICT`）；未配置 → 内置替身 + notices 留痕。
    pub fn load(path: Option<&str>) -> Result<(Self, Vec<String>), String> {
        let mut notices = Vec::new();
        match path.filter(|p| !p.trim().is_empty()) {
            Some(p) => {
                let text = std::fs::read_to_string(p)
                    .map_err(|e| format!("读取换算码表 {} 失败：{e}", p))?;
                #[derive(serde::Deserialize)]
                struct TableFile {
                    version: String,
                    entries: Vec<EntryFile>,
                }
                #[derive(serde::Deserialize)]
                struct EntryFile {
                    from_unit: String,
                    to_unit: String,
                    factor: f64,
                    #[serde(default)]
                    rule_id: Option<String>,
                    #[serde(default)]
                    source: Option<String>,
                    #[serde(default)]
                    applicable_categories: Vec<String>,
                }
                let f: TableFile = serde_json::from_str(&text)
                    .map_err(|e| format!("换算码表 {} 不合契约：{e}", p))?;
                notices.push(format!("换算码表已加载：{p}（版本 {}）", f.version));
                let version = f.version.clone();
                let entries: Vec<ConversionEntry> = f
                    .entries
                    .into_iter()
                    .map(|e| ConversionEntry {
                        from_unit: e.from_unit,
                        to_unit: e.to_unit,
                        factor: e.factor,
                        rule_id: e.rule_id.unwrap_or_else(|| "R9".to_string()),
                        source: e.source.unwrap_or_else(|| format!("配置码表 {}", version)),
                        applicable_categories: e.applicable_categories,
                    })
                    .collect();
                Ok((
                    Self {
                        version,
                        builtin: false,
                        entries,
                    },
                    notices,
                ))
            }
            None => {
                notices.push(format!(
                    "未配置 {ENV_CONVERSION_DICT}（院内换算码表）——使用内置替身码表（版本 {}）；表外配对一律拒识不换算",
                    Self::builtin().version
                ));
                Ok((Self::builtin(), notices))
            }
        }
    }

    /// 查换算配对（from → to）。
    pub fn find(&self, from: &str, to: &str) -> Option<&ConversionEntry> {
        self.entries
            .iter()
            .find(|e| e.from_unit == from && e.to_unit == to)
    }
}

fn c(from: &str, to: &str, factor: f64, cats: &[&str], source: &str) -> ConversionEntry {
    ConversionEntry {
        from_unit: from.to_string(),
        to_unit: to.to_string(),
        factor,
        rule_id: "R9".to_string(),
        source: source.to_string(),
        applicable_categories: cats.iter().map(|s| s.to_string()).collect(),
    }
}

/// 换算结果（四元组留痕 from/to/factor/rule_id/source + 拒识原因结构化）。
#[derive(Debug, Clone, PartialEq)]
pub struct ConversionResult {
    /// 源单位
    pub from: String,
    /// 目标单位
    pub to: String,
    /// 系数
    pub factor: f64,
    /// 规则编号
    pub rule_id: String,
    /// 依据来源
    pub source: String,
    /// 原值（换算前，留痕可回算）
    pub original_value: String,
    /// 换算后的值（拒识时为 None——**不擅自改数**）
    pub converted_value: Option<String>,
    /// 是否拒识
    pub rejected: bool,
    /// 拒识原因（结构化：absent_from_dictionary / dimension_mismatch / non_numeric_value）
    pub reject_reason: Option<String>,
    /// 舍入位数（配置口径）
    pub decimals: usize,
}

/// 换算系数精度（小数位）：默认 2，`CONSULT_CONVERSION_DECIMALS` 可配。
pub fn configured_decimals() -> usize {
    std::env::var(ENV_CONVERSION_DECIMALS)
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|d| *d <= 9)
        .unwrap_or(2)
}

/// 按固定小数位四舍五入，再去尾随零（96000.00 → "96000"；5.555 → "5.56"）。
pub fn round_value(v: f64, decimals: usize) -> String {
    let factor = 10f64.powi(decimals as i32);
    let rounded = (v * factor).round() / factor;
    let s = format!("{rounded:.decimals$}");
    // 去尾随零（保留整数部分）
    if s.contains('.') {
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        trimmed.to_string()
    } else {
        s
    }
}

/// 单位换算算式：字典内配对按系数换算；配对缺失 / 量纲不符 / 非数值 → 拒识
/// （**不换算、不取近似值**——任务 27 的拒识分支在此承接）。
///
/// `item_category`：项目类别（字典条目登记；用于方向与量纲校验——
/// 如 mmol/L → umol/L 但项目不是生化类 → 拒识）。
pub fn convert_value(
    value: &str,
    from: &str,
    to: &str,
    item_category: Option<&str>,
    table: &ConversionTable,
    decimals: usize,
) -> ConversionResult {
    let entry = table.find(from, to);
    let Some(entry) = entry else {
        return ConversionResult {
            from: from.to_string(),
            to: to.to_string(),
            factor: 0.0,
            rule_id: "R9".to_string(),
            source: table.version.clone(),
            original_value: value.to_string(),
            converted_value: None,
            rejected: true,
            reject_reason: Some("absent_from_dictionary".to_string()),
            decimals,
        };
    };
    // 方向与量纲校验：适用类别非空且与项目类别不匹配 → 拒识
    if !entry.applicable_categories.is_empty() {
        if let Some(cat) = item_category {
            if !entry.applicable_categories.iter().any(|c| c == cat) {
                return ConversionResult {
                    from: entry.from_unit.clone(),
                    to: entry.to_unit.clone(),
                    factor: entry.factor,
                    rule_id: entry.rule_id.clone(),
                    source: entry.source.clone(),
                    original_value: value.to_string(),
                    converted_value: None,
                    rejected: true,
                    reject_reason: Some("dimension_mismatch".to_string()),
                    decimals,
                };
            }
        }
    }
    // 非数值 → 拒识（如「阳性」「未检出」），不猜
    let Ok(v) = value.trim().parse::<f64>() else {
        return ConversionResult {
            from: entry.from_unit.clone(),
            to: entry.to_unit.clone(),
            factor: entry.factor,
            rule_id: entry.rule_id.clone(),
            source: entry.source.clone(),
            original_value: value.to_string(),
            converted_value: None,
            rejected: true,
            reject_reason: Some("non_numeric_value".to_string()),
            decimals,
        };
    };
    ConversionResult {
        from: entry.from_unit.clone(),
        to: entry.to_unit.clone(),
        factor: entry.factor,
        rule_id: entry.rule_id.clone(),
        source: entry.source.clone(),
        original_value: value.to_string(),
        converted_value: Some(round_value(v * entry.factor, decimals)),
        rejected: false,
        reject_reason: None,
        decimals,
    }
}

/// 把换算应用到受理单：逐项「归一单位码 → 字典标准单位 → 配对换算」；
/// 命中换算 → 更新值与单位并把四元组留痕写进 `form.unit_conversion_applied`；
/// 表外配对 / 量纲不符 → **拒识不换算**（保留原值，产出结构化拒识提示）。
///
/// 项目未唯一归因（同名不同项 / 字典外 / 模型待确认）→ 不换算（不擅自改数）。
///
/// 返回 [`ConversionApply`]：换算结果 + 提示 + **人工清单条目**（任务 27：
/// 口径问题 ≠ 材料缺项——人工清单与缺项清单分开，落 `out/manual_queue.csv`）。
pub fn convert_form_units(
    form: &mut IntakeForm,
    unit_table: &UnitTable,
    conv_table: &ConversionTable,
    lab_dict: &LabDict,
    decimals: usize,
) -> ConversionApply {
    let mut results = Vec::new();
    let mut notices = Vec::new();
    let mut manual_queue: Vec<ManualQueueEntry> = Vec::new();
    for (idx, item) in form.lab_items.iter_mut().enumerate() {
        let Some(unit_raw) = item.unit.clone().filter(|s| !s.trim().is_empty()) else {
            continue; // 单位缺失：任务 27 的拒识转人工承接，不在换算层猜
        };
        // 1) 单位写法归一 → 码
        let normalized = normalize_unit(&unit_raw, unit_table);
        let Some(from_code) = normalized.normalized_unit.clone() else {
            notices.push(format!(
                "检验项第 {} 项单位「{unit_raw}」未归一 · 不换算（码表版本 {}）",
                idx + 1,
                normalized.table_version
            ));
            manual_queue.push(ManualQueueEntry {
                request_id: form.request_id.clone(),
                item_name: item
                    .item_name
                    .clone()
                    .unwrap_or_else(|| format!("第 {} 项", idx + 1)),
                from_unit: unit_raw.clone(),
                to_unit: None,
                reason: "unit_unresolved".to_string(),
                detail: format!(
                    "单位「{unit_raw}」未归一 · 待人工确认（码表版本 {}；保留原值不猜）",
                    normalized.table_version
                ),
            });
            continue;
        };
        // 2) 项目唯一归因（字典命中）→ 标准单位与类别
        let Some(item_name) = item.item_name.clone().filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        let entry = match alias::resolve_alias(&item_name, lab_dict) {
            Some(AliasOutcome::Hit { normalized_key, .. }) => {
                lab_dict.entries.iter().find(|e| e.key == normalized_key)
            }
            Some(AliasOutcome::Ambiguous { .. }) => {
                notices.push(format!(
                    "检验项「{item_name}」同名不同项 · 不换算（待人工确认归因后再议）"
                ));
                manual_queue.push(ManualQueueEntry {
                    request_id: form.request_id.clone(),
                    item_name: item_name.clone(),
                    from_unit: from_code.clone(),
                    to_unit: None,
                    reason: "item_ambiguous".to_string(),
                    detail: format!(
                        "「{item_name}」同名不同项 · 项目归因待人工确认，不换算（不擅自改数）"
                    ),
                });
                None
            }
            _ => {
                notices.push(format!(
                    "检验项「{item_name}」字典未唯一归因 · 不换算（待人工确认）"
                ));
                manual_queue.push(ManualQueueEntry {
                    request_id: form.request_id.clone(),
                    item_name: item_name.clone(),
                    from_unit: from_code.clone(),
                    to_unit: None,
                    reason: "item_not_in_dict".to_string(),
                    detail: format!(
                        "「{item_name}」字典未唯一归因（模型归并待人工确认或字典外）· 不换算（不擅自改数）"
                    ),
                });
                None
            }
        };
        let Some(entry) = entry else { continue };
        let Some(to_code) = entry.unit.clone() else {
            continue; // 字典未登记标准单位 → 不换算
        };
        if from_code == to_code {
            continue; // 已是标准单位 → 无需换算
        }
        // 3) 配对换算（四元组留痕）
        let result = convert_value(
            item.value.as_deref().unwrap_or(""),
            &from_code,
            &to_code,
            entry.category.as_deref(),
            conv_table,
            decimals,
        );
        if !result.rejected {
            item.value = result.converted_value.clone();
            item.unit = Some(to_code.clone());
            form.unit_conversion_applied.push(crate::core::model::UnitConversion {
                from: result.from.clone(),
                to: result.to.clone(),
                factor: result.factor,
                rule_id: result.rule_id.clone(),
                source: result.source.clone(),
            });
        } else {
            notices.push(format!(
                "检验项「{item_name}」单位换算拒识：{} → {}（原因 {}）——保留原值不换算",
                result.from,
                result.to,
                result.reject_reason.as_deref().unwrap_or("unknown")
            ));
            manual_queue.push(ManualQueueEntry {
                request_id: form.request_id.clone(),
                item_name: item_name.clone(),
                from_unit: result.from.clone(),
                to_unit: Some(result.to.clone()),
                reason: result
                    .reject_reason
                    .clone()
                    .unwrap_or_else(|| "unknown".to_string()),
                detail: format!(
                    "换算拒识 {} → {}（原因 {}；原值 {} 保留不擅自改数）",
                    result.from,
                    result.to,
                    result.reject_reason.as_deref().unwrap_or("unknown"),
                    result.original_value
                ),
            });
        }
        results.push(result);
    }
    ConversionApply {
        results,
        notices,
        manual_queue,
    }
}

/// 人工确认清单条目（结构化拒识原因：可统计可核对；落 `out/manual_queue.csv`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualQueueEntry {
    /// 来源 request_id（区域平台主键）
    pub request_id: String,
    /// 检验项名称（字段名）
    pub item_name: String,
    /// 源单位（原写法或归一码）
    pub from_unit: String,
    /// 目标单位（字典标准单位；归因未定时为 None）
    pub to_unit: Option<String>,
    /// 拒识原因（结构化：absent_from_dictionary / dimension_mismatch /
    /// non_numeric_value / unit_unresolved / item_ambiguous / item_not_in_dict）
    pub reason: String,
    /// 可读说明
    pub detail: String,
}

/// 换算应用结果：换算结果 + 提示 + 人工清单。
pub struct ConversionApply {
    /// 逐项换算结果（含拒识）
    pub results: Vec<ConversionResult>,
    /// 提示（进取数/归并元信息 notices）
    pub notices: Vec<String>,
    /// 人工清单条目（与缺项清单分开：口径问题 ≠ 材料缺项）
    pub manual_queue: Vec<ManualQueueEntry>,
}

/// 口径闸门（任务 27）：受理单是否存在未决单位项。
///
/// 人工确认完成前，该检验项**不得被判为「合格」**，也不得被静默丢弃——
/// 仍出现在受理单上并带标记（原值保留 + 人工清单在案）。判定层与渲染层
/// 经本函数与人工清单引用该闸门。
pub fn has_unresolved_units(apply: &ConversionApply) -> bool {
    !apply.manual_queue.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> UnitTable {
        UnitTable::builtin()
    }

    // ---- 归一用例：大小写 / 全半角 / 希腊字母变体 / 前缀别名 ----

    #[test]
    fn case_variants_normalize() {
        for raw in ["umol/L", "UMOL/L", "uMoL/l", "Umol/L"] {
            let r = normalize_unit(raw, &table());
            assert_eq!(r.normalized_unit.as_deref(), Some("umol/L"), "{raw}");
            assert!(!r.needs_manual);
        }
    }

    #[test]
    fn fullwidth_variants_normalize() {
        // 全角字母与斜杠（Ｕ／Ｌ）→ 半角后归一
        let r = normalize_unit("ＵＭＯＬ／Ｌ", &table());
        assert_eq!(r.normalized_unit.as_deref(), Some("umol/L"));
    }

    #[test]
    fn greek_letter_variants_normalize() {
        // μ（U+03BC）/ µ（U+00B5 MICRO SIGN）/ u 三种写法归一到同一单位码
        let mu = normalize_unit("μmol/L", &table());
        let micro = normalize_unit("µmol/L", &table());
        let u_form = normalize_unit("umol/L", &table());
        assert_eq!(mu.normalized_unit.as_deref(), Some("umol/L"));
        assert_eq!(micro.normalized_unit.as_deref(), Some("umol/L"));
        assert_eq!(u_form.normalized_unit.as_deref(), Some("umol/L"));
        // 归一化函数本身：希腊 mu 两种码位统一为 u
        assert_eq!(normalize_unit_form("μ"), "u");
        assert_eq!(normalize_unit_form("µ"), "u");
    }

    #[test]
    fn prefix_aliases_normalize() {
        // 前缀别名：毫摩尔 → mmol、微摩尔 → umol
        assert_eq!(
            normalize_unit("毫摩尔每升", &table()).normalized_unit.as_deref(),
            Some("mmol/L")
        );
        assert_eq!(
            normalize_unit("微摩尔/升", &table()).normalized_unit.as_deref(),
            Some("umol/L")
        );
        assert_eq!(
            normalize_unit("毫国际单位每升", &table()).normalized_unit.as_deref(),
            Some("mIU/L")
        );
    }

    // ---- 未归一用例：原值保留 + 标记，不静默替换 ----

    #[test]
    fn unknown_unit_is_not_silently_replaced() {
        let r = normalize_unit("xyz/L", &table());
        assert_eq!(r.normalized_unit, None, "表外单位不猜");
        assert!(r.needs_manual);
        assert_eq!(r.note.as_deref(), Some("单位未归一 · 待人工确认"));
        assert_eq!(r.original_unit, "xyz/L", "原写法留痕可回溯");
        assert!(!r.table_version.is_empty(), "来源标注码表版本");
    }

    #[test]
    fn apply_to_form_replaces_hit_keeps_miss_with_notice() {
        let t = table();
        let mut form = IntakeForm {
            request_id: "REQ-U-0001".to_string(),
            source_format: "xlsx".to_string(),
            lab_items: vec![
                LabItem {
                    item_name: Some("血清肌酐".to_string()),
                    unit: Some("UMOL/L".to_string()), // 命中 → 替换为码
                    ..Default::default()
                },
                LabItem {
                    item_name: Some("肌酸激酶".to_string()),
                    unit: Some("自定义单位X".to_string()), // 表外 → 保留原值 + 标记
                    ..Default::default()
                },
                LabItem {
                    item_name: Some("空腹血糖".to_string()),
                    unit: None, // 缺失不在本层处理
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let (results, manual) = apply_units_to_form(&mut form, &t);
        assert_eq!(results.len(), 2, "缺失单位项不进归一结果");
        assert_eq!(form.lab_items[0].unit.as_deref(), Some("umol/L"));
        assert_eq!(
            form.lab_items[1].unit.as_deref(),
            Some("自定义单位X"),
            "表外单位保留原值不静默替换"
        );
        assert!(form.lab_items[2].unit.is_none());
        assert_eq!(manual.len(), 1);
        assert!(manual[0].contains("自定义单位X"));
        assert!(manual[0].contains("待人工确认"));
        // 未归一判定（任务 27 闸门引用）
        assert!(item_unit_unresolved(&form.lab_items[1], &t));
        assert!(!item_unit_unresolved(&form.lab_items[0], &t));
        assert!(!item_unit_unresolved(&form.lab_items[2], &t));
    }

    // ---- 码表加载与版本 ----

    #[test]
    fn table_load_fallback_and_version() {
        let (t, notices) = UnitTable::load(None).unwrap();
        assert!(t.builtin);
        assert!(notices.iter().any(|n| n.contains("内置替身")));
        assert!(!t.version.is_empty());
        // 配置加载的码表版本进归一结果（来源可标注）
        let r = normalize_unit("UMOL/L", &t);
        assert_eq!(r.table_version, t.version);
        // 坏路径 → 显式报错不静默兜底
        assert!(UnitTable::load(Some("/nonexistent/unit_dict.json")).is_err());
    }

    // ---- 任务 26：换算算式与系数 ----

    fn conv_table() -> ConversionTable {
        ConversionTable::builtin()
    }

    #[test]
    fn conversion_keeps_quad_trace_and_value() {
        // 换算留痕四元组：from / to / factor / rule_id + source，可回算核对
        let t = conv_table();
        let r = convert_value("126", "mg/dL", "mmol/L", Some("生化"), &t, 2);
        assert!(!r.rejected);
        assert_eq!(r.converted_value.as_deref(), Some("6.99")); // 126 × 0.0555 = 6.993 → 6.99
        assert_eq!(r.from, "mg/dL");
        assert_eq!(r.to, "mmol/L");
        assert!((r.factor - 0.0555).abs() < 1e-9);
        assert_eq!(r.rule_id, "R9");
        assert!(!r.source.is_empty(), "source 标注来源");
        assert_eq!(r.original_value, "126", "原值留痕");
    }

    #[test]
    fn boundary_factors_1000_and_0001_precision() {
        let t = conv_table();
        // 系数 1000：mmol/L → umol/L（2 位小数 → 5600，尾随零去除）
        let up = convert_value("5.6", "mmol/L", "umol/L", Some("生化"), &t, 2);
        assert_eq!(up.converted_value.as_deref(), Some("5600"));
        // 系数 0.001：umol/L → mmol/L（3 位小数 → 0.096 精确保留）
        let down = convert_value("96", "umol/L", "mmol/L", Some("生化"), &t, 3);
        assert_eq!(down.converted_value.as_deref(), Some("0.096"));
        // 精度配置行为：同一原值按配置小数位四舍五入
        assert_eq!(round_value(5.5554, 3), "5.555");
        assert_eq!(round_value(5.5554, 2), "5.56");
        // 默认精度 2 位（未配置时）
        assert_eq!(configured_decimals(), 2, "未配置时默认 2 位");
    }

    #[test]
    fn dimension_mismatch_is_rejected_not_converted() {
        // 方向与量纲不符：mmol/L → umol/L 限「生化」，免疫类项目 → 拒识不换算
        let t = conv_table();
        let r = convert_value("5.6", "mmol/L", "umol/L", Some("免疫"), &t, 2);
        assert!(r.rejected);
        assert_eq!(r.reject_reason.as_deref(), Some("dimension_mismatch"));
        assert_eq!(r.converted_value, None, "拒识不改数");
        assert_eq!(r.original_value, "5.6");
        // 类别为空（未登记）→ 不做量纲校验（配置缺失不静默通过也不误拒：
        // 无类别信息时按配对执行，notices 由调用方留痕）
        let r2 = convert_value("5.6", "mmol/L", "umol/L", None, &t, 2);
        assert!(!r2.rejected);
    }

    #[test]
    fn absent_pair_and_non_numeric_are_rejected() {
        let t = conv_table();
        // 表外配对 → 拒识（结构化原因 absent_from_dictionary）
        let r = convert_value("23", "U/L", "mmol/L", Some("生化"), &t, 2);
        assert!(r.rejected);
        assert_eq!(r.reject_reason.as_deref(), Some("absent_from_dictionary"));
        assert_eq!(r.converted_value, None);
        // 非数值（「阳性」「未检出」）→ 拒识不猜
        let r2 = convert_value("阳性", "mg/dL", "mmol/L", Some("生化"), &t, 2);
        assert!(r2.rejected);
        assert_eq!(r2.reject_reason.as_deref(), Some("non_numeric_value"));
        assert_eq!(r2.original_value, "阳性");
    }

    #[test]
    fn round_value_trims_trailing_zeros() {
        assert_eq!(round_value(96000.0, 2), "96000");
        assert_eq!(round_value(6.993, 2), "6.99");
        assert_eq!(round_value(0.096, 2), "0.1"); // 0.096 → 2 位 → 0.10 → 去零 0.1
        assert_eq!(round_value(2.5, 0), "3"); // 0 位小数
    }

    #[test]
    fn convert_form_units_end_to_end_with_trace() {
        let unit_table = UnitTable::builtin();
        let conv_table = conv_table();
        let lab_dict = LabDict::builtin();
        let mut form = IntakeForm {
            request_id: "REQ-C-0001".to_string(),
            source_format: "xlsx".to_string(),
            lab_items: vec![
                LabItem {
                    item_name: Some("血清肌酐(酶法)".to_string()),
                    value: Some("1.5".to_string()),
                    unit: Some("mg/dL".to_string()),
                    ..Default::default()
                },
                LabItem {
                    item_name: Some("肌酸激酶".to_string()),
                    value: Some("23".to_string()),
                    unit: Some("U/L".to_string()), // 字典标准单位就是 U/L → 无需换算
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let apply = convert_form_units(&mut form, &unit_table, &conv_table, &lab_dict, 2);
        // 第一项：mg/dL → umol/L（生化配对）→ 1.5 × 88.4 = 132.6
        assert_eq!(form.lab_items[0].value.as_deref(), Some("132.6"));
        assert_eq!(form.lab_items[0].unit.as_deref(), Some("umol/L"));
        assert_eq!(form.unit_conversion_applied.len(), 1);
        let trace = &form.unit_conversion_applied[0];
        assert_eq!(trace.from, "mg/dL");
        assert_eq!(trace.to, "umol/L");
        assert!((trace.factor - 88.4).abs() < 1e-9);
        assert_eq!(trace.rule_id, "R9");
        // 第二项：已是标准单位 → 不产换算结果
        assert_eq!(apply.results.len(), 1);
        assert!(apply.notices.is_empty(), "无需换算不应产提示：{:?}", apply.notices);
        assert!(apply.manual_queue.is_empty(), "正常换算不应进人工清单");
        assert!(!has_unresolved_units(&apply));
    }

    #[test]
    fn convert_form_units_rejects_without_changing_value() {
        // 表外配对（U/L → 字典标准单位不同且无配对）→ 拒识保留原值
        let unit_table = UnitTable::builtin();
        let conv_table = conv_table();
        let lab_dict = LabDict::builtin();
        let mut form = IntakeForm {
            request_id: "REQ-C-0002".to_string(),
            source_format: "xlsx".to_string(),
            lab_items: vec![LabItem {
                item_name: Some("空腹血糖".to_string()),
                value: Some("8.8".to_string()),
                unit: Some("mg/dL".to_string()), // 字典标准 mmol/L → 有配对
                ..Default::default()
            }],
            ..Default::default()
        };
        let apply = convert_form_units(&mut form, &unit_table, &conv_table, &lab_dict, 2);
        assert_eq!(apply.results.len(), 1);
        assert!(!apply.results[0].rejected);
        // 8.8 mg/dL → 0.4884 → 2 位 → 0.49
        assert_eq!(form.lab_items[0].value.as_deref(), Some("0.49"));
        assert_eq!(form.lab_items[0].unit.as_deref(), Some("mmol/L"));

        // 同名不同项（肌酐）→ 不唯一归因 → 不换算（不擅自改数）
        let mut form2 = IntakeForm {
            request_id: "REQ-C-0003".to_string(),
            source_format: "xlsx".to_string(),
            lab_items: vec![LabItem {
                item_name: Some("肌酐".to_string()),
                value: Some("1.5".to_string()),
                unit: Some("mg/dL".to_string()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let apply2 = convert_form_units(&mut form2, &unit_table, &conv_table, &lab_dict, 2);
        assert!(apply2.results.is_empty());
        assert_eq!(form2.lab_items[0].value.as_deref(), Some("1.5"), "不唯一归因不改数");
        assert!(apply2.notices.iter().any(|n| n.contains("同名不同项")));
    }

    // ---- 任务 27：换算关系缺项 → 拒识不换算、转人工 ----

    #[test]
    fn absent_pair_goes_to_manual_queue_value_untouched() {
        // 字典外/无配对单位：值未被改写、拒识原因可读、人工清单含该行
        let unit_table = UnitTable::builtin();
        let conv_table = conv_table();
        let lab_dict = LabDict::builtin();
        let mut form = IntakeForm {
            request_id: "REQ-MQ-0001".to_string(),
            source_format: "xlsx".to_string(),
            lab_items: vec![LabItem {
                item_name: Some("促甲状腺激素".to_string()), // 字典标准单位 mIU/L
                value: Some("2.5".to_string()),
                unit: Some("U/L".to_string()), // U/L → mIU/L 无配对 → 拒识
                ..Default::default()
            }],
            ..Default::default()
        };
        let apply = convert_form_units(&mut form, &unit_table, &conv_table, &lab_dict, 2);
        // 值未被改写（不擅自改数）
        assert_eq!(form.lab_items[0].value.as_deref(), Some("2.5"));
        assert_eq!(form.lab_items[0].unit.as_deref(), Some("U/L"), "原单位保留");
        // 人工清单含该行（结构化拒识原因）
        assert_eq!(apply.manual_queue.len(), 1);
        let entry = &apply.manual_queue[0];
        assert_eq!(entry.request_id, "REQ-MQ-0001", "来源 request_id 可核对");
        assert_eq!(entry.item_name, "促甲状腺激素");
        assert_eq!(entry.from_unit, "U/L");
        assert_eq!(entry.to_unit.as_deref(), Some("mIU/L"));
        assert_eq!(entry.reason, "absent_from_dictionary");
        assert!(!entry.detail.is_empty(), "拒识原因可读");
        // 闸门：未决项在案 → 不得静默判合格
        assert!(has_unresolved_units(&apply));
        // 检验项不被静默丢弃（仍出现在受理单上）
        assert_eq!(form.lab_items.len(), 1);
    }

    #[test]
    fn unresolved_unit_and_ambiguous_item_also_queue() {
        let unit_table = UnitTable::builtin();
        let conv_table = conv_table();
        let lab_dict = LabDict::builtin();
        let mut form = IntakeForm {
            request_id: "REQ-MQ-0002".to_string(),
            source_format: "csv-GB18030".to_string(),
            lab_items: vec![
                LabItem {
                    item_name: Some("血清肌酐".to_string()),
                    value: Some("96".to_string()),
                    unit: Some("自定义单位Q".to_string()), // 未归一 → 人工清单
                    ..Default::default()
                },
                LabItem {
                    item_name: Some("肌酐".to_string()), // 同名不同项 → 归因待人工
                    value: Some("1.2".to_string()),
                    unit: Some("mg/dL".to_string()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let apply = convert_form_units(&mut form, &unit_table, &conv_table, &lab_dict, 2);
        assert_eq!(apply.manual_queue.len(), 2);
        let reasons: Vec<&str> = apply.manual_queue.iter().map(|e| e.reason.as_str()).collect();
        assert!(reasons.contains(&"unit_unresolved"));
        assert!(reasons.contains(&"item_ambiguous"));
        // 两项的值都未被改写
        assert_eq!(form.lab_items[0].value.as_deref(), Some("96"));
        assert_eq!(form.lab_items[1].value.as_deref(), Some("1.2"));
        assert!(has_unresolved_units(&apply));
    }
}
