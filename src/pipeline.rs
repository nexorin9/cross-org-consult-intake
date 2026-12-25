//! 管线串接（任务 19）：取数 → 归并 → 判定 → schema 强制 → 四类产物落盘。
//!
//! **任一步失败即整体失败，不产出半份产物**：
//! - 取数失败（配置缺失 / 不可达 / 格式不合）→ 无产物；
//! - schema 不过 → 无产物（问题清单原样上抛，CLI 退出码 4）；
//! - 渲染失败 → 错误上抛（产物目录可能已有部分文件，由调用方清理重跑；
//!   门禁类失败一律发生在落盘之前）。
//!
//! ## 四类产物（spec.md §4 输出闭环）
//!
//! | 产物 | 路径 | 去向 |
//! |---|---|---|
//! | 结构化受理单 | `out/intake/<request_id>.md` | 侧栏呈现 + 医务科受理台账 |
//! | 缺项清单 | `out/verdicts.csv` | 逐条确认 → 写回 payload 的 `missing_items[]` |
//! | 退回通知 | `out/return_note.md` | **可粘贴进区域平台回执框** |
//! | 受理台账 | `out/ledger.csv` | 医务科周复盘 |
//!
//! ## 归并阶段的接缝（任务 10–33 接入点）
//!
//! 取数层已完成格式侧归一（表头同义词 / 值单位拆分 / 编码探测 / 合并填充）；
//! 语义归并（别名 / 单位换算 / 编码校验 / 病历摘要映射）由任务 10–33 落地后
//! 经 [`run_form_with_merge`] 的归并钩子插入在判定之前——管线接缝在此预留，
//! 后续任务只需在钩子里接归并模块，不改判定与渲染。任务 48（双引擎融合）
//! 沿用同一接缝注入模型归并结果。

use std::path::Path;

use anyhow::Result;

use crate::core::model::IntakeForm;
use crate::core::schema::{self, ValidationIssue};
use crate::ingest::source::IntakeSource;
use crate::ingest::{file_csv, file_xlsx, hl7_oru, IngestError, IngestMeta};
use crate::judge::engine::{self, Verdict};
use crate::out::render::{self, ArtifactPaths};

/// 管线失败分类（机器可判码与取数层一致）。
#[derive(Debug, thiserror::Error)]
pub enum PipelineError {
    /// 取数失败
    #[error("取数失败：{0}")]
    Ingest(#[from] IngestError),
    /// 受理单结构校验不过（不合规只回问题清单，不落地）
    #[error("受理单结构校验未通过：{} 处问题", .0.len())]
    Schema(Vec<ValidationIssue>),
    /// 产物渲染失败
    #[error("产物渲染失败：{0}")]
    Render(#[from] anyhow::Error),
}

impl PipelineError {
    /// CLI 退出码：0 成功 / 2 配置或渲染失败 / 3 取数源不可达 / 4 结构校验不过。
    pub fn exit_code(&self) -> u8 {
        match self {
            PipelineError::Ingest(e) => match e {
                IngestError::Unreachable(_) => 3,
                _ => 2,
            },
            PipelineError::Schema(_) => 4,
            PipelineError::Render(_) => 2,
        }
    }

    /// 问题清单（schema 失败时供 CLI 逐条打印）。
    pub fn schema_issues(&self) -> Option<&[ValidationIssue]> {
        match self {
            PipelineError::Schema(issues) => Some(issues),
            _ => None,
        }
    }
}

/// 管线产物集合。
#[derive(Debug)]
pub struct PipelineResult {
    /// 归并后的受理单
    pub form: IntakeForm,
    /// 取数元信息（来源格式 / 编码 / 跳过行 / 脏行 / 未知列）
    pub meta: IngestMeta,
    /// 缺项判定（**已过滤无依据条目**）
    pub verdicts: Vec<Verdict>,
    /// 被过滤的无依据判定条数（无依据的判定不得进清单，但必须可核对）
    pub filtered_no_basis: usize,
    /// 四类产物路径
    pub paths: ArtifactPaths,
}

/// 归并钩子：`IntakeForm → IntakeForm`（任务 10–33 / 48 在此接入语义归并）。
pub type MergeFn = Box<dyn FnOnce(IntakeForm) -> IntakeForm>;

/// v1 归并 = 恒等（取数层已完成格式侧归一；语义归并随任务 10–33 落地）。
pub fn identity_merge(form: IntakeForm) -> IntakeForm {
    form
}

/// 从输入文件跑完整管线（按扩展名分派取数适配层）。
pub fn run_input(path: &Path, out_dir: &Path) -> Result<PipelineResult, PipelineError> {
    let (form, meta) = ingest_any(path)?;
    run_form_with_merge(form, meta, out_dir, Box::new(identity_merge))
}

/// 从已构造的受理单跑管线（REST / HL7 / SQL 视图适配层与离线重放复用此入口）。
pub fn run_form(
    form: IntakeForm,
    meta: IngestMeta,
    out_dir: &Path,
) -> Result<PipelineResult, PipelineError> {
    run_form_with_merge(form, meta, out_dir, Box::new(identity_merge))
}

/// 带归并钩子的管线入口（接缝见模块注释）。
pub fn run_form_with_merge(
    form: IntakeForm,
    meta: IngestMeta,
    out_dir: &Path,
    merge: MergeFn,
) -> Result<PipelineResult, PipelineError> {
    // 1) 归并（v1 恒等；任务 10–33 接入别名 / 单位 / 编码 / 摘要归并）
    let form = merge(form);

    // 2) 规则判定（registry 驱动，每条带依据条款出处）
    let verdicts_all = engine::judge(&form);

    // 3) 受理单 JSON Schema 强制校验：不过 → 整体失败，**不产出任何产物**
    let issues = schema::validate(&form);
    if !issues.is_empty() {
        return Err(PipelineError::Schema(issues));
    }

    // 4) 过滤：无依据的判定不得进清单（计数上报，不静默丢弃）
    let (verdicts, filtered_no_basis) = split_no_basis(verdicts_all);

    // 5) 四类产物落盘（manual_notices：归并层人工提示——v1 管线归并钩子尚未
    //    接入人工提示通道，任务 48 双引擎融合时传入；R9/R10 待确认口径由渲染层
    //    从 basis::PENDING_BASIS 常列，不依赖本参数）
    let paths = render::write_artifacts(&form, &verdicts, &issues, &[], out_dir)?;

    Ok(PipelineResult {
        form,
        meta,
        verdicts,
        filtered_no_basis,
        paths,
    })
}

/// 无依据判定过滤：basis_doc / basis_clause / basis_quote 任一为空即剔除并计数。
fn split_no_basis(verdicts: Vec<Verdict>) -> (Vec<Verdict>, usize) {
    let mut kept = Vec::new();
    let mut filtered = 0usize;
    for v in verdicts {
        if v.basis_doc.trim().is_empty()
            || v.basis_clause.trim().is_empty()
            || v.basis_quote.trim().is_empty()
        {
            filtered += 1;
            tracing::warn!(
                rule = %v.rule_id,
                field = %v.field_path,
                "无依据判定被过滤（不进缺项清单，计数上报）"
            );
        } else {
            kept.push(v);
        }
    }
    (kept, filtered)
}

// ---------------------------------------------------------------- 双引擎边界（任务 48）

/// 归并字段白名单（模型输出只允许映射到这些字段；越界剔除并计数）。
///
/// 边界写死在编排层：**模型只做归并（映射字段），规则只产缺项**——
/// 模型不产出诊疗意见、不生成签字、不推进状态（这些字段不在白名单内，
/// 越界即被剔除并计数上报）。白名单可配置（CONSULT_MERGE_WHITELIST，
/// 逗号分隔；缺省用本常量）。
pub const MERGE_FIELD_WHITELIST: &[&str] = &[
    "candidates",         // 归并候选（项目键 + 置信 + 依据）
    "alias_resolution",   // 别名归并证据（任务 10）
    "unit_normalization", // 单位归一（任务 25）
    "ref_range",          // 参考区间归一（任务 28）
    "narrative_mapping",  // 病历摘要映射（任务 32）
    "service_match",      // 科室比对（任务 33）
    "coding",             // 编码校验（任务 29/30）
    "triple",             // 三元组抽取（任务 31）
];

/// 白名单环境变量位（可配置；缺省用 [`MERGE_FIELD_WHITELIST`]）。
pub const ENV_MERGE_WHITELIST: &str = "CONSULT_MERGE_WHITELIST";

/// 边界统计（每类越界剔除都有日志计数）。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BoundaryStats {
    /// 越界字段剔除数（不在白名单）
    pub dropped_fields: usize,
    /// 类缺项判定文本丢弃数（模型试图产缺项——不进缺项清单，仅计数观测）
    pub dropped_missing_texts: usize,
    /// 规则产出的缺项条数（缺项只由规则决定）
    pub rule_verdicts: usize,
    /// 被剔除的越界字段名（日志可查）
    pub dropped_names: Vec<String>,
}

/// 取白名单（环境变量可配置；缺省常量）。
fn merge_whitelist() -> Vec<String> {
    std::env::var(ENV_MERGE_WHITELIST)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|s| {
            s.split(',')
                .map(|x| x.trim().to_string())
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_else(|| MERGE_FIELD_WHITELIST.iter().map(|s| s.to_string()).collect())
}

/// 类缺项判定文本模式（规则层判定文案格式「缺「X」」——模型输出出现即越界观测）。
const MISSING_TEXT_PATTERNS: &[&str] = &["缺「", "missing_item", "请补件"];

/// 应用模型归并输出（边界：只进映射字段；越界剔除并计数）。
///
/// 返回白名单内的映射字段子集；越界字段（含 `missing_items` / `verdicts` /
/// `clinical_opinion` / `signature` / `state` 等）剔除并计数上报——**缺项只由
/// 规则产出，模型返回里即便带类似「缺什么」的文本也不进缺项清单**。
pub fn apply_merge_output(data: &serde_json::Value, stats: &mut BoundaryStats) -> serde_json::Value {
    let whitelist = merge_whitelist();
    let mut allowed = serde_json::Map::new();
    if let Some(obj) = data.as_object() {
        for (key, value) in obj {
            if whitelist.iter().any(|w| w == key) {
                allowed.insert(key.clone(), value.clone());
            } else {
                stats.dropped_fields += 1;
                stats.dropped_names.push(key.clone());
                // 类缺项顶层字段额外计数（不进缺项清单）
                if matches!(key.as_str(), "missing_items" | "verdicts" | "missing") {
                    stats.dropped_missing_texts += 1;
                }
                tracing::warn!(
                    field = key.as_str(),
                    "模型输出越界字段被剔除（白名单边界——缺项只由规则产出）"
                );
            }
        }
    }
    // 映射字段内的类缺项判定文本 → 计数观测（越界不静默）
    let allowed_value = serde_json::Value::Object(allowed);
    count_missing_pattern_texts(&allowed_value, &mut stats.dropped_missing_texts);
    allowed_value
}

/// 扫描字符串值中的类缺项判定文本（计数，不改动值——缺项清单只由规则产出）。
fn count_missing_pattern_texts(value: &serde_json::Value, counter: &mut usize) {
    match value {
        serde_json::Value::String(s) => {
            if MISSING_TEXT_PATTERNS.iter().any(|p| s.contains(p)) {
                *counter += 1;
                tracing::warn!("模型输出含类缺项判定文本（已计数观测，不进缺项清单）");
            }
        }
        serde_json::Value::Array(items) => {
            for i in items {
                count_missing_pattern_texts(i, counter);
            }
        }
        serde_json::Value::Object(map) => {
            for v in map.values() {
                count_missing_pattern_texts(v, counter);
            }
        }
        _ => {}
    }
}

/// 双引擎编排结果。
#[derive(Debug)]
pub struct DualEngineResult {
    /// 缺项清单（**只由规则产出**——模型输出不进）
    pub verdicts: Vec<Verdict>,
    /// 模型归并映射字段（白名单内；模型未参与时为 Null——降级态紫标见任务 46）
    pub merge_fields: serde_json::Value,
    /// 边界统计
    pub stats: BoundaryStats,
}

/// 双引擎编排：**引擎 A（模型）只进归并结果（映射字段），引擎 B（规则）只产缺项**。
///
/// - 缺项条数只由规则决定（[`engine::judge`]）；
/// - 模型输出经 [`apply_merge_output`] 白名单过滤（越界剔除并计数）；
/// - 模型未参与（`model_output = None`，降级态）→ merge_fields 为 Null。
pub fn run_dual_engine(
    form: &IntakeForm,
    model_output: Option<&serde_json::Value>,
) -> DualEngineResult {
    // 引擎 B：规则只产缺项
    let verdicts = engine::judge(form);
    let mut stats = BoundaryStats {
        rule_verdicts: verdicts.len(),
        ..Default::default()
    };
    // 引擎 A：模型输出只进映射字段（白名单边界）
    let merge_fields = match model_output {
        Some(data) => apply_merge_output(data, &mut stats),
        None => serde_json::Value::Null,
    };
    DualEngineResult {
        verdicts,
        merge_fields,
        stats,
    }
}

/// 按扩展名分派到对应取数适配层（任务 7 的 IntakeSource trait 落地后改为 trait 分派）。
fn ingest_any(path: &Path) -> Result<(IntakeForm, IngestMeta), PipelineError> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
    {
        Some(ext) if ext == "xlsx" || ext == "xls" => Ok(file_xlsx::read(path)?),
        Some(ext) if ext == "csv" => Ok(file_csv::read(path)?),
        Some(ext) if ext == "hl7" || ext == "orf" => {
            let result = hl7_oru::Hl7Source {
                path: path.to_path_buf(),
            }
            .fetch()?;
            Ok((result.form, result.meta))
        }
        Some(ext) => Err(PipelineError::Ingest(IngestError::Malformed(format!(
            "暂不支持的文件类型 .{ext}（本轮支持 .xlsx / .csv / .hl7）"
        )))),
        None => Err(PipelineError::Ingest(IngestError::Malformed(
            "文件没有扩展名，无法分派取数适配层".to_string(),
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join(name)
    }

    fn temp_out(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("consult-pipeline-test-{tag}"));
        if dir.exists() {
            fs::remove_dir_all(&dir).ok();
        }
        dir
    }

    #[test]
    fn run_input_xlsx_produces_four_artifacts() {
        let out = temp_out("xlsx");
        let result = run_input(&fixture("basic_his_export.xlsx"), &out).expect("管线应成功");
        assert_eq!(result.verdicts.len(), 1, "xlsx 夹具缺项 1 条（R1 任职资格）");
        assert_eq!(result.filtered_no_basis, 0);
        // 四类产物各 ≥1 份
        assert!(result.paths.verdicts_csv.exists());
        assert!(result.paths.intake_md.exists());
        assert!(result.paths.return_note_md.exists());
        assert!(result.paths.ledger_csv.exists());
        // verdicts.csv 行数与缺项判定条数严格相等（表头 + 1 条）
        let csv = fs::read_to_string(&result.paths.verdicts_csv).unwrap();
        let data_rows: Vec<&str> = csv.lines().skip(1).filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(data_rows.len(), result.verdicts.len());
        // 每行 basis_clause 与 basis_quote 非空
        for row in &data_rows {
            let cells = parse_csv_row(row);
            assert_eq!(cells.len(), 7, "verdicts.csv 列数固定 7：{row}");
            assert!(!cells[4].is_empty(), "basis_clause 不得为空：{row}");
            assert!(!cells[5].is_empty(), "basis_quote 不得为空：{row}");
        }
        // 退回通知含待确认标记（v1 无确认态 → 正文为空）
        let note = fs::read_to_string(&result.paths.return_note_md).unwrap();
        assert!(note.contains("待协调员确认"));
        assert!(note.contains("技术职务任职资格"));
        // 台账含请求号与缺项计数
        let ledger = fs::read_to_string(&result.paths.ledger_csv).unwrap();
        assert!(ledger.contains("REQ-SAMPLE-0001"));
        fs::remove_dir_all(&out).ok();
    }

    #[test]
    fn run_input_gb18030_csv_produces_four_artifacts() {
        let out = temp_out("csv");
        let result = run_input(&fixture("basic_his_export_gb18030.csv"), &out).expect("管线应成功");
        assert_eq!(result.verdicts.len(), 0, "GB18030 夹具为完整合格件");
        assert_eq!(result.meta.encoding.as_deref(), Some("GB18030"));
        assert!(result.paths.intake_md.exists());
        assert!(result.paths.ledger_csv.exists());
        fs::remove_dir_all(&out).ok();
    }

    #[test]
    fn schema_failure_produces_no_artifacts() {
        // request_id 为空串 → schema minLength 不过 → 整体失败，产物目录无产物
        let out = temp_out("schema-fail");
        let form = IntakeForm {
            request_id: String::new(),
            source_format: "xlsx".to_string(),
            ..Default::default()
        };
        let err = run_form(form, IngestMeta::default(), &out).unwrap_err();
        assert!(matches!(err, PipelineError::Schema(_)));
        assert_eq!(err.exit_code(), 4);
        assert!(!out.join("verdicts.csv").exists(), "schema 不过不得有缺项清单");
        assert!(!out.join("intake").exists(), "schema 不过不得有受理单");
        assert!(!out.join("return_note.md").exists());
        assert!(!out.join("ledger.csv").exists());
    }

    #[test]
    fn no_basis_verdicts_are_filtered_and_counted() {
        let mut v = engine::Verdict {
            rule_id: "R1".into(),
            field_path: "x".into(),
            severity: engine::Severity::Blocking,
            basis_doc: "某文号".into(),
            basis_clause: String::new(),
            basis_quote: "某原文".into(),
            message: "缺依据条款的判定".into(),
        };
        let (kept, filtered) = split_no_basis(vec![v.clone()]);
        assert!(kept.is_empty());
        assert_eq!(filtered, 1);
        v.basis_clause = "某条款".into();
        let (kept, filtered) = split_no_basis(vec![v]);
        assert_eq!(kept.len(), 1);
        assert_eq!(filtered, 0);
    }

    #[test]
    fn merge_hook_runs_before_judge() {
        // 归并钩子把缺失字段补上 → 判定条数变化（证明钩子确实在判定之前生效）
        let out = temp_out("merge-hook");
        let form = IntakeForm {
            request_id: "REQ-MERGE-0001".to_string(),
            source_format: "xlsx".to_string(),
            ..Default::default()
        };
        let result = run_form_with_merge(
            form,
            IngestMeta::default(),
            &out,
            Box::new(|mut f| {
                f.invitation.invited_physician.name = Some("示例医师甲".into());
                f.invitation.invited_physician.title = Some("副主任医师".into());
                f.invitation.invitation_reason = Some("事由".into());
                f.invitation.purpose = Some("目的".into());
                f.invitation.schedule = Some("时间".into());
                f.invitation.record_summary = Some("摘要".into());
                f.invitation.invited_physician.specialty = Some("肾内科".into());
                f.diagnosis_name = Some("慢性肾脏病".into());
                f.diagnosis_code = Some("N18.9".into());
                f.lab_items.push(crate::core::model::LabItem {
                    item_name: Some("血清肌酐".into()),
                    org: Some("示例镇卫生院".into()),
                    performed_at: Some("2026-03-11".into()),
                    report_no: Some("RPT-1".into()),
                    ..Default::default()
                });
                f
            }),
        )
        .expect("归并后应为完整合格件");
        assert_eq!(result.verdicts.len(), 0, "归并钩子补全后零缺项");
        fs::remove_dir_all(&out).ok();
    }

    #[test]
    fn unsupported_extension_is_malformed() {
        let dir = temp_out("bad-ext");
        fs::create_dir_all(&dir).ok();
        let p = dir.join("x.txt");
        fs::write(&p, b"hello").ok();
        let err = run_input(&p, &dir).unwrap_err();
        assert!(matches!(err, PipelineError::Ingest(IngestError::Malformed(_))));
        assert_eq!(err.exit_code(), 2);
        fs::remove_dir_all(&dir).ok();
    }

    /// 简易 CSV 行解析（测试用：verdicts.csv 的单元格无内嵌换行，引号转义按 RFC4180 还原）。
    fn parse_csv_row(row: &str) -> Vec<String> {
        let mut cells = Vec::new();
        let mut cur = String::new();
        let mut in_quotes = false;
        let mut chars = row.chars().peekable();
        while let Some(c) = chars.next() {
            if in_quotes {
                if c == '"' {
                    if chars.peek() == Some(&'"') {
                        chars.next();
                        cur.push('"');
                    } else {
                        in_quotes = false;
                    }
                } else {
                    cur.push(c);
                }
            } else if c == '"' {
                in_quotes = true;
            } else if c == ',' {
                cells.push(std::mem::take(&mut cur));
            } else {
                cur.push(c);
            }
        }
        cells.push(cur);
        cells
    }

    // ---- 任务 48：双引擎边界 ----

    fn dual_form() -> IntakeForm {
        IntakeForm {
            request_id: "REQ-DUAL-0001".to_string(),
            source_format: "xlsx".to_string(),
            invitation: crate::core::model::Invitation {
                invitation_reason: Some("事由".into()),
                purpose: Some("目的".into()),
                schedule: Some("时间".into()),
                record_summary: Some("摘要".into()),
                invited_physician: crate::core::model::InvitedPhysician {
                    name: Some("甲".into()),
                    specialty: Some("肾内科".into()),
                    title: Some("副主任医师".into()),
                },
            },
            lab_items: vec![crate::core::model::LabItem {
                item_name: Some("血清肌酐".into()),
                org: Some("示例镇卫生院".into()),
                performed_at: Some("2026-03-11".into()),
                report_no: Some("RPT-1".into()),
                ..Default::default()
            }],
            diagnosis_name: Some("慢性肾脏病".into()),
            diagnosis_code: Some("N18.9".into()),
            agreement_present: Some(true),
            realname_verified: Some(true),
            informed_consent: Some(true),
            ..Default::default()
        }
    }

    #[test]
    fn out_of_whitelist_fields_dropped_and_counted() {
        // 越界字段剔除并计数：模型输出带 missing_items / clinical_opinion /
        // signature / state → 只有白名单内 candidates 进映射字段
        use serde_json::json;
        let form = dual_form();
        let model_output = json!({
            "candidates": [{"key": "LAB-CREA-01", "confidence": 0.9, "basis": "别名命中"}],
            "missing_items": ["缺「invitation_reason」"],
            "clinical_opinion": "建议调整用药",
            "signature": "自动签名",
            "state": "accepted"
        });
        let result = run_dual_engine(&form, Some(&model_output));

        // 映射字段只含白名单内 candidates
        assert!(result.merge_fields.get("candidates").is_some());
        assert!(result.merge_fields.get("missing_items").is_none());
        assert!(result.merge_fields.get("clinical_opinion").is_none());
        assert!(result.merge_fields.get("signature").is_none());
        assert!(result.merge_fields.get("state").is_none());

        // 越界剔除计数（4 个越界字段）+ 名单可查
        assert_eq!(result.stats.dropped_fields, 4);
        for name in ["missing_items", "clinical_opinion", "signature", "state"] {
            assert!(
                result.stats.dropped_names.contains(&name.to_string()),
                "越界名单缺 {name}"
            );
        }
        // 类缺项文本计数（missing_items 顶层 + 其值含「缺「」）
        assert!(result.stats.dropped_missing_texts >= 1);
    }

    #[test]
    fn missing_items_come_only_from_rules() {
        // 缺项条数只由规则决定：模型返回带「缺什么」文本也不进缺项清单
        use serde_json::json;
        let form = dual_form();
        // 规则侧：完整合格件 → 0 缺项
        let rule_only = engine::judge(&form);
        assert!(rule_only.is_empty(), "基线应零缺项");

        // 模型侧：即便输出大量类缺项文本
        let model_output = json!({
            "candidates": [],
            "missing_items": ["缺「purpose」", "缺「schedule」", "缺「report_no」"],
            "verdicts": [{"rule": "R1", "field": "x"}]
        });
        let result = run_dual_engine(&form, Some(&model_output));
        // 缺项清单 = 规则跑分（0 条），模型的 3+1 条类缺项全部不进
        assert_eq!(result.verdicts.len(), rule_only.len());
        assert_eq!(result.stats.rule_verdicts, rule_only.len());
        assert!(result.stats.dropped_missing_texts >= 2, "类缺项被丢弃并计数");
        // 越界字段（missing_items / verdicts）剔除
        assert!(result.stats.dropped_names.contains(&"missing_items".to_string()));
        assert!(result.stats.dropped_names.contains(&"verdicts".to_string()));
    }

    #[test]
    fn missing_pattern_text_in_basis_is_counted_not_merged() {
        // 映射字段内的类缺项判定文本（basis 含「缺「X」」）→ 计数观测，
        // 但缺项清单仍只由规则产出
        use serde_json::json;
        let form = dual_form();
        let model_output = json!({
            "candidates": [{"key": "LAB-CREA-01", "confidence": 0.9, "basis": "缺「invitation_reason」，请补件"}]
        });
        let result = run_dual_engine(&form, Some(&model_output));
        // candidates 在白名单内 → 进映射字段（basis 文本不被改动）
        assert!(result.merge_fields.get("candidates").is_some());
        // 类缺项文本计数 ≥1（观测越界，不进缺项清单）
        assert!(result.stats.dropped_missing_texts >= 1);
        // 缺项 = 规则跑分（完整件 0 条）
        assert_eq!(result.verdicts.len(), engine::judge(&form).len());
        assert_eq!(result.stats.dropped_fields, 0, "白名单内字段不剔除");
    }

    #[test]
    fn model_absent_yields_null_merge_fields() {
        // 模型未参与（降级态，任务 46 紫标）→ merge_fields 为 Null，无剔除
        let form = dual_form();
        let result = run_dual_engine(&form, None);
        assert!(result.merge_fields.is_null());
        assert_eq!(result.stats.dropped_fields, 0);
        assert_eq!(result.stats.dropped_missing_texts, 0);
        assert_eq!(result.stats.rule_verdicts, result.verdicts.len());
    }

    #[test]
    fn whitelist_is_configurable() {
        // 白名单可配置（CONSULT_MERGE_WHITELIST 逗号分隔）
        std::env::set_var(ENV_MERGE_WHITELIST, "candidates,custom_field");
        let form = dual_form();
        use serde_json::json;
        let model_output = json!({
            "candidates": [],
            "custom_field": "x",
            "alias_resolution": "y"
        });
        let result = run_dual_engine(&form, Some(&model_output));
        assert!(result.merge_fields.get("custom_field").is_some(), "配置白名单生效");
        assert!(result.merge_fields.get("alias_resolution").is_none(), "非配置白名单剔除");
        assert_eq!(result.stats.dropped_fields, 1);
        std::env::remove_var(ENV_MERGE_WHITELIST);
        // 恢复缺省白名单
        let result2 = run_dual_engine(&form, Some(&model_output));
        assert!(result2.merge_fields.get("alias_resolution").is_some());
        assert!(result2.merge_fields.get("custom_field").is_none());
    }
}
