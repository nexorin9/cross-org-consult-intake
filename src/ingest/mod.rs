//! 取数适配层。
//!
//! 四路取数（区域平台 REST / 基层 HIS 文件投递 / 本院只读 SQL 视图 /
//! HL7 v2 `ORU^R01`）必须产出**同一个** `IntakeForm`，逐字段相等；
//! 仅来源标记字段允许不同。本任务落地其中两路文件投递形态：
//! xlsx（多表头 + 合并单元格 + 空值脏行）与 csv（GB18030 生僻字）。
//!
//! 两条纪律贯穿本层：
//! - **空值不填零**：缺失一律标「缺失」，绝不填 `0` / 空串 / 当天日期。
//! - **脏数据逐条点名**：缺列列出缺哪几列，脏行逐行报行号，不静默丢弃。
//!
//! 模块划分（任务 7 起）：
//! - [`errors`] —— 统一错误分类（五类，机器可判码 + 可读文案 + 可重试性）；
//! - [`source`]（`trait.rs`）—— `IntakeSource` 统一接口与文件两路包装；
//! - [`file_xlsx`] / [`file_csv`] —— 文件投递两路实现；
//! - 本文件 —— 共享装配逻辑（表头同义词 / 记录序列 → `IntakeForm` / 值单位拆分）。

pub mod errors;
pub mod file_csv;
pub mod hl7_oru;
pub mod local_view;
pub mod file_xlsx;

#[path = "trait.rs"]
pub mod source;

pub use errors::IngestError;

use std::collections::{BTreeMap, BTreeSet};

use crate::core::model::{IntakeForm, LabItem};

/// 一行原始记录（表头名已归一到内部字段名）。
#[derive(Debug, Clone, Default)]
pub struct Record {
    /// 1-based 行号（用于回溯原表位置）
    pub row_no: usize,
    /// 内部字段名 → 单元格值（空单元格不进 map）
    pub cells: BTreeMap<String, String>,
}

/// 取数结果元信息（写进 `IntakeForm` 的口径元数据与日志）。
#[derive(Debug, Clone, Default)]
pub struct IngestMeta {
    /// 来源格式标记（如 `xlsx` / `csv-gb18030`）
    pub source_format: String,
    /// 实际使用的字符编码
    pub encoding: Option<String>,
    /// 被跳过的表头前行号（多表头场景）
    pub skipped_header_rows: Vec<usize>,
    /// 脏行行号（逐行报，不静默丢弃）
    pub dirty_rows: Vec<usize>,
    /// 表头认不出时列出的未知列名
    pub unknown_columns: Vec<String>,
    /// 合并区域引用列表（如 `A4:A6`；任务 8）
    pub merged_ranges: Vec<String>,
    /// 合并单元格来源标记（任务 8：sheet + 行号 + 是否来自合并区 + 原值行）
    pub source_markers: Vec<SourceMarker>,
    /// 超长字段截断标记（任务 23：字段 + 原长 + 截断后长；截断计数进结果摘要）
    pub truncations: Vec<TruncationMark>,
    /// 取数层提示（任务 24：单位缺失待人工确认 / 重复投递标记 / 私有段跳过计数等——
    /// 来源标记类诊断信息，不参与四路一致性比对的字段集合）
    pub notices: Vec<String>,
}

/// 合并单元格来源标记（任务 8）：记录 sheet + 行号 + 是否来自合并区。
///
/// 合并区只在上格有值，向下填充的每个值都要能回溯「原值在哪一行、
/// 来自哪个合并区」，便于对照原表核对。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceMarker {
    /// 工作表名
    pub sheet: String,
    /// 内部字段名（归一后的表头）
    pub field: String,
    /// 本记录所在行号（1-based）
    pub row_no: usize,
    /// 原值所在行（合并区左上角）
    pub value_row: usize,
    /// 是否来自合并区域
    pub from_merged_region: bool,
    /// 合并区域引用（如 `A4:A6`）
    pub range_ref: String,
}

/// 超长字段截断标记（任务 23）：截断必须留痕（原长 + 截断后长），不静默改数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TruncationMark {
    /// 字段名（内部字段名或列名）
    pub field: String,
    /// 原长度（字符）
    pub original_len: usize,
    /// 截断后长度（字符）
    pub truncated_len: usize,
    /// 所在行号（1-based；0 = 不适用）
    pub row_no: usize,
}

/// 内部字段名（归一后的表头）。
pub mod field {
    pub const REQUEST_ID: &str = "request_id";
    pub const REGION_PATIENT_REF: &str = "region_patient_ref";
    pub const SOURCE_ORG: &str = "source_org";
    pub const RECEIVED_AT: &str = "received_at";
    pub const INVITATION_REASON: &str = "invitation_reason";
    pub const PURPOSE: &str = "purpose";
    pub const SCHEDULE: &str = "schedule";
    pub const RECORD_SUMMARY: &str = "record_summary";
    pub const PHYSICIAN_NAME: &str = "physician_name";
    pub const PHYSICIAN_SPECIALTY: &str = "physician_specialty";
    pub const PHYSICIAN_TITLE: &str = "physician_title";
    pub const ITEM_NAME: &str = "item_name";
    pub const ITEM_CODE: &str = "item_code";
    pub const VALUE: &str = "value";
    pub const UNIT: &str = "unit";
    pub const REF_RANGE: &str = "ref_range";
    pub const ORG: &str = "org";
    pub const PERFORMED_AT: &str = "performed_at";
    pub const REPORT_NO: &str = "report_no";
    pub const DIAGNOSIS_NAME: &str = "diagnosis_name";
    pub const DIAGNOSIS_CODE: &str = "diagnosis_code";
}

/// 核心必备字段（缺列 → 逐个点名报错，不静默跳过、不用默认值顶替；任务 23）。
///
/// 口径：一份「会诊申请」至少要有请求编号与五要素中的可判定项 + 检验项目列；
/// 单元格**有列但值为空**属于材料缺项（由规则引擎产带依据的判定），
/// **连列都没有**属于格式不合（取数层显式报错）——两种语义不混。
pub const CORE_REQUIRED_FIELDS: [(&str, &str); 8] = [
    (field::REQUEST_ID, "申请编号（区域平台主键，必填非空）"),
    (field::INVITATION_REASON, "邀请事由（五要素之一）"),
    (field::PURPOSE, "目的（五要素之一）"),
    (field::SCHEDULE, "时间安排（五要素之一）"),
    (field::RECORD_SUMMARY, "病历摘要（五要素之一）"),
    (field::PHYSICIAN_SPECIALTY, "拟邀请医师专业（五要素之一）"),
    (field::PHYSICIAN_TITLE, "技术职务任职资格（五要素之一）"),
    (field::ITEM_NAME, "检验项目（检查检验资料）"),
];

/// 返回缺失的核心字段（字段名 + 期望含义），按 [`CORE_REQUIRED_FIELDS`] 顺序。
pub fn missing_core_fields(present: &BTreeSet<&str>) -> Vec<(&'static str, &'static str)> {
    CORE_REQUIRED_FIELDS
        .iter()
        .filter(|(f, _)| !present.contains(*f))
        .map(|(f, meaning)| (*f, *meaning))
        .collect()
}

/// 单字段最大长度（字符）——超长截断并打标（任务 23）。
///
/// 口径：截断是**展示层与判定层的保护**（防止超长字段拖垮受理单渲染与
/// 下游写回），原长被记录在 [`TruncationMark`] 里可回溯原表；
/// 绝不静默改数——截断计数与明细进取数摘要。
pub const MAX_FIELD_LEN: usize = 500;

/// 截断超长单元格并记录标记；未超长原样返回。
pub fn truncate_cell(
    field_name: &str,
    value: &str,
    row_no: usize,
    truncations: &mut Vec<TruncationMark>,
) -> String {
    let len = value.chars().count();
    if len > MAX_FIELD_LEN {
        let truncated: String = value.chars().take(MAX_FIELD_LEN).collect();
        truncations.push(TruncationMark {
            field: field_name.to_string(),
            original_len: len,
            truncated_len: MAX_FIELD_LEN,
            row_no,
        });
        truncated
    } else {
        value.to_string()
    }
}

/// 单值列：这些列在导出表里只出现一次（合并单元格向下填充）。
pub const SCALAR_FIELDS: [&str; 13] = [
    field::REQUEST_ID,
    field::REGION_PATIENT_REF,
    field::SOURCE_ORG,
    field::RECEIVED_AT,
    field::INVITATION_REASON,
    field::PURPOSE,
    field::SCHEDULE,
    field::RECORD_SUMMARY,
    field::PHYSICIAN_NAME,
    field::PHYSICIAN_SPECIALTY,
    field::PHYSICIAN_TITLE,
    field::DIAGNOSIS_NAME,
    field::DIAGNOSIS_CODE,
];

/// 检验项列：每行一个检验项。
pub const LAB_FIELDS: [&str; 8] = [
    field::ITEM_NAME,
    field::ITEM_CODE,
    field::VALUE,
    field::UNIT,
    field::REF_RANGE,
    field::ORG,
    field::PERFORMED_AT,
    field::REPORT_NO,
];

/// 表头同义词 → 内部字段名。
///
/// 同义词覆盖基层 HIS 导出里常见的写法差异（含全角括号、空格、后缀）。
const HEADER_SYNONYMS: [(&str, &str); 38] = [
    ("申请编号", field::REQUEST_ID),
    ("请求编号", field::REQUEST_ID),
    ("会诊申请编号", field::REQUEST_ID),
    ("申请单号", field::REQUEST_ID),
    ("区域患者主索引", field::REGION_PATIENT_REF),
    ("患者主索引", field::REGION_PATIENT_REF),
    ("区域主索引", field::REGION_PATIENT_REF),
    ("主索引", field::REGION_PATIENT_REF),
    ("来源机构", field::SOURCE_ORG),
    ("申请机构", field::SOURCE_ORG),
    ("基层机构", field::SOURCE_ORG),
    ("转出机构", field::SOURCE_ORG),
    ("收到时间", field::RECEIVED_AT),
    ("到达时间", field::RECEIVED_AT),
    ("平台接收时间", field::RECEIVED_AT),
    ("邀请事由", field::INVITATION_REASON),
    ("会诊事由", field::INVITATION_REASON),
    ("事由", field::INVITATION_REASON),
    ("目的", field::PURPOSE),
    ("会诊目的", field::PURPOSE),
    ("时间安排", field::SCHEDULE),
    ("会诊时间", field::SCHEDULE),
    ("安排时间", field::SCHEDULE),
    ("病历摘要", field::RECORD_SUMMARY),
    ("患者病历摘要", field::RECORD_SUMMARY),
    ("病历资料摘要", field::RECORD_SUMMARY),
    ("拟邀请医师", field::PHYSICIAN_NAME),
    ("邀请医师", field::PHYSICIAN_NAME),
    ("医师姓名", field::PHYSICIAN_NAME),
    ("拟邀请医师专业", field::PHYSICIAN_SPECIALTY),
    ("医师专业", field::PHYSICIAN_SPECIALTY),
    ("专业方向", field::PHYSICIAN_SPECIALTY),
    ("技术职务任职资格", field::PHYSICIAN_TITLE),
    ("任职资格", field::PHYSICIAN_TITLE),
    ("技术职称", field::PHYSICIAN_TITLE),
    ("检验项目", field::ITEM_NAME),
    ("检验名称", field::ITEM_NAME),
    ("检验值", field::VALUE),
];

/// 检验相关的其余同义词（第二段，避免超出上一段长度）。
const HEADER_SYNONYMS_2: [(&str, &str); 23] = [
    ("结果", field::VALUE),
    ("测定值", field::VALUE),
    ("检验结果", field::VALUE),
    ("单位", field::UNIT),
    ("计量单位", field::UNIT),
    ("参考区间", field::REF_RANGE),
    ("参考范围", field::REF_RANGE),
    ("正常参考区间", field::REF_RANGE),
    ("提供机构", field::ORG),
    ("检验机构", field::ORG),
    ("提供服务的医疗机构", field::ORG),
    ("检查检验时间", field::PERFORMED_AT),
    ("检验时间", field::PERFORMED_AT),
    ("报告号", field::REPORT_NO),
    ("报告编号", field::REPORT_NO),
    ("检验报告号", field::REPORT_NO),
    ("项目编码", field::ITEM_CODE),
    ("检验项目编码", field::ITEM_CODE),
    ("检验编码", field::ITEM_CODE),
    ("诊断名称", field::DIAGNOSIS_NAME),
    ("诊断", field::DIAGNOSIS_NAME),
    ("诊断代码", field::DIAGNOSIS_CODE),
    ("诊断编码", field::DIAGNOSIS_CODE),
];

/// 表头归一：去空白、全角括号转半角、去尾部星号。
pub fn normalize_header(raw: &str) -> String {
    let mut s: String = raw.trim().chars().filter(|c| !c.is_whitespace()).collect();
    s = s
        .replace('（', "(")
        .replace('）', ")")
        .replace('：', ":")
        .replace('*', "");
    s
}

/// 表头名 → 内部字段名（认不出返回 `None`）。
pub fn canonical_header(raw: &str) -> Option<&'static str> {
    let n = normalize_header(raw);
    for (k, v) in HEADER_SYNONYMS.iter().chain(HEADER_SYNONYMS_2.iter()) {
        if normalize_header(k) == n {
            return Some(v);
        }
    }
    None
}

/// 把记录序列装配成 `IntakeForm`。
///
/// - 单值列做**向下填充**（合并单元格只在上格有值）；
/// - 检验项列每行一个检验项；整行检验列全空的行记为脏行（逐行报行号）；
/// - 空值一律不填零，缺失保持 `None`。
///
/// 返回 `(受理单, 脏行行号列表)`——脏行行号必须 surfaced 进取数元信息
/// （逐行报出，不静默丢弃；任务 8 修正：此前脏行计数未返回调用方）。
pub fn build_intake_form(records: Vec<Record>, meta: &IngestMeta) -> (IntakeForm, Vec<usize>) {
    let mut records = records;

    // 1) 单值列向下填充（合并单元格只在上格有值）
    let mut carried: BTreeMap<String, String> = BTreeMap::new();
    for rec in records.iter_mut() {
        for f in SCALAR_FIELDS {
            if let Some(v) = rec.cells.get(f).cloned() {
                carried.insert(f.to_string(), v);
            } else if let Some(v) = carried.get(f) {
                rec.cells.insert(f.to_string(), v.clone());
            }
        }
    }

    // 2) 拆检验项；整行检验列全空 → 脏行
    let mut lab_items: Vec<LabItem> = Vec::new();
    let mut dirty_rows: Vec<usize> = Vec::new();
    for rec in records.iter() {
        let has_lab = LAB_FIELDS.iter().any(|f| rec.cells.contains_key(*f));
        if !has_lab {
            dirty_rows.push(rec.row_no);
            continue;
        }
        let get = |f: &str| rec.cells.get(f).cloned();
        let (value, unit, split_applied) = split_value_unit(get(field::VALUE), get(field::UNIT));
        lab_items.push(LabItem {
            item_name: get(field::ITEM_NAME),
            item_code: get(field::ITEM_CODE),
            value,
            unit,
            ref_range: get(field::REF_RANGE),
            org: get(field::ORG),
            performed_at: get(field::PERFORMED_AT),
            report_no: get(field::REPORT_NO),
            unit_split_applied: split_applied,
        });
    }

    // 3) 单值字段取基线记录：优先「有检验列且请求编号非空」的行（视图行序
    //    不受取数层保证，空标头行排前时不能让它当基线），退化到首个有检验列的行
    let base = records
        .iter()
        .find(|r| {
            LAB_FIELDS.iter().any(|f| r.cells.contains_key(*f))
                && r.cells
                    .get(field::REQUEST_ID)
                    .map(|v| !v.trim().is_empty())
                    .unwrap_or(false)
        })
        .or_else(|| {
            records
                .iter()
                .find(|r| LAB_FIELDS.iter().any(|f| r.cells.contains_key(*f)))
        })
        .or_else(|| records.first())
        .cloned()
        .unwrap_or_default();
    let get = |f: &str| base.cells.get(f).cloned();

    (
        IntakeForm {
            request_id: get(field::REQUEST_ID).unwrap_or_default(),
            region_patient_ref: get(field::REGION_PATIENT_REF),
            source_org: get(field::SOURCE_ORG),
            received_at: get(field::RECEIVED_AT),
            invitation: crate::core::model::Invitation {
                invitation_reason: get(field::INVITATION_REASON),
                purpose: get(field::PURPOSE),
                schedule: get(field::SCHEDULE),
                record_summary: get(field::RECORD_SUMMARY),
                invited_physician: crate::core::model::InvitedPhysician {
                    name: get(field::PHYSICIAN_NAME),
                    specialty: get(field::PHYSICIAN_SPECIALTY),
                    title: get(field::PHYSICIAN_TITLE),
                },
            },
            decision: None,
            return_reason: None,
            response_author: None,
            author_role: None,
            signature_present: None,
            report_attached: None,
            lab_items,
            diagnosis_name: get(field::DIAGNOSIS_NAME),
            diagnosis_code: get(field::DIAGNOSIS_CODE),
            agreement_present: None,
            realname_verified: None,
            informed_consent: None,
            source_format: meta.source_format.clone(),
            alias_resolution: Vec::new(),
            unit_conversion_applied: Vec::new(),
        },
        dirty_rows,
    )
}

/// 值与单位拆分。
///
/// 返回 `(值, 单位, 是否做过拆分)`：
/// - `Some(true)`：值与单位同格，已拆分；
/// - `Some(false)`：单位列本身有值，未拆分；
/// - `None`：单位缺失且无法从值里拆出 → **待人工确认**（不猜、不默认补单位）。
pub fn split_value_unit(
    value: Option<String>,
    unit: Option<String>,
) -> (Option<String>, Option<String>, Option<bool>) {
    let value = value.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let unit = unit.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    match (&value, &unit) {
        (None, _) => (None, unit, None),
        (Some(_), Some(u)) => (value, Some(u.clone()), Some(false)),
        (Some(v), None) => match try_split(v) {
            Some((val, u)) => (Some(val), Some(u), Some(true)),
            None => (value, None, None),
        },
    }
}

/// 从「96 umol/L」这类值里拆出数值与单位。拆不动就返回 `None`（**不猜**）。
fn try_split(value: &str) -> Option<(String, String)> {
    let s = value.trim();
    let (head, tail) = s.rsplit_once(char::is_whitespace)?;
    let head = head.trim();
    let tail = tail.trim();
    if head.is_empty() || tail.is_empty() {
        return None;
    }
    if head.parse::<f64>().is_err() {
        return None;
    }
    if !looks_like_unit(tail) {
        return None;
    }
    Some((head.to_string(), tail.to_string()))
}

/// 单位字样粗判：含 `/`、以 `%` 结尾，或常见单位缩写。
fn looks_like_unit(t: &str) -> bool {
    t.contains('/')
        || t.ends_with('%')
        || matches!(t, "mg" | "g" | "kg" | "ml" | "L" | "mmHg" | "次/分" | "个")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_synonyms_normalise() {
        assert_eq!(canonical_header("请求编号"), Some(field::REQUEST_ID));
        assert_eq!(canonical_header(" 技术职务任职资格 "), Some(field::PHYSICIAN_TITLE));
        assert_eq!(canonical_header("检验项目（酶法）"), None);
        assert_eq!(normalize_header("检验项目（酶法）"), "检验项目(酶法)");
    }

    #[test]
    fn value_unit_split() {
        let (v, u, s) = split_value_unit(Some("96 umol/L".into()), None);
        assert_eq!(v.as_deref(), Some("96"));
        assert_eq!(u.as_deref(), Some("umol/L"));
        assert_eq!(s, Some(true));

        let (v, u, s) = split_value_unit(Some("23".into()), Some("U/L".into()));
        assert_eq!(v.as_deref(), Some("23"));
        assert_eq!(u.as_deref(), Some("U/L"));
        assert_eq!(s, Some(false));

        // 拆不动 → 单位保持缺失并标待人工确认，不猜
        let (v, u, s) = split_value_unit(Some("阳性".into()), None);
        assert_eq!(v.as_deref(), Some("阳性"));
        assert_eq!(u, None);
        assert_eq!(s, None);
    }

    #[test]
    fn scalar_columns_fill_down_and_dirty_rows_are_listed() {
        let recs = vec![
            Record {
                row_no: 4,
                cells: [
                    (field::REQUEST_ID.to_string(), "REQ-1".to_string()),
                    (field::INVITATION_REASON.to_string(), "会诊".to_string()),
                    (field::ITEM_NAME.to_string(), "血清肌酐".to_string()),
                ]
                .into_iter()
                .collect(),
            },
            Record {
                row_no: 5,
                cells: [(field::ITEM_NAME.to_string(), "谷丙转氨酶".to_string())]
                    .into_iter()
                    .collect(),
            },
            Record { row_no: 6, cells: BTreeMap::new() },
        ];
        let meta = IngestMeta {
            source_format: "xlsx".into(),
            ..Default::default()
        };
        let (form, dirty) = build_intake_form(recs, &meta);
        assert_eq!(form.request_id, "REQ-1");
        assert_eq!(form.lab_items.len(), 2);
        assert_eq!(form.invitation.invitation_reason.as_deref(), Some("会诊"));
        assert_eq!(dirty, vec![6], "脏行行号必须返回调用方（逐行报出）");
    }

    #[test]
    fn missing_core_fields_lists_in_declared_order() {
        // 任务 23：缺列点名——按 CORE_REQUIRED_FIELDS 顺序列出（字段名 + 期望含义）
        let present: BTreeSet<&str> = [field::REQUEST_ID, field::ITEM_NAME]
            .into_iter()
            .collect();
        let missing = missing_core_fields(&present);
        assert_eq!(missing.len(), 6, "8 个核心字段缺 2 个 → 点名 6 个");
        assert_eq!(missing[0].0, field::INVITATION_REASON);
        assert_eq!(missing.last().unwrap().0, field::PHYSICIAN_TITLE);
        for (_, meaning) in &missing {
            assert!(!meaning.is_empty(), "每个缺列都要带期望含义");
        }
        // 全齐 → 无缺失
        let all: BTreeSet<&str> = CORE_REQUIRED_FIELDS.iter().map(|(f, _)| *f).collect();
        assert!(missing_core_fields(&all).is_empty());
    }

    #[test]
    fn truncate_cell_marks_only_when_overlong() {
        let mut marks: Vec<TruncationMark> = Vec::new();
        // 未超长 → 原样返回，无标记
        let short = truncate_cell("f", "短文本", 2, &mut marks);
        assert_eq!(short, "短文本");
        assert!(marks.is_empty());
        // 超长 → 截断到 MAX_FIELD_LEN + 标记（字段 / 原长 / 截断后长 / 行号）
        let long: String = "字".repeat(MAX_FIELD_LEN + 100);
        let cut = truncate_cell("record_summary", &long, 3, &mut marks);
        assert_eq!(cut.chars().count(), MAX_FIELD_LEN);
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0].field, "record_summary");
        assert_eq!(marks[0].original_len, MAX_FIELD_LEN + 100);
        assert_eq!(marks[0].truncated_len, MAX_FIELD_LEN);
        assert_eq!(marks[0].row_no, 3);
    }
}
