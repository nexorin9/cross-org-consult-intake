//! 规则表 registry：R1–R10 每条规则带 id / 依据 / 算子 / 严重级 / 口径来源 / 可判定性。
//!
//! 把判定依据从散落注释变成一张**可增删的表**：新增一条规则只改数据不改代码
//! （执行引擎在任务 11 落地 DSL 后按本表驱动）。
//!
//! ## 口径来源三档（spec.md §6 纪律）
//!
//! - **国家文件**：依据可在官方文号条款中定位（25号 / 8号 / 55号文）；
//! - **地方细则**：阈值类口径取自地方文件，**必须显式标注**且可配置
//!   （R8 会诊时限：国卫医发〔2018〕8号 (二) 2 的 10 分钟 / 24 小时限定
//!   「机构内」，机构外阈值取自地方细则并标「阈值待填」）；
//! - **院内约定 / 院内字典 · 经验推断**：R9 / R10 无国家规范依据，
//!   进 `basis::PENDING_BASIS` 待确认清单，不伪装成硬规则。

use serde::{Deserialize, Serialize};

use super::basis::{
    self, BasisRef, PENDING_BASIS, R1_BASIS, R2_BASIS, R3_BASIS, R4_BASIS, R5_BASIS, R6_BASIS,
    R7_BASIS, R8_BASIS,
};
use crate::judge::engine::Severity;

/// 口径来源三档。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaliberSource {
    /// 国家文件（官方文号条款可定位）
    National,
    /// 地方细则（阈值类口径，须显式标注且可配置）
    Local,
    /// 院内约定 / 院内字典（经验推断，进待确认清单）
    Hospital,
}

impl CaliberSource {
    /// 中文口径（界面与产物用）。
    pub fn as_zh(&self) -> &'static str {
        match self {
            CaliberSource::National => "国家文件",
            CaliberSource::Local => "地方细则",
            CaliberSource::Hospital => "院内约定",
        }
    }
}

/// 可判定性。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Decidability {
    /// 可判定（结构/字典/算式可机器判定）
    Decidable,
    /// 部分可判定（阈值或分组依赖外部配置，缺失时显式跳过并提示）
    PartiallyDecidable,
    /// 不可判定（无国家规范依据，只进人工清单，不进硬规则）
    Undecidable,
}

impl Decidability {
    /// 中文口径。
    pub fn as_zh(&self) -> &'static str {
        match self {
            Decidability::Decidable => "可判定",
            Decidability::PartiallyDecidable => "部分可判定",
            Decidability::Undecidable => "不可判定（不进硬规则）",
        }
    }
}

/// 一条规则定义。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleDefinition {
    /// 规则编号（R1 … R10）
    pub id: &'static str,
    /// 规则标题（院内口语）
    pub title: &'static str,
    /// 依据条款载体（文号 + 条款号 + 原文）
    pub basis: BasisRef,
    /// 判定算子名（任务 11 DSL 注册表按此分派；此处先声明）
    pub operator: &'static str,
    /// 严重级（阻断 = 不得受理必须补件；提示 = 可受理但需知悉）
    pub severity: Severity,
    /// 口径来源三档
    pub caliber: CaliberSource,
    /// 口径备注（如 R8「地方细则 · 阈值待填」、R9/R10「院内字典 · 经验推断」）
    pub caliber_note: &'static str,
    /// 可判定性
    pub decidability: Decidability,
    /// 依赖字段路径（JSON Pointer 或 字段名，缺项产出的 field_path 从中取）
    pub fields: &'static [&'static str],
}

impl RuleDefinition {
    /// 构造并校验：缺依据（文号/条款/原文任一为空）在构造时即报错，
    /// 不带依据的规则不得进 registry。
    pub fn new(
        id: &'static str,
        title: &'static str,
        basis: BasisRef,
        operator: &'static str,
        severity: Severity,
        caliber: CaliberSource,
        caliber_note: &'static str,
        decidability: Decidability,
        fields: &'static [&'static str],
    ) -> Result<Self, String> {
        if id.is_empty() {
            return Err("规则 id 不得为空".to_string());
        }
        if basis.doc.trim().is_empty() {
            return Err(format!("{id} 缺依据文号（basis_doc）"));
        }
        if basis.clause.trim().is_empty() {
            return Err(format!("{id} 缺依据条款（basis_clause）"));
        }
        if basis.quote.trim().is_empty() {
            return Err(format!("{id} 缺依据原文（basis_quote）——无依据的判定不得进清单"));
        }
        if operator.trim().is_empty() {
            return Err(format!("{id} 缺判定算子声明"));
        }
        Ok(Self {
            id,
            title,
            basis,
            operator,
            severity,
            caliber,
            caliber_note,
            decidability,
            fields,
        })
    }

    /// 口径来源展示串（三档 + 备注，产物与界面直接引用）。
    pub fn caliber_display(&self) -> String {
        if self.caliber_note.is_empty() {
            self.caliber.as_zh().to_string()
        } else {
            format!("{} · {}", self.caliber.as_zh(), self.caliber_note)
        }
    }
}

/// R1–R10 规则表（依据逐条落出处，见 spec.md §6 与 basis.rs）。
pub fn registry() -> Vec<RuleDefinition> {
    vec![
        RuleDefinition::new(
            "R1",
            "会诊邀请五要素齐全（事由/目的/时间安排/病历摘要/拟邀请医师姓名+专业+技术职务任职资格）",
            R1_BASIS,
            "existence",
            Severity::Blocking,
            CaliberSource::National,
            "",
            Decidability::Decidable,
            &[
                "invitation.invitation_reason",
                "invitation.purpose",
                "invitation.schedule",
                "invitation.record_summary",
                "invitation.invited_physician.name",
                "invitation.invited_physician.specialty",
                "invitation.invited_physician.title",
            ],
        )
        .expect("R1 依据齐全"),
        RuleDefinition::new(
            "R2",
            "受邀方须作出接受/不接受决定，不接受须说明理由",
            R2_BASIS,
            "existence",
            Severity::Blocking,
            CaliberSource::National,
            "",
            Decidability::Decidable,
            // when: 路径约定：退回时理由必填（decision 枚举归属由 Decision 类型
            // 与 schema 层保证；enum_belongs 算子已注册供合成规则使用）
            &["when:decision=return_for_completion:return_reason"],
        )
        .expect("R2 依据齐全"),
        RuleDefinition::new(
            "R3",
            "诊疗意见须由医师签名并出具报告（作者角色须在注册医师目录内）",
            R3_BASIS,
            "existence",
            Severity::Blocking,
            CaliberSource::National,
            "",
            Decidability::Decidable,
            // optional: = None 合法（尚无应答）、Some(false) 缺项；
            // set: = 注册医师职务目录归属（目录外待人工确认）
            &[
                "optional:signature_present",
                "set:physician_titles:author_role",
                "optional:report_attached",
            ],
        )
        .expect("R3 依据齐全"),
        RuleDefinition::new(
            "R4",
            "检查检验资料须标明提供机构、检查检验时间及号码（逐检验项三元组）",
            R4_BASIS,
            "existence",
            Severity::Blocking,
            CaliberSource::National,
            "",
            Decidability::Decidable,
            &[
                "lab_items",
                "lab_items[].org",
                "lab_items[].performed_at",
                "lab_items[].report_no",
            ],
        )
        .expect("R4 依据齐全"),
        RuleDefinition::new(
            "R5",
            "诊断名称与代码并填 + 编码三层校验（结构/字典/业务）",
            R5_BASIS,
            "existence+coding_layers",
            Severity::Blocking,
            CaliberSource::National,
            "第三层业务校验（性别-诊断/年龄-诊断）口径来源为院内约定，配置化",
            Decidability::PartiallyDecidable,
            &["diagnosis_name", "diagnosis_code"],
        )
        .expect("R5 依据齐全"),
        RuleDefinition::new(
            "R6",
            "医疗机构应当统一会诊单格式及填写规范（落库前受理单 schema 强制校验）",
            R6_BASIS,
            "schema_enforce",
            Severity::Blocking,
            CaliberSource::National,
            "",
            Decidability::Decidable,
            &["<整单 schema>"],
        )
        .expect("R6 依据齐全"),
        RuleDefinition::new(
            "R7",
            "机构外会诊须遵照国家有关规定（合作协议/实名核验/知情同意三件套）",
            R7_BASIS,
            "existence",
            Severity::Blocking,
            CaliberSource::National,
            "关联 25号 (三)(一) 合作协议与 (二) 知情同意",
            Decidability::Decidable,
            // optional: = None 合法（文件投递来源不携带附件元数据，v1 口径）、
            // Some(false) 缺项（显式缺失即被拦截）
            &[
                "optional:agreement_present",
                "optional:realname_verified",
                "optional:informed_consent",
            ],
        )
        .expect("R7 依据齐全"),
        RuleDefinition::new(
            "R8",
            "会诊时限阈值（机构外阈值取自地方细则，配置化 + 口径来源显式标注）",
            R8_BASIS,
            "numeric_range",
            Severity::Notice,
            CaliberSource::Local,
            "阈值待填：国卫医发〔2018〕8号 (二) 2 的 10 分钟/24 小时限定机构内，机构外阈值待地方细则录入",
            Decidability::PartiallyDecidable,
            &["received_at", "<config:deadline_thresholds>"],
        )
        .expect("R8 依据齐全"),
        RuleDefinition::new(
            "R9",
            "单位换算（院内字典内配对按系数换算；字典外拒识转人工，不擅自改数）",
            BasisRef {
                doc: basis::R9_BASIS_PLACEHOLDER,
                clause: "无国家规范依据条款",
                quote: basis::R9_BASIS_PLACEHOLDER,
            },
            "manual_review",
            Severity::Notice,
            CaliberSource::Hospital,
            "院内字典 · 经验推断（进待确认清单 PENDING_BASIS）",
            Decidability::Undecidable,
            &["lab_items[].unit", "lab_items[].value"],
        )
        .expect("R9 占位依据齐全"),
        RuleDefinition::new(
            "R10",
            "参考区间归一（表内归一为 下限/上限/单位/年龄性别分组；表外原样保留标未归一）",
            BasisRef {
                doc: basis::R10_BASIS_PLACEHOLDER,
                clause: "无国家规范依据条款",
                quote: basis::R10_BASIS_PLACEHOLDER,
            },
            "manual_review",
            Severity::Notice,
            CaliberSource::Hospital,
            "院内字典 · 经验推断（进待确认清单 PENDING_BASIS）",
            Decidability::PartiallyDecidable,
            &["lab_items[].ref_range"],
        )
        .expect("R10 占位依据齐全"),
    ]
}

/// 校验整张 registry：id 唯一、依据齐全、R9/R10 必在待确认清单。
pub fn validate_registry(rules: &[RuleDefinition]) -> Result<(), String> {
    let mut seen: Vec<&str> = Vec::new();
    for r in rules {
        if seen.contains(&r.id) {
            return Err(format!("规则 id 重复：{}", r.id));
        }
        seen.push(r.id);
        if r.basis.doc.trim().is_empty()
            || r.basis.clause.trim().is_empty()
            || r.basis.quote.trim().is_empty()
        {
            return Err(format!("{} 缺依据", r.id));
        }
    }
    for required in ["R9", "R10"] {
        if !PENDING_BASIS.iter().any(|p| p.rule_id == required) {
            return Err(format!("{required} 无国家规范依据，必须在待确认清单中登记"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_has_r1_to_r10_with_nonempty_basis() {
        let rules = registry();
        assert_eq!(rules.len(), 10, "R1–R10 十条初始条目");
        let ids: Vec<&str> = rules.iter().map(|r| r.id).collect();
        assert_eq!(
            ids,
            vec!["R1", "R2", "R3", "R4", "R5", "R6", "R7", "R8", "R9", "R10"]
        );
        for r in &rules {
            assert!(
                !r.basis.clause.is_empty() && !r.basis.quote.is_empty() && !r.basis.doc.is_empty(),
                "{} 的 basis_clause / basis_quote / basis_doc 必须非空",
                r.id
            );
            assert!(!r.fields.is_empty(), "{} 必须声明依赖字段路径", r.id);
        }
    }

    #[test]
    fn registry_passes_validation() {
        assert!(validate_registry(&registry()).is_ok());
    }

    #[test]
    fn rule_without_basis_errors_at_construction() {
        // 缺依据的条目在构造时即报错（不伪装成可判定规则）
        let no_quote = BasisRef {
            doc: "某文号",
            clause: "某条款",
            quote: "  ",
        };
        let err = RuleDefinition::new(
            "RX",
            "测试",
            no_quote,
            "existence",
            Severity::Blocking,
            CaliberSource::National,
            "",
            Decidability::Decidable,
            &["x"],
        )
        .unwrap_err();
        assert!(err.contains("basis_quote"), "错误信息要指明缺哪一段：{err}");

        let no_clause = BasisRef {
            doc: "某文号",
            clause: "",
            quote: "某原文",
        };
        assert!(RuleDefinition::new(
            "RY",
            "测试",
            no_clause,
            "existence",
            Severity::Blocking,
            CaliberSource::National,
            "",
            Decidability::Decidable,
            &["x"]
        )
        .is_err());
    }

    #[test]
    fn r9_r10_are_in_pending_list_and_marked() {
        let rules = registry();
        let r9 = rules.iter().find(|r| r.id == "R9").unwrap();
        let r10 = rules.iter().find(|r| r.id == "R10").unwrap();
        // 口径来源 = 院内约定 + 经验推断标注
        assert_eq!(r9.caliber, CaliberSource::Hospital);
        assert_eq!(r10.caliber, CaliberSource::Hospital);
        assert!(r9.caliber_note.contains("院内字典"));
        assert!(r9.caliber_note.contains("经验推断"));
        // 可判定性不得伪装
        assert_eq!(r9.decidability, Decidability::Undecidable);
        // 待确认清单各占一条
        let pending_r9 = PENDING_BASIS.iter().filter(|p| p.rule_id == "R9").count();
        let pending_r10 = PENDING_BASIS.iter().filter(|p| p.rule_id == "R10").count();
        assert_eq!(pending_r9, 1);
        assert_eq!(pending_r10, 1);
        for p in PENDING_BASIS {
            assert!(!p.missing.is_empty() && !p.affects.is_empty() && !p.confirmer.is_empty());
        }
    }

    #[test]
    fn r8_marks_local_caliber_and_threshold_pending() {
        let rules = registry();
        let r8 = rules.iter().find(|r| r.id == "R8").unwrap();
        assert_eq!(r8.caliber, CaliberSource::Local);
        assert!(r8.caliber_note.contains("阈值待填"));
        assert!(r8.caliber_display().contains("地方细则"));
        // 口径纠偏说明必须随依据可查
        assert!(basis::R8_CALIBER_NOTE.contains("机构内"));
    }

    #[test]
    fn caliber_display_formats_three_tiers() {
        let rules = registry();
        let r1 = rules.iter().find(|r| r.id == "R1").unwrap();
        assert_eq!(r1.caliber_display(), "国家文件");
        let r9 = rules.iter().find(|r| r.id == "R9").unwrap();
        assert_eq!(
            r9.caliber_display(),
            "院内约定 · 院内字典 · 经验推断（进待确认清单 PENDING_BASIS）"
        );
    }
}
