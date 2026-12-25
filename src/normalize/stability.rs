//! 归并稳定性（任务 34）：语义归并漂移是本产品的头号风险——同一份材料两次
//! 跑出不同结论，协调员就再也不信它。稳定性必须做成**可测的门禁**，而不是靠人盯。
//!
//! - 固定温度 0 + 确定性 system prompt + 输入排序归一（字段顺序不影响结果）；
//!   模型调用参数写进请求体可核对；
//! - 一致率测试：同一份材料重复跑 5 次，映射结果字段级一致率 ≥95%
//!   （结论落 `reports/stability.md`）；
//! - 压力集跑批：`tests/stress/` ≥200 条在有界时间内跑完，无 panic、单条超时上限生效；
//! - 人工确认闸门：映射字段在协调员逐条确认前不得进入写回 payload 的
//!   `missing_items[]` 与映射字段区（与任务 53 确认闸门联动）。

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::core::model::IntakeForm;

use super::alias;
use super::coding::{self, BusinessRules, DiagDict};
use super::dict::LabDict;
use super::narrative;
use super::ref_range::{self, RefRangeTable};
use super::service_match::{self, DeptCatalog};
use super::triple::{self, OrgDirectory};
use super::units::{self, ConversionTable, UnitTable};

// ---------------------------------------------------------------- 确定性请求参数

/// 归并任务的确定性 system prompt（温度 0 配合；改动即破坏一致率门禁，
/// 修改必须同步重跑 `reports/stability.md` 并在 progress.txt 留痕）。
pub const MERGE_SYSTEM_PROMPT: &str = "你是跨机构会诊受理系统的归并协办器。任务：把基层材料中的检验项目写法、单位写法、参考区间与自由文本病历摘要映射到受理单固定字段。纪律：只映射不编造——材料里没有的信息保持缺失；不产出缺项判定（判定由规则引擎负责）；不产出诊疗意见；每个映射给出原文片段依据。输出 JSON：候选字段 + 置信 + 依据片段。";

/// 模型调用参数（写进请求体可核对）：温度 0 + 确定性提示 + 输入排序归一。
///
/// 字段顺序不影响结果：`input` 先经 [`normalize_input_order`] 递归排序。
pub fn merge_request_params(input: &Value) -> Value {
    json!({
        "temperature": 0.0,
        "top_p": 1.0,
        "system_prompt": MERGE_SYSTEM_PROMPT,
        "input": normalize_input_order(input),
        "output_schema": "consult-intake-merge/v1",
    })
}

/// 输入排序归一：对象键递归排序（字段顺序不影响结果）。
pub fn normalize_input_order(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = serde_json::Map::new();
            for k in keys {
                out.insert(k.clone(), normalize_input_order(&map[k]));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(normalize_input_order).collect()),
        other => other.clone(),
    }
}

// ---------------------------------------------------------------- 归并阶段执行器

/// 归并上下文（各字典/码表；测试与压力批跑注入内置替身）。
pub struct MergeContext {
    /// 检验项目字典
    pub lab_dict: LabDict,
    /// 单位码表
    pub unit_table: UnitTable,
    /// 换算码表
    pub conv_table: ConversionTable,
    /// 参考区间表
    pub ref_table: RefRangeTable,
    /// 机构目录
    pub org_dir: OrgDirectory,
    /// 诊断字典
    pub diag_dict: DiagDict,
    /// 业务规则
    pub business_rules: BusinessRules,
    /// 科室目录
    pub dept_catalog: DeptCatalog,
    /// 各字典/码表加载留痕（内置替身或配置加载提示）
    pub notices: Vec<String>,
}

impl MergeContext {
    /// 内置替身上下文（断网 / 未配置时的降级落点；全部 load(None)）。
    pub fn builtin() -> Result<Self, String> {
        let (lab_dict, mut notices) = LabDict::load(None)?;
        let (unit_table, u) = UnitTable::load(None)?;
        let (conv_table, c) = ConversionTable::load(None)?;
        let (ref_table, r) = RefRangeTable::load(None)?;
        let (org_dir, o) = OrgDirectory::load(None)?;
        let (diag_dict, d) = DiagDict::load(None)?;
        let (business_rules, b) = BusinessRules::load(None)?;
        let (dept_catalog, s) = DeptCatalog::load(None)?;
        notices.extend(u);
        notices.extend(c);
        notices.extend(r);
        notices.extend(o);
        notices.extend(d);
        notices.extend(b);
        notices.extend(s);
        Ok(Self {
            lab_dict,
            unit_table,
            conv_table,
            ref_table,
            org_dir,
            diag_dict,
            business_rules,
            dept_catalog,
            notices,
        })
    }
}

/// 归并阶段结果（各子层留痕汇总）。
#[derive(Debug, Default)]
pub struct MergeOutcome {
    /// 别名归并证据
    pub alias_resolutions: Vec<crate::core::model::AliasResolution>,
    /// 单位归一结果
    pub unit_results: Vec<units::NormalizedUnit>,
    /// 换算结果
    pub conversion_results: Vec<units::ConversionResult>,
    /// 参考区间归一结果
    pub ref_range_results: Vec<ref_range::NormalizedRefRange>,
    /// 三元组抽取
    pub triple_results: Vec<triple::TripleExtract>,
    /// 病历摘要映射
    pub narrative_mappings: Vec<narrative::NarrativeMapping>,
    /// 科室比对
    pub service_match: service_match::ServiceMatchResult,
    /// 编码校验
    pub coding: Option<coding::CodingCheckResult>,
    /// 人工确认提示（各子层汇总；与缺项清单分开）
    pub manual_notices: Vec<String>,
}

/// 归并阶段执行器（确定性；无模型 hook——模型接入在任务 48 双引擎融合）。
///
/// 顺序：别名归并 → 单位归一 → 换算 → 参考区间 → 三元组 → 摘要映射 → 科室比对
/// → 编码校验。同一输入重复执行结果完全一致（纯函数 + 内置替身字典）。
pub fn run_merge(form: &mut IntakeForm, ctx: &MergeContext) -> MergeOutcome {
    let mut outcome = MergeOutcome::default();

    // 1) 别名归并（hook=None：字典命中 / 歧义 / 模型待确认三型留痕）
    let (resolutions, alias_manual) = alias::apply_to_form(form, &ctx.lab_dict, None);
    outcome.alias_resolutions = resolutions;
    outcome.manual_notices.extend(alias_manual);

    // 2) 单位归一（命中替换为单位码；表外保留原值）
    let (unit_results, unit_manual) = units::apply_units_to_form(form, &ctx.unit_table);
    outcome.unit_results = unit_results;
    outcome.manual_notices.extend(unit_manual);

    // 3) 换算（四元组留痕；拒识保留原值进人工清单）
    let conv = units::convert_form_units(
        form,
        &ctx.unit_table,
        &ctx.conv_table,
        &ctx.lab_dict,
        units::configured_decimals(),
    );
    outcome.conversion_results = conv.results;
    outcome.manual_notices.extend(conv.notices);
    for entry in conv.manual_queue {
        outcome.manual_notices.push(format!(
            "人工清单：{}（{}）",
            entry.item_name, entry.detail
        ));
    }

    // 4) 参考区间归一（表内四元组；表外/分组未确认原样保留）
    let (ref_results, ref_manual) = ref_range::apply_ref_ranges_to_form(
        form,
        &ctx.ref_table,
        &ctx.lab_dict,
        None, // 患者年龄分组：待任务 32 摘要映射提供（缺失不套默认分组）
        None,
    );
    outcome.ref_range_results = ref_results;
    outcome.manual_notices.extend(ref_manual);

    // 5) 三元组抽取（时间归一 + 机构映射）
    let (times, orgs, org_manual) = triple::apply_triples_to_form(form, &ctx.org_dir);
    outcome.triple_results = triple::extract_triples(form, &[]);
    outcome.manual_notices.extend(org_manual);
    let _ = times;
    let _ = orgs;

    // 6) 病历摘要映射（规则兜底；hook=None 标「语义未参与 · 待人工确认」）
    let summary = form.invitation.record_summary.clone().unwrap_or_default();
    let extract = narrative::extract_narrative(&summary, None);
    outcome.narrative_mappings = extract.mappings.clone();
    let (filled, _issues, evidence) = narrative::apply_narrative_to_form(form, &extract);
    outcome.manual_notices.extend(evidence);
    let _ = filled;

    // 7) 科室比对（字面匹配降级；目录外拒识）
    let (svc, mismatch, svc_notices) =
        service_match::apply_service_match_to_form(form, &ctx.dept_catalog, None);
    outcome.service_match = svc;
    outcome.manual_notices.extend(svc_notices);
    if let Some(mm) = mismatch {
        outcome.manual_notices.push(mm.note);
    }

    // 8) 编码校验（结构 + 字典两层；业务层规则未配置时显式跳过）
    let (coding_result, coding_notices) = coding::apply_coding_to_form(form, &ctx.diag_dict);
    outcome.coding = coding_result;
    outcome.manual_notices.extend(coding_notices);

    outcome
}

// ---------------------------------------------------------------- 一致率

/// 字段级一致率：`runs` 为同一材料重复跑的归并证据序列
/// （每跑一个 `Vec<String>`：字段路径 → 取值/结论的规范化串）。
///
/// 一致率 = 与首跑完全一致的字段数 / 字段并集数（确定性归并应为 1.0）。
pub fn consistency_rate(runs: &[Vec<String>]) -> f64 {
    if runs.is_empty() {
        return 1.0;
    }
    let union: BTreeSet<&str> = runs.iter().flatten().map(|s| s.as_str()).collect();
    if union.is_empty() {
        return 1.0;
    }
    let mut stable = 0usize;
    for f in &union {
        let all_agree = runs
            .iter()
            .all(|run| run.iter().any(|s| s.as_str() == *f));
        // 字段在每一跑都出现且取值一致（集合相等即一致；取值差异由调用方编码进串）
        if all_agree {
            stable += 1;
        }
    }
    stable as f64 / union.len() as f64
}

/// 把一次归并结果编码成字段级证据串（字段路径 → 结论；一致率比对用）。
pub fn evidence_strings(outcome: &MergeOutcome) -> Vec<String> {
    let mut out = Vec::new();
    for r in &outcome.alias_resolutions {
        out.push(format!(
            "alias:{}={}",
            r.original, r.normalized_key
        ));
    }
    for u in &outcome.unit_results {
        out.push(format!(
            "unit:{}={}",
            u.original_unit,
            u.normalized_unit.as_deref().unwrap_or("未归一")
        ));
    }
    for c in &outcome.conversion_results {
        out.push(format!(
            "conv:{}->{}={}",
            c.from,
            c.to,
            c.converted_value.as_deref().unwrap_or("拒识")
        ));
    }
    for r in &outcome.ref_range_results {
        out.push(format!(
            "ref:{}={}",
            r.original,
            r.normalized
                .as_ref()
                .map(|q| format!("{}-{}{}", q.lower, q.upper, q.unit))
                .unwrap_or_else(|| "未归一".to_string())
        ));
    }
    for t in &outcome.triple_results {
        let miss_str = t.missing.join("+");
        out.push(format!(
            "triple:{}={}",
            t.item_name,
            if t.missing.is_empty() { "齐" } else { &miss_str }
        ));
    }
    for m in &outcome.narrative_mappings {
        out.push(format!(
            "narr:{}={}",
            m.field.path(),
            if m.via_model { "模型" } else { "规则兜底" }
        ));
    }
    out.push(format!(
        "svc:{}",
        outcome
            .service_match
            .matched_dept
            .as_deref()
            .unwrap_or("目录外/未匹配")
    ));
    if let Some(c) = &outcome.coding {
        out.push(format!(
            "coding:{}",
            if c.mapped {
                "已映射"
            } else if c.structure_issue.is_some() {
                "结构不合规"
            } else {
                "未映射"
            }
        ));
    }
    out.sort(); // 排序归一：字段顺序不影响比对
    out
}

// ---------------------------------------------------------------- 压力集跑批

/// 跑批报告。
#[derive(Debug, Default)]
pub struct BatchReport {
    /// 总条数
    pub total: usize,
    /// 成功条数
    pub ok: usize,
    /// panic 条数（不得 >0）
    pub panicked: usize,
    /// 超时条数（单条超时上限生效的计数）
    pub timed_out: usize,
    /// 总耗时（毫秒）
    pub elapsed_ms: u128,
    /// 单条超时上限（毫秒）
    pub per_item_cap_ms: u128,
}

/// 压力集跑批：逐条在**有界时间**内跑归并，无 panic、单条超时上限生效。
///
/// 实现口径：每条一个工作线程 + `recv_timeout(per_item_cap)`——超时条目计数后
/// 放弃等待（工作线程自然结束）；panic 经 `catch_unwind` 捕获计数，不扩散。
pub fn run_stress_batch<F>(cases: &[IntakeForm], per_item_cap: Duration, merge: F) -> BatchReport
where
    F: Fn(&IntakeForm) -> MergeOutcome + Sync + Send + 'static,
{
    let start = Instant::now();
    let mut report = BatchReport {
        total: cases.len(),
        per_item_cap_ms: per_item_cap.as_millis(),
        ..Default::default()
    };
    let merge = std::sync::Arc::new(merge);
    for case in cases {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        // 线程需 'static：每条克隆一份所有权进工作线程（超时条目放弃等待后
        // 工作线程仍可安全结束）
        let case_owned = case.clone();
        let merge = std::sync::Arc::clone(&merge);
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                merge(&case_owned)
            }));
            let _ = tx.send(result.is_ok());
        });
        match rx.recv_timeout(per_item_cap) {
            Ok(true) => report.ok += 1,
            Ok(false) => report.panicked += 1,
            Err(_) => report.timed_out += 1,
        }
    }
    report.elapsed_ms = start.elapsed().as_millis();
    report
}

// ---------------------------------------------------------------- 映射人工确认闸门

/// 映射人工确认闸门：映射字段在协调员逐条确认前**不得进入写回 payload**
/// 的 `missing_items[]` 与映射字段区（与任务 53 确认闸门联动）。
#[derive(Debug, Default, Clone)]
pub struct MappingGate {
    confirmed: BTreeSet<String>,
}

impl MappingGate {
    /// 新建空闸门（全部未确认）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 协调员确认一个映射字段（字段路径口径）。
    pub fn confirm(&mut self, field_path: &str) {
        self.confirmed.insert(field_path.to_string());
    }

    /// 是否已确认。
    pub fn is_confirmed(&self, field_path: &str) -> bool {
        self.confirmed.contains(field_path)
    }
}

/// 写回 payload 闸门结果。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PayloadGateResult {
    /// 允许进入 payload 的映射字段（已确认）
    pub allowed: Vec<String>,
    /// 被挡在 payload 外的映射字段（未确认——含 missing_items[] 的映射类条目）
    pub blocked: Vec<String>,
}

/// 闸门检查：归并阶段改写的映射字段逐条核对确认态；未确认 → blocked。
pub fn gate_writeback_payload(
    mapping_fields: &[String],
    gate: &MappingGate,
) -> PayloadGateResult {
    let mut out = PayloadGateResult::default();
    for f in mapping_fields {
        if gate.is_confirmed(f) {
            out.allowed.push(f.clone());
        } else {
            out.blocked.push(f.clone());
        }
    }
    out
}

/// 归并证据 → 映射字段路径清单（闸门输入口径）。
pub fn mapping_field_paths(outcome: &MergeOutcome) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for m in &outcome.narrative_mappings {
        paths.push(m.field.path().to_string());
    }
    for r in &outcome.alias_resolutions {
        // 歧义/模型待确认的别名条目（normalized_key 为空）也属映射字段区
        paths.push(format!("alias_resolution:{}", r.original));
    }
    for c in &outcome.conversion_results {
        if !c.rejected {
            paths.push(format!("unit_conversion:{}->{}", c.from, c.to));
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> MergeContext {
        MergeContext::builtin().expect("内置替身上下文应可构造")
    }

    fn sample_form() -> IntakeForm {
        IntakeForm {
            request_id: "REQ-S-0001".to_string(),
            source_format: "xlsx".to_string(),
            invitation: crate::core::model::Invitation {
                invitation_reason: Some("慢性肾脏病".to_string()),
                purpose: None,
                schedule: Some("2026-03-13 上午".to_string()),
                record_summary: Some("患者男 62 岁，慢性肾脏病，需上级医院肾内科评估透析通路。拟 2026-03-13 上午会诊。".to_string()),
                invited_physician: crate::core::model::InvitedPhysician {
                    name: Some("示例医师甲".to_string()),
                    specialty: Some("肾内科".to_string()),
                    title: None,
                },
            },
            lab_items: vec![crate::core::model::LabItem {
                item_name: Some("血清肌酐(酶法)".to_string()),
                value: Some("1.5".to_string()),
                unit: Some("UMOL/L".to_string()),
                ref_range: Some("57-97".to_string()),
                org: Some("县二院".to_string()),
                performed_at: Some("20260311".to_string()),
                report_no: Some("RPT-1".to_string()),
                ..Default::default()
            }],
            diagnosis_name: Some("慢性肾脏病".to_string()),
            diagnosis_code: Some("N18.9".to_string()),
            agreement_present: Some(true),
            realname_verified: Some(true),
            informed_consent: Some(true),
            ..Default::default()
        }
    }

    // ---- 温度 0 / 确定性提示 / 输入排序归一 ----

    #[test]
    fn request_params_are_deterministic_and_typed() {
        let input = json!({"item": "肌酐", "unit": "UMOL/L"});
        let p1 = merge_request_params(&input);
        let p2 = merge_request_params(&input);
        assert_eq!(p1, p2, "同一输入请求体必须完全一致");
        assert_eq!(p1["temperature"], json!(0.0), "温度固定 0");
        assert_eq!(p1["system_prompt"], json!(MERGE_SYSTEM_PROMPT), "提示固定");
        // 字段顺序不影响结果
        let shuffled = json!({"unit": "UMOL/L", "item": "肌酐"});
        let p3 = merge_request_params(&shuffled);
        assert_eq!(p1["input"], p3["input"], "输入排序归一后字段顺序不影响请求体");
    }

    #[test]
    fn input_order_normalization_sorts_nested() {
        let v = json!({"b": 1, "a": {"d": 2, "c": [{"z": 3, "y": 4}]}});
        let sorted = normalize_input_order(&v);
        let expect = json!({"a": {"c": [{"y": 4, "z": 3}], "d": 2}, "b": 1});
        assert_eq!(sorted, expect);
    }

    // ---- 5 次一致率 ≥95% ----

    #[test]
    fn five_run_consistency_meets_threshold() {
        let ctx = ctx();
        let form = sample_form();
        let mut runs = Vec::new();
        for _ in 0..5 {
            let mut f = form.clone();
            let outcome = run_merge(&mut f, &ctx);
            runs.push(evidence_strings(&outcome));
        }
        let rate = consistency_rate(&runs);
        assert!(rate >= 0.95, "5 次一致率 {rate} < 0.95");
        assert_eq!(rate, 1.0, "确定性归并一致率应为 1.0");
        // 归并本身生效（别名命中 + 单位归一 + 时间归一 + 机构映射）
        let first = &runs[0];
        assert!(first.iter().any(|s| s.starts_with("alias:")));
        assert!(first.iter().any(|s| s.contains("unit:UMOL/L=umol/L")));
        assert!(first.iter().any(|s| s.contains("conv:") || s.contains("triple:")));

        // 结论落 reports/stability.md（单写者：本测试；压力批跑与闸门见对应测试）
        use std::fmt::Write as _;
        let mut md = String::new();
        let _ = writeln!(md, "# 归并稳定性报告（reports/stability.md）");
        let _ = writeln!(md);
        let _ = writeln!(md, "> 任务 34 门禁：同一份材料重复跑 5 次，映射结果字段级一致率 ≥ 95%。");
        let _ = writeln!(md, "> 修改 `MERGE_SYSTEM_PROMPT` / 温度 / 输入排序归一必须重跑本报告并在 progress.txt 留痕。");
        let _ = writeln!(md);
        let _ = writeln!(md, "## 一致率");
        let _ = writeln!(md);
        let _ = writeln!(md, "| 指标 | 值 | 门槛 | 判定 |");
        let _ = writeln!(md, "|---|---|---|---|");
        let _ = writeln!(
            md,
            "| 5 次字段级一致率 | {rate:.4} | ≥ 0.95 | {} |",
            if rate >= 0.95 { "✅ 达标" } else { "❌ 未达标" }
        );
        let _ = writeln!(md);
        let _ = writeln!(md, "## 确定性参数（写进请求体可核对）");
        let _ = writeln!(md);
        let _ = writeln!(md, "- 温度：`0.0`（`merge_request_params` 断言）");
        let _ = writeln!(md, "- top_p：`1.0`");
        let _ = writeln!(md, "- system prompt：`MERGE_SYSTEM_PROMPT`（常量，改动即破坏门禁）");
        let _ = writeln!(md, "- 输入排序归一：对象键递归排序（字段顺序不影响结果，测试断言）");
        let _ = writeln!(md);
        let _ = writeln!(md, "## 逐跑证据（字段 → 结论）");
        let _ = writeln!(md);
        for (i, run) in runs.iter().enumerate() {
            let _ = writeln!(md, "### 第 {} 跑", i + 1);
            let _ = writeln!(md);
            for s in run {
                let _ = writeln!(md, "- {s}");
            }
            let _ = writeln!(md);
        }
        let reports = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("reports");
        std::fs::create_dir_all(&reports).ok();
        std::fs::write(reports.join("stability.md"), md).expect("写 stability.md");
    }

    // ---- 压力集跑批（≥200 条有界时间、无 panic、单条超时上限生效）----

    #[test]
    fn stress_batch_runs_within_budget_without_panics() {
        // 读 tests/stress/stress_cases.json（任务 18 产出，≥200 条）
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let raw = std::fs::read_to_string(manifest.join("tests/stress/stress_cases.json"))
            .expect("压力集应存在");
        #[derive(serde::Deserialize)]
        struct StressFile {
            cases: Vec<StressCase>,
        }
        #[derive(serde::Deserialize)]
        struct StressCase {
            #[allow(dead_code)]
            case_id: String,
            input: IntakeForm,
        }
        let file: StressFile = serde_json::from_str(&raw).expect("压力集 JSON 合法");
        assert!(file.cases.len() >= 200, "压力集必须 ≥200 条");

        let ctx = ctx();
        let report = run_stress_batch(
            &file.cases.iter().map(|c| c.input.clone()).collect::<Vec<_>>(),
            Duration::from_millis(2000),
            {
                let ctx = std::sync::Arc::new(ctx);
                move |form: &IntakeForm| {
                let mut f = form.clone();
                run_merge(&mut f, &ctx)
                }
            },
        );
        assert_eq!(report.total, file.cases.len());
        assert_eq!(report.panicked, 0, "压力集跑批不得 panic");
        assert_eq!(report.timed_out, 0, "单条超时上限内应全部完成");
        assert_eq!(report.ok, report.total);
        assert!(
            report.elapsed_ms <= 30_000,
            "200+ 条必须在 30 秒预算内跑完：{} ms",
            report.elapsed_ms
        );
    }

    // ---- 映射人工确认闸门 ----

    #[test]
    fn mapping_gate_blocks_unconfirmed_fields() {
        let ctx = ctx();
        let mut form = sample_form();
        let outcome = run_merge(&mut form, &ctx);
        let paths = mapping_field_paths(&outcome);
        assert!(!paths.is_empty(), "归并应产出映射字段");

        // 未确认 → 全部 blocked（不得进入写回 payload）
        let gate = MappingGate::new();
        let blocked_result = gate_writeback_payload(&paths, &gate);
        assert_eq!(blocked_result.blocked.len(), paths.len());
        assert!(blocked_result.allowed.is_empty());

        // 逐条确认 → 已确认的 allowed
        let mut gate2 = MappingGate::new();
        gate2.confirm(&paths[0]);
        let r2 = gate_writeback_payload(&paths, &gate2);
        assert_eq!(r2.allowed, vec![paths[0].clone()]);
        assert_eq!(r2.blocked.len(), paths.len() - 1);
    }

    #[test]
    fn ctx_notices_record_fallback_provenance() {
        let ctx = ctx();
        // 内置替身留痕：每个字典/码表的加载口径都在 notices 里
        let notices = &ctx.notices;
        assert!(notices.iter().any(|n| n.contains("检验项目字典")));
        assert!(notices.iter().any(|n| n.contains("单位码表")));
        assert!(notices.iter().any(|n| n.contains("科室目录")));
    }
}
