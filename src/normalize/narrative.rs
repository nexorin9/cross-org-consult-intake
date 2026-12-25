//! 自由文本病历摘要 → 受理单固定字段（任务 32 · 模型归并 + 规则兜底）。
//!
//! 病历摘要是一段自由文本，**模型负责把语义映射到固定字段**（事由 / 目的 /
//! 时间安排 / 拟邀请专业方向）；**规则负责「有没有」和「格式对不对」**。
//! **模型不编内容**，缺信息就报缺（结构化空缺）。
//!
//! 纪律：
//! - 映射结果逐字段带**来源片段与置信标记**（摘录不超过 200 字符，供协调员核对）；
//! - 抽取结果必须过受理单 JSON Schema 才允许落库；不过则只回问题清单
//!   （JSON Pointer + keyword + message），不落地；
//! - 模型不可达（hook=None）→ 规则兜底抽取（日期 / 关键词模式），并标
//!   「规则兜底 · 语义未参与 · 待人工确认」——不用规则结果冒充模型结果。

use crate::core::model::IntakeForm;
use crate::core::schema::{self, ValidationIssue};

/// 病历摘要可映射的受理单固定字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NarrativeField {
    /// 邀请事由
    Reason,
    /// 目的
    Purpose,
    /// 时间安排
    Schedule,
    /// 拟邀请专业方向
    Specialty,
}

impl NarrativeField {
    /// 字段路径（受理单 JSON Pointer 口径）。
    pub fn path(&self) -> &'static str {
        match self {
            NarrativeField::Reason => "invitation.invitation_reason",
            NarrativeField::Purpose => "invitation.purpose",
            NarrativeField::Schedule => "invitation.schedule",
            NarrativeField::Specialty => "invitation.invited_physician.specialty",
        }
    }

    /// 中文口径。
    pub fn label(&self) -> &'static str {
        match self {
            NarrativeField::Reason => "邀请事由",
            NarrativeField::Purpose => "目的",
            NarrativeField::Schedule => "时间安排",
            NarrativeField::Specialty => "拟邀请专业方向",
        }
    }
}

/// 全部固定字段（规则兜底与空缺报告用）。
pub const ALL_FIELDS: [NarrativeField; 4] = [
    NarrativeField::Reason,
    NarrativeField::Purpose,
    NarrativeField::Schedule,
    NarrativeField::Specialty,
];

/// 一条映射结果（逐字段带来源片段与置信标记）。
#[derive(Debug, Clone, PartialEq)]
pub struct NarrativeMapping {
    /// 字段
    pub field: NarrativeField,
    /// 映射值
    pub value: String,
    /// 置信（0.0–1.0；规则兜底固定低置信并标待人工确认）
    pub confidence: f64,
    /// 来源片段（原文摘录，≤200 字符，供协调员核对）
    pub source_fragment: String,
    /// 是否模型产出（false = 规则兜底）
    pub via_model: bool,
}

/// 模型抽取钩子：`摘要文本 → 映射候选列表`（任务 42/48 接 ModelGateway 结构化输出）。
pub type NarrativeHook<'a> = &'a dyn Fn(&str) -> Vec<NarrativeMapping>;

/// 抽取结果：映射 + 结构化空缺 + 问题清单（schema 闸门）。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NarrativeExtract {
    /// 映射到的字段（含来源片段与置信）
    pub mappings: Vec<NarrativeMapping>,
    /// 结构化空缺（缺哪些字段——模型不编内容，缺信息就报缺）
    pub blanks: Vec<NarrativeField>,
    /// schema 问题清单（非空 = 不允许落库，只回问题清单）
    pub issues: Vec<ValidationIssue>,
    /// 是否经模型（false = 规则兜底或空文本）
    pub via_model: bool,
}

/// 摘录截断（来源片段不超过 200 字符）。
fn clip_fragment(s: &str) -> String {
    let one_line = s.replace('\n', " ").replace('\r', " ");
    if one_line.chars().count() <= 200 {
        one_line
    } else {
        let cut: String = one_line.chars().take(200).collect();
        format!("{cut}…")
    }
}

/// 规则兜底抽取（模型不可达 / 未接入时）：日期模式 → 时间安排候选；
/// 「需…会诊/评估/意见」模式 → 目的候选。低置信 + 待人工确认，不冒充模型。
pub fn rule_fallback_extract(text: &str) -> Vec<NarrativeMapping> {
    let mut out = Vec::new();
    // 日期模式：YYYY[-/]MM[-/]DD / YYYY年MM月DD日（含上午/下午后缀）
    for (_start, fragment) in find_date_fragments(text) {
        out.push(NarrativeMapping {
            field: NarrativeField::Schedule,
            value: clip_fragment(&fragment),
            confidence: 0.4,
            source_fragment: clip_fragment(&fragment),
            via_model: false,
        });
    }
    // 目的模式：「需…会诊 / 评估 / 意见 / 指导」
    if let Some(pos) = text.find("需") {
        let tail: String = text[pos..].chars().take(60).collect();
        if tail.contains("会诊") || tail.contains("评估") || tail.contains("意见") || tail.contains("指导") {
            out.push(NarrativeMapping {
                field: NarrativeField::Purpose,
                value: clip_fragment(&tail),
                confidence: 0.35,
                source_fragment: clip_fragment(&tail),
                via_model: false,
            });
        }
    }
    out
}

/// 找文本中的日期片段（返回 (起始位置, 片段)）。
///
/// 形态：`YYYY[-/]MM[-/]DD` 与 `YYYY年MM月DD日`（char 扫描，多字节安全）。
fn find_date_fragments(text: &str) -> Vec<(usize, String)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 4 < chars.len() {
        // 年份 "20" + 2 位数字
        if !(chars[i] == '2'
            && chars[i + 1] == '0'
            && chars[i + 2].is_ascii_digit()
            && chars[i + 3].is_ascii_digit())
        {
            i += 1;
            continue;
        }
        let mut j = i + 4;
        let mut end = i + 4;
        let mut seps = 0;
        // 分隔符 + 1-2 位数字（最多两轮）
        while j < chars.len() && seps < 2 {
            let c = chars[j];
            if c == '-' || c == '/' || c == '年' || c == '月' {
                seps += 1;
                j += 1;
                let mut d = 0;
                while j < chars.len() && d < 2 && chars[j].is_ascii_digit() {
                    j += 1;
                    d += 1;
                }
                end = j;
            } else {
                break;
            }
        }
        // 尾部「日」一并纳入片段
        if seps >= 2 && j < chars.len() && chars[j] == '日' {
            end = j + 1;
        }
        if seps >= 2 {
            let frag: String = chars[i..end].iter().collect();
            out.push((i, frag));
            i = end;
            continue;
        }
        i += 1;
    }
    out
}

/// 从病历摘要抽取固定字段映射。
///
/// - `hook` 有值 → 模型抽取（结构化输出，逐字段带来源片段与置信）；
/// - `hook` None → 规则兜底（日期 / 关键词模式，低置信 + 待人工确认）；
/// - 文本为空 → 结构化空缺（全字段报缺，模型不编内容）；
/// - 缺的字段进 `blanks`（结构化空缺），不静默当有。
pub fn extract_narrative(text: &str, hook: Option<NarrativeHook<'_>>) -> NarrativeExtract {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return NarrativeExtract {
            mappings: Vec::new(),
            blanks: ALL_FIELDS.to_vec(),
            issues: Vec::new(),
            via_model: false,
        };
    }
    let (mappings, via_model) = match hook {
        Some(h) => {
            let mut ms = h(trimmed);
            // 模型候选的来源片段统一截断（≤200 字符）
            for m in ms.iter_mut() {
                m.source_fragment = clip_fragment(&m.source_fragment);
                m.via_model = true;
            }
            (ms, true)
        }
        None => (rule_fallback_extract(trimmed), false),
    };
    let mapped_fields: Vec<NarrativeField> = mappings.iter().map(|m| m.field).collect();
    let blanks: Vec<NarrativeField> = ALL_FIELDS
        .iter()
        .filter(|f| !mapped_fields.contains(f))
        .copied()
        .collect();
    NarrativeExtract {
        mappings,
        blanks,
        issues: Vec::new(),
        via_model,
    }
}

/// 把抽取结果应用到受理单：**只填空字段**（结构化列已有值的不被摘要推断覆盖），
/// 并过受理单 JSON Schema 闸门——问题清单非空时调用方**不得落库**。
///
/// 返回 `(已填字段路径列表, 问题清单, 来源证据列表)`。
pub fn apply_narrative_to_form(
    form: &mut IntakeForm,
    extract: &NarrativeExtract,
) -> (Vec<String>, Vec<ValidationIssue>, Vec<String>) {
    let mut filled = Vec::new();
    let mut evidence = Vec::new();
    for m in &extract.mappings {
        let slot_empty = match m.field {
            NarrativeField::Reason => IntakeForm::is_missing(&form.invitation.invitation_reason),
            NarrativeField::Purpose => IntakeForm::is_missing(&form.invitation.purpose),
            NarrativeField::Schedule => IntakeForm::is_missing(&form.invitation.schedule),
            NarrativeField::Specialty => {
                IntakeForm::is_missing(&form.invitation.invited_physician.specialty)
            }
        };
        if !slot_empty {
            // 结构化列已有值 → 不覆盖（模型不编内容，也不抢结构化字段的位）
            evidence.push(format!(
                "「{}」映射值未采用：受理单该字段已有结构化值（来源片段：{}）",
                m.field.label(),
                m.source_fragment
            ));
            continue;
        }
        match m.field {
            NarrativeField::Reason => form.invitation.invitation_reason = Some(m.value.clone()),
            NarrativeField::Purpose => form.invitation.purpose = Some(m.value.clone()),
            NarrativeField::Schedule => form.invitation.schedule = Some(m.value.clone()),
            NarrativeField::Specialty => {
                form.invitation.invited_physician.specialty = Some(m.value.clone())
            }
        }
        filled.push(m.field.path().to_string());
        let confidence_mark = if m.via_model {
            format!("置信 {:.2}", m.confidence)
        } else {
            "规则兜底 · 语义未参与 · 待人工确认".to_string()
        };
        evidence.push(format!(
            "「{}」← 摘要映射（{}；来源片段：{}）",
            m.field.label(),
            confidence_mark,
            m.source_fragment
        ));
    }
    // schema 闸门：抽取结果必须过受理单 JSON Schema 才允许落库
    let issues = schema::validate(form);
    (filled, issues, evidence)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- 用例组 1：正常文本（模型抽取 + 来源片段 + 置信）----

    #[test]
    fn normal_text_maps_with_fragments_and_confidence() {
        let text = "患者男，62 岁，反复乏力 3 个月，血压最高 180/100 mmHg。慢性肾脏病合并难治性高血压，需上级医院肾内科专科意见，评估是否调整为血液透析通路。拟 2026-03-13 上午会诊。";
        // 模型钩子：结构化输出（候选字段 + 置信 + 依据片段）
        let hook = |_t: &str| {
            vec![
                NarrativeMapping {
                    field: NarrativeField::Reason,
                    value: "慢性肾脏病合并难治性高血压".to_string(),
                    confidence: 0.91,
                    source_fragment: "慢性肾脏病合并难治性高血压，需上级医院肾内科专科意见".to_string(),
                    via_model: false, // apply 前由 extract 统一置 true
                },
                NarrativeMapping {
                    field: NarrativeField::Purpose,
                    value: "评估是否调整为血液透析通路".to_string(),
                    confidence: 0.88,
                    source_fragment: "评估是否调整为血液透析通路".to_string(),
                    via_model: false,
                },
                NarrativeMapping {
                    field: NarrativeField::Schedule,
                    value: "2026-03-13 上午".to_string(),
                    confidence: 0.95,
                    source_fragment: "拟 2026-03-13 上午会诊".to_string(),
                    via_model: false,
                },
                NarrativeMapping {
                    field: NarrativeField::Specialty,
                    value: "肾内科".to_string(),
                    confidence: 0.9,
                    source_fragment: "需上级医院肾内科专科意见".to_string(),
                    via_model: false,
                },
            ]
        };
        let extract = extract_narrative(text, Some(&hook));
        assert!(extract.via_model);
        assert_eq!(extract.mappings.len(), 4);
        assert!(extract.blanks.is_empty());
        // 逐字段带来源片段与置信标记
        for m in &extract.mappings {
            assert!(!m.source_fragment.is_empty(), "{} 缺来源片段", m.field.label());
            assert!(m.source_fragment.chars().count() <= 200);
            assert!(m.confidence > 0.0 && m.confidence <= 1.0);
            assert!(m.via_model);
        }

        // 应用到受理单：只填空字段 + schema 闸门通过
        let mut form = IntakeForm {
            request_id: "REQ-NR-0001".to_string(),
            source_format: "xlsx".to_string(),
            ..Default::default()
        };
        let (filled, issues, evidence) = apply_narrative_to_form(&mut form, &extract);
        assert_eq!(filled.len(), 4);
        assert!(issues.is_empty(), "schema 应通过：{issues:?}");
        assert_eq!(form.invitation.invitation_reason.as_deref(), Some("慢性肾脏病合并难治性高血压"));
        assert_eq!(form.invitation.invited_physician.specialty.as_deref(), Some("肾内科"));
        // 来源证据带置信与片段
        assert!(evidence.iter().any(|e| e.contains("置信 0.91")));
        assert!(evidence.iter().any(|e| e.contains("来源片段")));
    }

    // ---- 用例组 2：空文本（结构化空缺，模型不编内容）----

    #[test]
    fn empty_text_yields_structured_blanks() {
        let hook_called = std::cell::Cell::new(false);
        let hook = |_t: &str| {
            hook_called.set(true);
            vec![]
        };
        let extract = extract_narrative("   ", Some(&hook));
        assert!(!hook_called.get(), "空文本不应调用模型");
        assert!(extract.mappings.is_empty());
        assert_eq!(extract.blanks, ALL_FIELDS.to_vec(), "全字段结构化空缺");

        let mut form = IntakeForm {
            request_id: "REQ-NR-0002".to_string(),
            source_format: "xlsx".to_string(),
            ..Default::default()
        };
        let (filled, _issues, evidence) = apply_narrative_to_form(&mut form, &extract);
        assert!(filled.is_empty(), "空缺不填任何字段");
        assert!(form.invitation.invitation_reason.is_none());
        assert!(evidence.is_empty());
    }

    // ---- 用例组 3：关键信息缺失（部分空缺 + 待人工确认）----

    #[test]
    fn partial_info_reports_blanks() {
        // 模型只给出事由 → 其余三字段结构化空缺（报缺不编）
        let hook = |_t: &str| {
            vec![NarrativeMapping {
                field: NarrativeField::Reason,
                value: "慢性肾脏病".to_string(),
                confidence: 0.7,
                source_fragment: "慢性肾脏病".to_string(),
                via_model: false,
            }]
        };
        let extract = extract_narrative("患者慢性肾脏病，情况不详。", Some(&hook));
        assert_eq!(extract.mappings.len(), 1);
        assert_eq!(extract.blanks.len(), 3);
        assert!(extract.blanks.contains(&NarrativeField::Purpose));
        assert!(extract.blanks.contains(&NarrativeField::Schedule));
        assert!(extract.blanks.contains(&NarrativeField::Specialty));
    }

    // ---- 规则兜底（模型不可达）----

    #[test]
    fn rule_fallback_without_model_is_marked() {
        // hook=None → 规则兜底：日期模式抽时间安排；低置信 + 待人工确认标记
        let text = "患者反复胸闷 3 个月，需上级专科评估抗凝方案。拟 2026-03-13 下午会诊。";
        let extract = extract_narrative(text, None);
        assert!(!extract.via_model);
        assert!(!extract.mappings.is_empty(), "规则兜底应有候选");
        let schedule = extract
            .mappings
            .iter()
            .find(|m| m.field == NarrativeField::Schedule)
            .expect("日期模式应抽出时间安排候选");
        assert!(!schedule.via_model);
        assert!(schedule.confidence <= 0.5, "规则兜底低置信");
        assert!(schedule.source_fragment.contains("2026-03-13"));

        // 应用：规则兜底值带「待人工确认」证据标记
        let mut form = IntakeForm {
            request_id: "REQ-NR-0003".to_string(),
            source_format: "xlsx".to_string(),
            ..Default::default()
        };
        let (filled, issues, evidence) = apply_narrative_to_form(&mut form, &extract);
        assert!(!filled.is_empty());
        assert!(issues.is_empty());
        assert!(
            evidence.iter().any(|e| e.contains("规则兜底") && e.contains("待人工确认")),
            "规则兜底不得冒充模型结果：{evidence:?}"
        );
    }

    // ---- schema 闸门：不过只回问题清单不落地 ----

    #[test]
    fn schema_gate_blocks_persistence() {
        let hook = |_t: &str| {
            vec![NarrativeMapping {
                field: NarrativeField::Reason,
                value: "事由".to_string(),
                confidence: 0.9,
                source_fragment: "事由".to_string(),
                via_model: false,
            }]
        };
        let extract = extract_narrative("患者情况如述。", Some(&hook));
        // request_id 为空串 → schema minLength 不过 → 问题清单上抛（不落库）
        let mut form = IntakeForm {
            request_id: String::new(),
            source_format: "xlsx".to_string(),
            ..Default::default()
        };
        let (_filled, issues, _evidence) = apply_narrative_to_form(&mut form, &extract);
        assert!(!issues.is_empty(), "schema 不过必须回问题清单");
        assert!(issues.iter().any(|i| i.keyword == "minLength"));
    }

    // ---- 来源片段截断 ----

    #[test]
    fn fragments_are_clipped_to_200_chars() {
        let long = "字".repeat(500);
        let hook = move |_t: &str| {
            vec![NarrativeMapping {
                field: NarrativeField::Reason,
                value: "事由".to_string(),
                confidence: 0.9,
                source_fragment: long.clone(),
                via_model: false,
            }]
        };
        let extract = extract_narrative("患者情况。", Some(&hook));
        assert_eq!(extract.mappings[0].source_fragment.chars().count(), 201, "200 字符 + 省略号");
        assert!(extract.mappings[0].source_fragment.ends_with('…'));
    }

    // ---- 结构化字段已有值不被覆盖 ----

    #[test]
    fn existing_structured_values_are_not_overwritten() {
        let hook = |_t: &str| {
            vec![NarrativeMapping {
                field: NarrativeField::Reason,
                value: "模型推断的事由".to_string(),
                confidence: 0.8,
                source_fragment: "推断依据片段".to_string(),
                via_model: false,
            }]
        };
        let extract = extract_narrative("患者情况。", Some(&hook));
        let mut form = IntakeForm {
            request_id: "REQ-NR-0004".to_string(),
            source_format: "xlsx".to_string(),
            invitation: crate::core::model::Invitation {
                invitation_reason: Some("结构化列的既有事由".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let (filled, _issues, evidence) = apply_narrative_to_form(&mut form, &extract);
        assert!(!filled.contains(&"invitation.invitation_reason".to_string()));
        assert_eq!(form.invitation.invitation_reason.as_deref(), Some("结构化列的既有事由"));
        assert!(evidence.iter().any(|e| e.contains("未采用")));
    }
}