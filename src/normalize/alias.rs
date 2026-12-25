//! 检验项目别名识别 + 同名不同项消歧（任务 10 · 核心差异化模块 G2 的第一块）。
//!
//! 跨机构同一项目多种写法（`肌酐` / `CREA` / `血清肌酐(酶法)`）：
//!
//! - **别名表命中** → 直接归并并留证据（原写法 → 目标键 + 别名条目）；
//! - **别名表未命中** → 走模型归并（结构化输出：候选项目键 + 置信 + 依据），
//!   结果标「模型归并 · 待人工确认」——字典覆盖不全的交给模型，仍不确定的
//!   标「需人工确认」不猜；
//! - **同名不同项消歧** → 候选多于一个（如同名不同检测方法）→ **不选**，
//!   产出「需人工确认」并列出候选与判别依据（检测方法 / 样本类型）。
//!
//! 归并结果保留 original_name / normalized_key / method 三列，回溯可核对。
//!
//! ## 与模型网关的边界（任务 48 融合）
//!
//! 模型归并经 [`ModelMergeHook`] 注入（结构化输出：候选键 + 置信 + 依据）；
//! 网关未接入（`None`）或不可达时，结果一律标「模型归并 · 待人工确认」且
//! 候选留空——**不用规则结果冒充模型结果**，也不猜键。

use crate::core::model::{AliasResolution, IntakeForm};

use super::dict::{LabDict, LabDictEntry};

/// 名称归一：去空格、全角转半角（括号与字母数字）、大小写统一、括号后缀规整。
///
/// 覆盖基层材料里常见的写法差异：全角括号（酶法）、大小写（crea / CREA）、
/// 多余空格（血 清 肌 酐）、括号后缀（血清肌酐(酶法)）。
pub fn normalize_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        // 全角可打印 ASCII（U+FF01–U+FF5E）→ 半角（覆盖全角字母/数字/标点）
        let c = if ('\u{FF01}'..='\u{FF5E}').contains(&c) {
            char::from_u32(c as u32 - 0xFEE0).unwrap_or(c)
        } else {
            c
        };
        match c {
            c if c.is_whitespace() => {} // 去空格（含全角空格 U+3000 转换后）
            c => {
                // ASCII 字母统一小写（大小写不敏感匹配）
                if c.is_ascii_uppercase() {
                    out.push(c.to_ascii_lowercase());
                } else {
                    out.push(c);
                }
            }
        }
    }
    out
}

/// 一个候选归并结果（判别依据：检测方法 / 样本类型）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// 院内字典键
    pub key: String,
    /// 标准名称
    pub name: String,
    /// 检测方法（判别依据）
    pub method: Option<String>,
    /// 样本类型（判别依据）
    pub sample_type: Option<String>,
}

impl Candidate {
    fn from_entry(e: &LabDictEntry) -> Self {
        Self {
            key: e.key.clone(),
            name: e.name.clone(),
            method: e.method.clone(),
            sample_type: e.sample_type.clone(),
        }
    }

    /// 判别依据展示串（人工确认时协调员看这个）。
    pub fn distinguish(&self) -> String {
        let mut parts = Vec::new();
        if let Some(m) = &self.method {
            parts.push(format!("检测方法：{m}"));
        }
        if let Some(s) = &self.sample_type {
            parts.push(format!("样本类型：{s}"));
        }
        if parts.is_empty() {
            "（字典未登记判别依据）".to_string()
        } else {
            parts.join("；")
        }
    }
}

/// 模型归并候选（结构化输出：候选项目键 + 置信 + 依据）。
#[derive(Debug, Clone, PartialEq)]
pub struct ModelMergeCandidate {
    /// 候选项目键
    pub key: String,
    /// 置信（0.0–1.0）
    pub confidence: f64,
    /// 依据（模型给出的归并理由）
    pub basis: String,
}

/// 模型归并钩子：`原始写法 → 候选列表`（任务 42/48 接 ModelGateway 结构化输出）。
pub type ModelMergeHook<'a> = &'a dyn Fn(&str) -> Vec<ModelMergeCandidate>;

/// 别名归并结果。
#[derive(Debug, Clone, PartialEq)]
pub enum AliasOutcome {
    /// 别名表命中 → 直接归并并留证据
    Hit {
        /// 原写法
        original: String,
        /// 归一目标键
        normalized_key: String,
        /// 标准名称
        name: String,
        /// 检测方法（三列留痕之一）
        method: Option<String>,
        /// 证据（原写法 → 目标键 + 别名条目）
        evidence: String,
    },
    /// 同名不同项 → 不选，需人工确认并列出候选与判别依据
    Ambiguous {
        /// 原写法
        original: String,
        /// 候选（含判别依据）
        candidates: Vec<Candidate>,
    },
    /// 别名表未命中 → 模型归并 · 待人工确认（模型不可达时候选留空，不猜）
    ModelFallback {
        /// 原写法
        original: String,
        /// 模型候选（结构化输出；网关未接入时为空）
        model_candidates: Vec<ModelMergeCandidate>,
        /// 是否经过模型（false = 网关未接入 / 不可达，降级为纯人工确认）
        via_model: bool,
    },
}

impl AliasOutcome {
    /// 是否需人工确认（三种非直接命中形态都要人工确认或模型候选复核）。
    pub fn needs_manual(&self) -> bool {
        !matches!(self, AliasOutcome::Hit { .. })
    }

    /// 写进 `IntakeForm.alias_resolution` 的证据条目（命中与人工确认都留痕）。
    pub fn to_resolution(&self) -> Option<AliasResolution> {
        match self {
            AliasOutcome::Hit {
                original,
                normalized_key,
                evidence,
                ..
            } => Some(AliasResolution {
                original: original.clone(),
                normalized_key: normalized_key.clone(),
                evidence: evidence.clone(),
            }),
            AliasOutcome::Ambiguous { original, candidates } => {
                let listed: Vec<String> = candidates
                    .iter()
                    .map(|c| format!("{}({})", c.key, c.distinguish()))
                    .collect();
                Some(AliasResolution {
                    original: original.clone(),
                    normalized_key: String::new(), // 不选：目标键留空（不猜）
                    evidence: format!("同名不同项 · 需人工确认 · 候选：{}", listed.join("；")),
                })
            }
            AliasOutcome::ModelFallback {
                original,
                model_candidates,
                via_model,
            } => {
                let cands: Vec<String> = model_candidates
                    .iter()
                    .map(|c| {
                        format!(
                            "{}(置信 {:.2}；依据 {})",
                            c.key, c.confidence, c.basis
                        )
                    })
                    .collect();
                Some(AliasResolution {
                    original: original.clone(),
                    normalized_key: String::new(),
                    evidence: format!(
                        "模型归并 · 待人工确认{}",
                        if *via_model {
                            format!(" · 候选：{}", cands.join("；"))
                        } else {
                            " · 模型未参与（网关未接入或不可达）".to_string()
                        }
                    ),
                })
            }
        }
    }
}

/// 别名归并（字典内匹配）：命中唯一 → [`AliasOutcome::Hit`]；
/// 多候选（同名不同项）→ [`AliasOutcome::Ambiguous`]（不选）；
/// 无命中 → 交由 [`resolve_with_model`] 走模型归并。
pub fn resolve_alias(name: &str, dict: &LabDict) -> Option<AliasOutcome> {
    let normalized = normalize_name(name);
    if normalized.is_empty() {
        return None; // 名称缺失：不归并（缺失口径由规则层报缺项）
    }
    let hits = dict.match_normalized(&normalized);
    match hits.len() {
        0 => None,
        1 => {
            let e = hits[0];
            Some(AliasOutcome::Hit {
                original: name.to_string(),
                normalized_key: e.key.clone(),
                name: e.name.clone(),
                method: e.method.clone(),
                evidence: format!(
                    "别名表命中：「{name}」→ {}（{}；字典版本 {}）",
                    e.key,
                    e.name,
                    dict.version
                ),
            })
        }
        _ => Some(AliasOutcome::Ambiguous {
            original: name.to_string(),
            candidates: hits.iter().map(|e| Candidate::from_entry(e)).collect(),
        }),
    }
}

/// 带模型归并的完整解析：字典未命中 → 模型候选（结构化输出）· 待人工确认。
///
/// `hook` 为 `None`（网关未接入 / 不可达降级）时候选留空——不用规则结果
/// 冒充模型结果，也不猜键。
pub fn resolve_with_model(
    name: &str,
    dict: &LabDict,
    hook: Option<ModelMergeHook<'_>>,
) -> AliasOutcome {
    if let Some(outcome) = resolve_alias(name, dict) {
        return outcome;
    }
    let model_candidates = match hook {
        Some(h) => h(name),
        None => Vec::new(),
    };
    let via_model = !model_candidates.is_empty();
    AliasOutcome::ModelFallback {
        original: name.to_string(),
        model_candidates,
        via_model,
    }
}

/// 把归并结果应用到受理单：逐检验项解析 → `alias_resolution` 留痕 + 人工确认提示。
///
/// 返回 `(归并证据条目, 人工确认提示列表)`——提示进取数/归并元信息（notices），
/// 与缺项清单分开（口径问题 ≠ 材料缺项）。
pub fn apply_to_form(
    form: &mut IntakeForm,
    dict: &LabDict,
    hook: Option<ModelMergeHook<'_>>,
) -> (Vec<AliasResolution>, Vec<String>) {
    let mut manual: Vec<String> = Vec::new();
    for item in form.lab_items.iter_mut() {
        let Some(original) = item.item_name.clone().filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        let outcome = resolve_with_model(&original, dict, hook);
        if let Some(res) = outcome.to_resolution() {
            form.alias_resolution.push(res);
        }
        match &outcome {
            AliasOutcome::Hit { .. } => {}
            AliasOutcome::Ambiguous { candidates, .. } => {
                let listed: Vec<String> = candidates.iter().map(|c| c.key.clone()).collect();
                manual.push(format!(
                    "「{original}」同名不同项 · 需人工确认 · 候选：{}（判别依据见候选）",
                    listed.join("、")
                ));
            }
            AliasOutcome::ModelFallback {
                via_model,
                model_candidates,
                ..
            } => {
                if *via_model {
                    let cands: Vec<String> = model_candidates
                        .iter()
                        .map(|c| format!("{}(置信 {:.2})", c.key, c.confidence))
                        .collect();
                    manual.push(format!(
                        "「{original}」模型归并 · 待人工确认 · 候选：{}",
                        cands.join("、")
                    ));
                } else {
                    manual.push(format!(
                        "「{original}」别名表未命中且模型未参与 · 待人工确认（不猜键）"
                    ));
                }
            }
        }
    }
    (form.alias_resolution.clone(), manual)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::LabItem;

    fn dict() -> LabDict {
        LabDict::builtin()
    }

    // ---- 归一化 ----

    #[test]
    fn normalize_covers_width_case_space_paren() {
        assert_eq!(normalize_name(" 血 清 肌 酐 "), "血清肌酐");
        assert_eq!(normalize_name("血清肌酐（酶法）"), "血清肌酐(酶法)");
        assert_eq!(normalize_name("CREA"), "crea");
        assert_eq!(normalize_name("crea"), "crea");
        assert_eq!(normalize_name("ＡＬＴ"), "alt");
    }

    // ---- 用例组 1：别名表命中 ----

    #[test]
    fn alias_hit_merges_with_evidence() {
        let d = dict();
        // 标准名直配
        match resolve_alias("血清肌酐", &d) {
            Some(AliasOutcome::Hit {
                normalized_key,
                name,
                method,
                evidence,
                ..
            }) => {
                // 「血清肌酐」在字典里有酶法/速率法两条 → 实际是同名不同项
                let _ = (normalized_key, name, method, evidence);
                unreachable!("血清肌酐 应有两个候选（同名不同项）");
            }
            Some(AliasOutcome::Ambiguous { candidates, .. }) => {
                assert_eq!(candidates.len(), 2);
            }
            other => panic!("应命中或歧义：{other:?}"),
        }
        // 唯一别名命中
        match resolve_alias("血清肌酐(酶法)", &d) {
            Some(AliasOutcome::Hit {
                normalized_key,
                name,
                method,
                evidence,
                original,
            }) => {
                assert_eq!(normalized_key, "LAB-CREA-01");
                assert_eq!(name, "血清肌酐");
                assert_eq!(method.as_deref(), Some("酶法"));
                assert_eq!(original, "血清肌酐(酶法)");
                assert!(evidence.contains("别名表命中"));
                assert!(evidence.contains("LAB-CREA-01"));
                assert!(evidence.contains(&d.version), "证据带字典版本");
            }
            other => panic!("应唯一命中：{other:?}"),
        }
        // 大小写与全角差异命中
        assert!(matches!(
            resolve_alias("ALT", &d),
            Some(AliasOutcome::Hit { .. })
        ));
        assert!(matches!(
            resolve_alias("ｇｐｔ", &d),
            Some(AliasOutcome::Hit { .. })
        ));
        // 空格差异命中
        assert!(matches!(
            resolve_alias("谷 丙 转 氨 酶", &d),
            Some(AliasOutcome::Hit { .. })
        ));
    }

    // ---- 用例组 2：同名不同项消歧（不选，列候选与判别依据）----

    #[test]
    fn ambiguous_same_name_yields_candidates_not_a_choice() {
        let d = dict();
        // 「肌酐」同时是酶法/速率法两表的别名 → 不选，需人工确认
        let outcome = resolve_alias("肌酐", &d).expect("应有结果");
        assert!(outcome.needs_manual(), "同名不同项必须人工确认");
        match outcome {
            AliasOutcome::Ambiguous {
                original,
                candidates,
            } => {
                assert_eq!(original, "肌酐");
                assert_eq!(candidates.len(), 2, "候选 = 酶法/速率法两条");
                let keys: Vec<&str> = candidates.iter().map(|c| c.key.as_str()).collect();
                assert!(keys.contains(&"LAB-CREA-01") && keys.contains(&"LAB-CREA-02"));
                // 判别依据：检测方法 / 样本类型
                for c in &candidates {
                    assert!(c.distinguish().contains("检测方法"));
                }
            }
            other => panic!("同名不同项应歧义不选：{other:?}"),
        }
    }

    // ---- 用例组 3：模型归并（字典外 + 网关注入 / 不可达）----

    #[test]
    fn model_merge_when_dict_misses() {
        let d = dict();
        // 网关注入：结构化候选（键 + 置信 + 依据）→ 标「模型归并 · 待人工确认」
        let hook = |name: &str| {
            vec![ModelMergeCandidate {
                key: "LAB-CREA-01".to_string(),
                confidence: 0.82,
                basis: format!("「{name}」与血清肌酐酶法语义相近"),
            }]
        };
        match resolve_with_model("肌酸酐", &d, Some(&hook)) {
            AliasOutcome::ModelFallback {
                original,
                model_candidates,
                via_model,
            } => {
                assert_eq!(original, "肌酸酐");
                assert!(via_model);
                assert_eq!(model_candidates.len(), 1);
                assert_eq!(model_candidates[0].key, "LAB-CREA-01");
                assert!((model_candidates[0].confidence - 0.82).abs() < 1e-9);
                assert!(!model_candidates[0].basis.is_empty());
            }
            other => panic!("字典外应走模型归并：{other:?}"),
        }
        // 网关不可达（hook=None）：候选留空，标待人工确认，不猜键
        match resolve_with_model("某种未登记项目", &d, None) {
            AliasOutcome::ModelFallback {
                model_candidates,
                via_model,
                ..
            } => {
                assert!(model_candidates.is_empty(), "不猜键：候选留空");
                assert!(!via_model);
            }
            other => panic!("应为模型归并降级：{other:?}"),
        }
        // 字典内命中优先于模型（模型不覆盖字典能判的）
        assert!(matches!(
            resolve_with_model("ALT", &d, Some(&hook)),
            AliasOutcome::Hit { .. }
        ));
    }

    // ---- 三列留痕与受理单应用 ----

    #[test]
    fn apply_to_form_keeps_three_columns_and_manual_flags() {
        let d = dict();
        let mut form = IntakeForm {
            request_id: "REQ-N-0001".to_string(),
            source_format: "xlsx".to_string(),
            lab_items: vec![
                LabItem {
                    item_name: Some("血清肌酐(酶法)".to_string()), // 唯一命中
                    ..Default::default()
                },
                LabItem {
                    item_name: Some("肌酐".to_string()), // 同名不同项
                    ..Default::default()
                },
                LabItem {
                    item_name: Some("肌酸酐".to_string()), // 字典外 → 模型
                    ..Default::default()
                },
                LabItem {
                    item_name: None, // 名称缺失：不归并（规则层报缺项）
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let hook = |name: &str| {
            vec![ModelMergeCandidate {
                key: "LAB-CREA-01".to_string(),
                confidence: 0.7,
                basis: format!("{name} 疑似血清肌酐"),
            }]
        };
        let (resolutions, manual) = apply_to_form(&mut form, &d, Some(&hook));
        // 三个有名称的检验项各留一条证据（original / normalized_key / method 三列可回溯）
        assert_eq!(resolutions.len(), 3);
        assert!(resolutions[0].evidence.contains("LAB-CREA-01"));
        // 人工确认提示：同名不同项 1 条 + 模型归并 1 条；命中与缺失不产提示
        assert_eq!(manual.len(), 2);
        assert!(manual.iter().any(|m| m.contains("同名不同项") && m.contains("肌酐")));
        assert!(manual.iter().any(|m| m.contains("模型归并") && m.contains("肌酸酐")));
        // 归并证据进受理单口径元数据
        assert_eq!(form.alias_resolution.len(), 3);
    }

    #[test]
    fn resolution_roundtrip_serializable() {
        // 证据条目可序列化（写回 payload 的 missing_items / 审计链用）
        let res = AliasResolution {
            original: "肌酐".to_string(),
            normalized_key: String::new(),
            evidence: "同名不同项 · 需人工确认 · 候选：LAB-CREA-01(检测方法：酶法；样本类型：血清)；LAB-CREA-02(检测方法：速率法；样本类型：血清)".to_string(),
        };
        let json = serde_json::to_string(&res).unwrap();
        let back: AliasResolution = serde_json::from_str(&json).unwrap();
        assert_eq!(back.original, res.original);
        assert!(back.evidence.contains("检测方法"));
    }
}
