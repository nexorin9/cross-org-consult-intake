//! 受理单内部统一结构 `IntakeForm`。
//!
//! 四路取数适配层（区域平台 REST / 基层 HIS 文件投递 / 本院只读 SQL 视图 /
//! HL7 v2 `ORU^R01`）必须产出**同一个** `IntakeForm`，逐字段相等；
//! 仅来源标记字段（`source_format` / `alias_resolution` /
//! `unit_conversion_applied`）允许不同。
//!
//! 字段口径见 round 根 `spec.md` §2「最小数据格式与字段要求」。

use serde::{Deserialize, Serialize};

/// 缺失值占位文案。**禁止**用 `0` / 空串 / 当天日期顶替缺失。
pub const MISSING: &str = "缺失";

/// 受理单决定。取值集合与受理单 JSON Schema 的 `decision` 枚举严格一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// 受理
    Accept,
    /// 退回补件
    ReturnForCompletion,
}

impl Decision {
    /// 中文口径（界面与产物用）
    pub fn as_zh(&self) -> &'static str {
        match self {
            Decision::Accept => "受理",
            Decision::ReturnForCompletion => "退回补件",
        }
    }
}

/// 拟邀请医师（机构外会诊五要素之一：专业与技术职务任职资格）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InvitedPhysician {
    /// 姓名
    pub name: Option<String>,
    /// 专业（对应「拟邀请医师的专业」）
    pub specialty: Option<String>,
    /// 技术职务任职资格（对应「…和技术职务任职资格」）
    pub title: Option<String>,
}

/// 会诊邀请五要素（对应 R1）。
///
/// 五要素任一缺失 → 产出一条缺项判定，每条带条款出处。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Invitation {
    /// 邀请事由
    pub invitation_reason: Option<String>,
    /// 目的
    pub purpose: Option<String>,
    /// 时间安排
    pub schedule: Option<String>,
    /// 患者相关病历摘要
    pub record_summary: Option<String>,
    /// 拟邀请医师（专业 + 技术职务任职资格）
    pub invited_physician: InvitedPhysician,
}

/// 检查检验资料项（对应 R4 三元组 / R5 诊断）。
///
/// R4 三元组 = `{org, performed_at, report_no}`：缺哪一项报哪一项，
/// 不笼统写「检验资料不全」。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LabItem {
    /// 检验项目名称
    pub item_name: Option<String>,
    /// 检验项目编码
    pub item_code: Option<String>,
    /// 检验值
    pub value: Option<String>,
    /// 单位
    pub unit: Option<String>,
    /// 参考区间
    pub ref_range: Option<String>,
    /// 提供服务的医疗机构（R4）
    pub org: Option<String>,
    /// 检查检验时间（R4）
    pub performed_at: Option<String>,
    /// 报告号（R4）
    pub report_no: Option<String>,
    /// 该项是否已拆出独立单位（值与单位同格时由取数层拆分）
    pub unit_split_applied: Option<bool>,
}

/// 别名归并证据（口径元数据）。归并必须留痕：原写法 → 目标键 + 别名条目。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AliasResolution {
    /// 原始写法
    pub original: String,
    /// 归并到的目标键
    pub normalized_key: String,
    /// 依据（别名条目 / 字典版本）
    pub evidence: String,
}

/// 单位换算留痕。`factor` 与 `rule_id` 让事后能回算「这个数为什么被改了」。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnitConversion {
    pub from: String,
    pub to: String,
    pub factor: f64,
    pub rule_id: String,
    pub source: String,
}

/// 受理单内部统一结构。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct IntakeForm {
    /// 区域平台主键（必填非空）
    pub request_id: String,
    /// 区域患者主索引。**匹配不上即拒识转人工，绝不模糊匹配。**
    pub region_patient_ref: Option<String>,
    /// 来源机构
    pub source_org: Option<String>,
    /// 平台收到时间
    pub received_at: Option<String>,

    /// 会诊邀请五要素（R1）
    pub invitation: Invitation,

    /// 受理决定（R2）
    pub decision: Option<Decision>,
    /// 退回理由（R2：退回时必填）
    pub return_reason: Option<String>,

    /// 诊疗意见作者（R3）
    pub response_author: Option<String>,
    /// 作者角色（R3：须在注册医师目录内）
    pub author_role: Option<String>,
    /// 是否已签名（R3）
    pub signature_present: Option<bool>,
    /// 是否已附报告（R3）
    pub report_attached: Option<bool>,

    /// 检查检验资料（R4 / R5）
    pub lab_items: Vec<LabItem>,
    /// 诊断名称（R5：须与代码并填）
    pub diagnosis_name: Option<String>,
    /// 诊断代码（R5：须与名称并填）
    pub diagnosis_code: Option<String>,

    /// 机构外准入三件套（R7）
    pub agreement_present: Option<bool>,
    pub realname_verified: Option<bool>,
    pub informed_consent: Option<bool>,

    /// 口径元数据
    pub source_format: String,
    pub alias_resolution: Vec<AliasResolution>,
    pub unit_conversion_applied: Vec<UnitConversion>,
}

impl IntakeForm {
    /// 字段是否缺失（`None` 或全空白）。
    pub fn is_missing(v: &Option<String>) -> bool {
        match v {
            None => true,
            Some(s) => s.trim().is_empty(),
        }
    }

    /// 展示用取值：缺失统一显示 `缺失`，不显示空串。
    pub fn display(v: &Option<String>) -> &str {
        match v {
            None => MISSING,
            Some(s) if s.trim().is_empty() => MISSING,
            Some(s) => s.as_str(),
        }
    }

    /// 检验项三元组里缺失的字段名（`org` / `performed_at` / `report_no`）。
    pub fn missing_triple_fields(item: &LabItem) -> Vec<&'static str> {
        let mut out = Vec::new();
        if Self::is_missing(&item.org) {
            out.push("org");
        }
        if Self::is_missing(&item.performed_at) {
            out.push("performed_at");
        }
        if Self::is_missing(&item.report_no) {
            out.push("report_no");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_never_becomes_zero_or_empty() {
        assert_eq!(IntakeForm::display(&None), MISSING);
        assert_eq!(IntakeForm::display(&Some("  ".to_string())), MISSING);
        assert!(IntakeForm::is_missing(&None));
        assert!(!IntakeForm::is_missing(&Some("肾内科".to_string())));
    }

    #[test]
    fn triple_missing_fields_are_itemised() {
        let item = LabItem {
            item_name: Some("血清肌酐".to_string()),
            ..Default::default()
        };
        assert_eq!(
            IntakeForm::missing_triple_fields(&item),
            vec!["org", "performed_at", "report_no"]
        );
    }
}
