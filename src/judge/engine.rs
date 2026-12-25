//! 规则判定引擎（registry 驱动 · 判定内核 v1，任务 6）。
//!
//! **每条判定必须带依据条款出处**（文号 + 条款号 + 原文那一句）。
//! 没有依据的判定不得进缺项清单 —— 这是本产品与「凭经验说材料不全」的根本差别：
//! 基层拿到退回理由时，能直接看到「依据哪一条、原文怎么写的」。
//!
//! ## 架构（任务 6 → 任务 11 的演进路径）
//!
//! - 本文件：公共入口 [`judge`] / [`judge_with_registry`] + 判定数据结构
//!   （[`Verdict`] / [`Severity`]）+ 依据常量（唯一真源在 [`crate::core::basis`]）；
//! - [`crate::judge::dsl`]：规则表 DSL（算子注册表 + 解释器——只认规则表数据，
//!   不认具体规则；判定语义自任务 6 的逐规则函数迁移而来，任务 11）；
//! - [`crate::core::rules`]：规则表 registry（R1–R10 条目）；
//!   「新增一条规则只改数据不改代码」已在 DSL 闭环（任务 11）。
//!
//! ## 判定顺序
//!
//! 固定（规则表顺序 R1 → R10，R4/R5 内按检验项顺序），同一输入的判定顺序可复现
//! （任务 34 的 5 次一致率门禁依赖这一点）。

use serde::{Deserialize, Serialize};

use crate::core::model::IntakeForm;
use crate::core::rules::{self, RuleDefinition};

// ---------------------------------------------------------------- 依据条款常量
//
// 唯一真源在 `crate::core::basis`（任务 4 起）；此处保留别名以兼容既有调用方。

/// R1 依据文件：国卫医发〔2018〕25号《远程医疗服务管理规范（试行）》。
/// 来源：中国政府网公报（https://www.gov.cn/gongbao/content/2019/content_5358684.htm）。
pub const R1_DOC: &str = crate::core::basis::DOC_25;
/// R1 依据条款：(三)远程会诊 步骤 1「发出邀请」。
pub const R1_CLAUSE: &str = crate::core::basis::CLAUSE_25_STEP1;
/// R1 依据原文。
pub const R1_QUOTE: &str = crate::core::basis::QUOTE_25_STEP1;

/// R4 依据文件：同 R1。
pub const R4_DOC: &str = crate::core::basis::DOC_25;
/// R4 依据条款：(三)(五) 资料采集（参照原卫生部《远程医疗管理规范（试行）》第十五至十八条）。
pub const R4_CLAUSE: &str = crate::core::basis::CLAUSE_25_MATERIAL;
/// R4 依据原文。
pub const R4_QUOTE: &str = crate::core::basis::QUOTE_25_MATERIAL;

// ---------------------------------------------------------------- 判定数据结构

/// 判定严重级。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// 阻断项：不得受理，必须补件。
    Blocking,
    /// 提示项：可受理，但需知悉。
    Notice,
}

impl Severity {
    /// 中文口径（界面与产物用）。
    pub fn as_zh(&self) -> &'static str {
        match self {
            Severity::Blocking => "阻断",
            Severity::Notice => "提示",
        }
    }
}

/// 一条缺项判定。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    /// 规则编号（R1 / R4 …）
    pub rule_id: String,
    /// 字段路径（结构化定位）
    pub field_path: String,
    /// 严重级
    pub severity: Severity,
    /// 依据文件名（含文号）
    pub basis_doc: String,
    /// 依据条款号
    pub basis_clause: String,
    /// 依据原文那一句
    pub basis_quote: String,
    /// 面向协调员 / 基层的可读说明
    pub message: String,
}

// ---------------------------------------------------------------- 判定入口

/// 对一份受理单跑规则判定（默认使用规则表 registry 全量条目）。
pub fn judge(form: &IntakeForm) -> Vec<Verdict> {
    judge_with_registry(form, &rules::registry())
}

/// 以指定规则表跑判定（测试可注入裁剪后的表；依据与严重级透传自表条目）。
pub fn judge_with_registry(form: &IntakeForm, table: &[RuleDefinition]) -> Vec<Verdict> {
    let (verdicts, stats) = crate::judge::dsl::interpret(form, table);
    if !stats.unregistered.is_empty() {
        // 显式上报，不静默当成通过（算子注册表沿用同一纪律）
        tracing::warn!(
            unregistered = ?stats.unregistered,
            "规则表存在未注册算子，已跳过并计数"
        );
    }
    verdicts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::{Invitation, InvitedPhysician, LabItem};

    /// 完整合格件基线：五要素齐 / 三元组齐 / 诊断双填 / 准入三件套齐 /
    /// 无应答迹象（受理侧合法状态）。
    fn base_form() -> IntakeForm {
        IntakeForm {
            request_id: "REQ-SAMPLE-0001".to_string(),
            source_format: "xlsx".to_string(),
            invitation: Invitation {
                invitation_reason: Some("慢性肾脏病合并难治性高血压，需上级专科意见".into()),
                purpose: Some("评估是否调整为血液透析通路".into()),
                schedule: Some("2026-03-12 上午".into()),
                record_summary: Some("患者反复乏力 3 个月，肾功能指标持续异常。".into()),
                invited_physician: InvitedPhysician {
                    name: Some("示例医师甲".into()),
                    specialty: Some("肾内科".into()),
                    title: Some("副主任医师".into()),
                },
            },
            lab_items: vec![LabItem {
                item_name: Some("血清肌酐".into()),
                value: Some("96".into()),
                unit: Some("umol/L".into()),
                org: Some("示例镇卫生院".into()),
                performed_at: Some("2026-03-11".into()),
                report_no: Some("SAMPLE-RPT-0001".into()),
                ..Default::default()
            }],
            diagnosis_name: Some("慢性肾脏病".into()),
            diagnosis_code: Some("N18.9".into()),
            // 收到时间：完整合格件应有；近期时间（阈值配置窗口内也不超阈）
            received_at: Some("2026-12-01 09:00:00".to_string()),
            agreement_present: Some(true),
            realname_verified: Some(true),
            informed_consent: Some(true),
            ..Default::default()
        }
    }

    #[test]
    fn complete_form_yields_no_verdict() {
        assert!(judge(&base_form()).is_empty());
    }

    #[test]
    fn r1_reports_missing_title_with_basis() {
        let mut form = base_form();
        form.invitation.invited_physician.title = None;
        let verdicts = judge(&form);
        assert_eq!(verdicts.len(), 1, "只应有一条：缺技术职务任职资格");
        let v = &verdicts[0];
        assert_eq!(v.rule_id, "R1");
        assert_eq!(v.field_path, "invitation.invited_physician.title");
        assert_eq!(v.severity, Severity::Blocking);
        assert!(!v.basis_clause.is_empty());
        assert!(!v.basis_quote.is_empty());
        assert!(v.message.contains("技术职务任职资格"));
    }

    #[test]
    fn r1_five_elements_each_reported() {
        // 五要素逐一缺失 → 各产一条（任务 35 的完整用例集在彼处落地，此处验证分派）
        let mut form = base_form();
        form.invitation.invitation_reason = None;
        form.invitation.purpose = None;
        form.invitation.schedule = None;
        form.invitation.record_summary = None;
        form.invitation.invited_physician.specialty = None;
        let verdicts = judge(&form);
        assert_eq!(verdicts.len(), 5);
        assert!(verdicts.iter().all(|v| v.rule_id == "R1"));
    }

    #[test]
    fn r1_each_element_missing_alone_reports_one_with_basis() {
        // 任务 35：R1 五要素各缺一项单独用例——缺哪项报哪项（不笼统合并成一条），
        // 且判定结果记录规则 id、字段路径、依据条款与缺项文案
        let elements: Vec<(&str, fn(&mut IntakeForm))> = vec![
            ("invitation.invitation_reason", |f| f.invitation.invitation_reason = None),
            ("invitation.purpose", |f| f.invitation.purpose = None),
            ("invitation.schedule", |f| f.invitation.schedule = None),
            ("invitation.record_summary", |f| f.invitation.record_summary = None),
            (
                "invitation.invited_physician.name",
                |f| f.invitation.invited_physician.name = None,
            ),
            (
                "invitation.invited_physician.specialty",
                |f| f.invitation.invited_physician.specialty = None,
            ),
            (
                "invitation.invited_physician.title",
                |f| f.invitation.invited_physician.title = None,
            ),
        ];
        for (path, clear) in elements {
            let mut form = base_form();
            clear(&mut form);
            let verdicts = judge(&form);
            let r1: Vec<&Verdict> = verdicts.iter().filter(|v| v.rule_id == "R1").collect();
            assert_eq!(r1.len(), 1, "「{path}」缺失应只产一条 R1 缺项：{verdicts:?}");
            let v = r1[0];
            assert_eq!(v.field_path, path, "字段路径精确到缺的要素");
            assert_eq!(v.severity, Severity::Blocking);
            assert!(!v.basis_clause.is_empty(), "记录依据条款");
            assert!(!v.basis_quote.is_empty(), "记录依据原文摘录");
            assert!(v.message.contains("依据"), "缺项文案带依据：{}", v.message);
        }
    }

    #[test]
    fn r2_return_without_reason_is_blocked() {
        use crate::core::model::Decision;
        let mut form = base_form();
        form.decision = Some(Decision::ReturnForCompletion);
        form.return_reason = None;
        let verdicts = judge(&form);
        // 分层设计：R2 产条款缺项（25号步骤 2），R6 同时报 schema 不合
        // （受理单 schema 含「退回时 return_reason 必填非空」if/then 约束，任务 4 口径）
        assert!(
            verdicts.iter().any(|v| v.rule_id == "R2" && v.field_path == "return_reason"),
            "退回复由缺失必须产 R2 缺项：{verdicts:?}"
        );
        assert!(
            verdicts.iter().any(|v| v.rule_id == "R6"),
            "schema 不合必须产 R6 格式缺项：{verdicts:?}"
        );

        // 退回且理由齐全 → 无缺项
        form.return_reason = Some("缺技术职务任职资格，请补件后重投".into());
        assert!(judge(&form).is_empty());

        // decision=null（尚未决定）是受理侧合法状态 → 不产缺项
        let mut undecided = base_form();
        undecided.decision = None;
        assert!(judge(&undecided).is_empty());
    }

    #[test]
    fn r3_response_without_signature_is_blocked() {
        let mut form = base_form();
        form.response_author = Some("示例医师乙".into());
        form.author_role = Some("副主任医师".into());
        form.signature_present = Some(false);
        form.report_attached = Some(true);
        let verdicts = judge(&form);
        assert_eq!(verdicts.len(), 1);
        assert_eq!(verdicts[0].rule_id, "R3");
        assert_eq!(verdicts[0].field_path, "signature_present");

        // 角色目录外 → 一条 R3（目录外不放行）
        let mut bad_role = base_form();
        bad_role.response_author = Some("示例人员".into());
        bad_role.author_role = Some("行政助理".into());
        bad_role.signature_present = Some(true);
        bad_role.report_attached = Some(true);
        let verdicts = judge(&bad_role);
        assert_eq!(verdicts.len(), 1);
        assert_eq!(verdicts[0].field_path, "author_role");

        // 无应答迹象（全 null）→ 跳过，不产缺项
        assert!(judge(&base_form()).is_empty());
    }

    #[test]
    fn r3_partial_response_skips_unset_fields() {
        // 任务 36：部分应答——已填字段按口径判，未填字段（None）跳过不产缺项
        let mut form = base_form();
        form.response_author = Some("示例医师乙".into());
        form.signature_present = Some(true);
        // author_role = None（未填）→ set: 归属跳过；report_attached = None → optional 跳过
        let verdicts = judge(&form);
        assert!(verdicts.is_empty(), "未填字段不得产缺项：{verdicts:?}");

        // 已填但目录外 → 产缺项（医师签名齐但作者角色不在注册目录）
        let mut bad = form.clone();
        bad.author_role = Some("行政助理".into());
        let verdicts = judge(&bad);
        assert_eq!(verdicts.len(), 1);
        assert_eq!(verdicts[0].rule_id, "R3");
        assert_eq!(verdicts[0].field_path, "author_role");
        assert!(verdicts[0].message.contains("注册目录") || verdicts[0].message.contains("目录"));
    }

    #[test]
    fn r4_verdicts_match_triple_extraction_one_to_one() {
        // 任务 37：判定粒度与任务 31 的抽取结果一一对应——
        // 抽取层标「缺」的字段，判定层必须出现对应 R4 缺项
        let mut form = base_form();
        form.lab_items[0].org = None; // 第 1 项缺 org
        form.lab_items.push(LabItem {
            item_name: Some("谷丙转氨酶".into()),
            ..Default::default() // 第 2 项三元组全缺
        });
        let extracts = crate::normalize::triple::extract_triples(&form, &[]);
        let verdicts = judge(&form);
        let r4: Vec<&Verdict> = verdicts.iter().filter(|v| v.rule_id == "R4").collect();

        // 抽取层缺项条数 = 判定层 R4 缺项条数（1 + 3 = 4）
        let extract_missing: Vec<String> = extracts
            .iter()
            .flat_map(|e| e.missing.iter().map(|m| m.to_string()))
            .collect();
        assert_eq!(extract_missing.len(), 4, "抽取层缺项：{extract_missing:?}");
        assert_eq!(r4.len(), extract_missing.len(), "判定层与抽取层一一对应");

        // 每条 R4 的字段路径对应抽取层缺项字段（lab_items[i].<field>）
        for v in &r4 {
            assert!(
                v.field_path.starts_with("lab_items["),
                "R4 缺项字段路径：{}",
                v.field_path
            );
            let idx: usize = v
                .field_path
                .strip_prefix("lab_items[")
                .and_then(|s| s.split(']').next())
                .and_then(|s| s.parse().ok())
                .expect("lab_items[i] 下标");
            let field = v.field_path.rsplit('.').next().unwrap();
            assert!(
                extracts[idx].missing.contains(&field),
                "lab_items[{idx}].{field} 应在抽取层缺项内：{:?}",
                extracts[idx].missing
            );
        }

        // 空集合不按空通过（既有口径，复述断言）
        let mut empty = base_form();
        empty.lab_items.clear();
        assert!(judge(&empty).iter().any(|v| v.rule_id == "R4" && v.field_path == "lab_items"));
    }

    #[test]
    fn every_verdict_carries_basis() {
        let mut form = base_form();
        form.invitation.invited_physician.title = None;
        form.lab_items[0].org = None;
        form.lab_items[0].report_no = None;
        let verdicts = judge(&form);
        assert_eq!(verdicts.len(), 3);
        for v in &verdicts {
            assert!(!v.basis_doc.is_empty());
            assert!(!v.basis_clause.is_empty());
            assert!(!v.basis_quote.is_empty());
        }
    }

    #[test]
    fn empty_lab_items_is_not_a_pass() {
        let mut form = base_form();
        form.lab_items.clear();
        let verdicts = judge(&form);
        assert!(verdicts.iter().any(|v| v.rule_id == "R4" && v.field_path == "lab_items"));
    }

    #[test]
    fn r5_diagnosis_both_required() {
        let mut form = base_form();
        form.diagnosis_code = None;
        let verdicts = judge(&form);
        assert_eq!(verdicts.len(), 1);
        assert_eq!(verdicts[0].rule_id, "R5");
        assert_eq!(verdicts[0].field_path, "diagnosis_code");

        let mut both = base_form();
        both.diagnosis_name = None;
        both.diagnosis_code = None;
        let verdicts = judge(&both);
        assert_eq!(verdicts.len(), 2, "双缺 → 两条独立缺项");
    }

    #[test]
    fn r7_explicit_false_is_blocked_none_is_skipped() {
        let mut form = base_form();
        form.agreement_present = Some(false);
        form.informed_consent = Some(false);
        let verdicts = judge(&form);
        assert_eq!(verdicts.len(), 2);
        assert!(verdicts.iter().all(|v| v.rule_id == "R7"));

        // None（文件投递未携带附件元数据）→ 跳过不产缺项（v1 口径，任务 39 收紧）
        let mut none_form = base_form();
        none_form.agreement_present = None;
        none_form.realname_verified = None;
        none_form.informed_consent = None;
        assert!(judge(&none_form).is_empty());
    }

    #[test]
    fn r7_each_of_three_items_individually() {
        // 任务 39：三件套（合作协议 / 实名核验 / 知情同意）逐字段用例——
        // None 不产缺项（文件投递来源不携带附件元数据，v1 口径）；
        // Some(false) 被拦截且缺项字段路径精确到该字段
        let fields: Vec<(&str, fn(&mut IntakeForm, Option<bool>))> = vec![
            ("agreement_present", |f, v| f.agreement_present = v),
            ("realname_verified", |f, v| f.realname_verified = v),
            ("informed_consent", |f, v| f.informed_consent = v),
        ];
        for (path, set) in fields {
            // None → 跳过
            let mut form = base_form();
            set(&mut form, None);
            let verdicts = judge(&form);
            assert!(
                verdicts.iter().all(|v| v.field_path != path),
                "「{path}」= None 不得产缺项：{verdicts:?}"
            );
            // Some(false) → 恰一条 R7，字段路径精确
            let mut form2 = base_form();
            set(&mut form2, Some(false));
            let verdicts2 = judge(&form2);
            let r7: Vec<&Verdict> = verdicts2.iter().filter(|v| v.rule_id == "R7").collect();
            assert_eq!(r7.len(), 1, "「{path}」= false 应恰产一条 R7：{verdicts2:?}");
            assert_eq!(r7[0].field_path, path);
            assert!(!r7[0].basis_clause.is_empty(), "记录依据条款");
            assert!(!r7[0].basis_quote.is_empty(), "记录依据原文摘录");
        }
    }

    #[test]
    fn r9_r10_produce_no_rule_verdicts() {
        // 院内字典 · 经验推断规则不产缺项（人工标记随归并层落地）——
        // 即使检验项单位缺失/区间反写，规则层也不得伪装判定
        let mut form = base_form();
        form.lab_items[0].unit = None;
        form.lab_items[0].ref_range = Some("<0.4 或 >7.0".into());
        let verdicts = judge(&form);
        assert!(verdicts.is_empty(), "R9/R10 不产规则缺项：{verdicts:?}");
    }

    #[test]
    fn judge_is_deterministic_across_runs() {
        let mut form = base_form();
        form.invitation.invited_physician.title = None;
        form.diagnosis_code = None;
        form.lab_items[0].org = None;
        let first = judge(&form);
        for _ in 0..4 {
            assert_eq!(judge(&form), first, "同一输入判定必须可复现");
        }
        assert!(!first.is_empty());
    }

    #[test]
    fn registry_order_is_stable() {
        let table = rules::registry();
        let ids: Vec<&str> = table.iter().map(|r| r.id).collect();
        assert_eq!(ids, vec!["R1", "R2", "R3", "R4", "R5", "R6", "R7", "R8", "R9", "R10"]);
        // 裁剪表同样可用（测试注入路径）
        let r1_only: Vec<RuleDefinition> =
            table.iter().filter(|r| r.id == "R1").cloned().collect();
        let mut form = base_form();
        form.invitation.purpose = None;
        let verdicts = judge_with_registry(&form, &r1_only);
        assert_eq!(verdicts.len(), 1);
        assert_eq!(verdicts[0].rule_id, "R1");
    }
}
