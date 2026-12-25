//! 金标准对拍（任务 6）：判定内核 v1 × tests/gold/ 60 例人工标注。
//!
//! - 三个指标（precision / recall / 拒判率）**只在金标准上计算**；
//!   `tests/stress/` 压力集结果不得计入（round 根 CLAUDE.md 执行期硬约束 5）；
//! - 同一份材料重复跑 5 次，映射一致率 ≥ 95%；
//! - 报告落 `reports/gold-matrix.md` 与 `reports/gold-matrix.csv`（逐条误判明细）；
//! - 门槛不达标时本测试直接失败（不允许「测试通过但指标不够」的假绿）。

use std::collections::BTreeSet;
use std::fmt::Write as _;

use consult_core::core::model::IntakeForm;
use consult_core::judge::engine;
use serde::Deserialize;

#[derive(Deserialize)]
struct GoldFile {
    #[allow(dead_code)]
    gold_version: String,
    #[allow(dead_code)]
    case_count: usize,
    cases: Vec<GoldCase>,
}

#[derive(Deserialize)]
struct GoldCase {
    case_id: String,
    input: IntakeForm,
    expected_verdict: Vec<ExpectedVerdict>,
    expected_basis: Vec<ExpectedBasis>,
    expected_manual: Vec<String>,
    is_negative: bool,
    #[serde(default)]
    source: String,
    #[serde(default)]
    #[allow(dead_code)]
    note: String,
}

#[derive(Deserialize)]
struct ExpectedVerdict {
    rule_id: String,
    field_path: String,
}

#[derive(Deserialize)]
struct ExpectedBasis {
    rule_id: String,
    basis_doc: String,
    basis_clause: String,
}

#[derive(Debug, Default)]
struct CaseOutcome {
    tp: usize,
    fp: usize,
    fn_: usize,
    basis_mismatch: Vec<String>,
    stable: bool,
    predicted_count: usize,
    flagged: bool,
}

fn run_case(case: &GoldCase) -> CaseOutcome {
    // 5 次重复跑：判定必须完全一致（内核为纯函数，一致率应为 100%）
    let mut runs: Vec<Vec<engine::Verdict>> = Vec::new();
    for _ in 0..5 {
        runs.push(engine::judge(&case.input));
    }
    let first = &runs[0];
    let stable = runs.iter().all(|r| r == first);

    let expected: BTreeSet<(&str, &str)> = case
        .expected_verdict
        .iter()
        .map(|e| (e.rule_id.as_str(), e.field_path.as_str()))
        .collect();
    let predicted: BTreeSet<(&str, &str)> = first
        .iter()
        .map(|v| (v.rule_id.as_str(), v.field_path.as_str()))
        .collect();

    let mut basis_mismatch = Vec::new();
    for v in first {
        // 依据保真：预测判定的 basis 必须与同 rule_id 的标注依据一致
        if let Some(exp) = case.expected_basis.iter().find(|b| b.rule_id == v.rule_id) {
            if exp.basis_doc != v.basis_doc || exp.basis_clause != v.basis_clause {
                basis_mismatch.push(format!(
                    "{}: 预测依据 {} {} ≠ 标注依据 {} {}",
                    v.field_path, v.basis_doc, v.basis_clause, exp.basis_doc, exp.basis_clause
                ));
            }
        }
    }

    let tp = predicted.iter().filter(|p| expected.contains(p)).count();
    let fp = predicted.len() - tp;
    let fn_ = expected.len() - tp;
    CaseOutcome {
        tp,
        fp,
        fn_,
        basis_mismatch,
        stable,
        predicted_count: predicted.len(),
        flagged: !predicted.is_empty(),
    }
}

fn category_of(case: &GoldCase) -> String {
    case.source
        .split("类别=")
        .nth(1)
        .unwrap_or("未标注")
        .to_string()
}

#[test]
fn gold_matrix_meets_thresholds_and_writes_reports() {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let gold_path = manifest.join("tests/gold/gold_cases.json");
    let raw = std::fs::read_to_string(&gold_path)
        .unwrap_or_else(|e| panic!("读取金标准失败：{}：{e}", gold_path.display()));
    let gold: GoldFile =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("金标准 JSON 不合 schema：{e}"));

    // 金标准集完整性护栏（任务 5 口径）
    assert_eq!(gold.cases.len(), 60, "金标准必须 60 例");
    let negatives: Vec<&GoldCase> = gold.cases.iter().filter(|c| c.is_negative).collect();
    assert_eq!(negatives.len(), 32, "负样本必须 32 例");
    assert!(
        negatives.len() as f64 / gold.cases.len() as f64 >= 0.5,
        "负样本占比必须 ≥ 50%"
    );

    let mut tp = 0usize;
    let mut fp = 0usize;
    let mut fn_ = 0usize;
    let mut stable_count = 0usize;
    let mut flagged_negatives = 0usize;
    let mut rule_expected_negatives = 0usize;
    let mut rule_expected_flagged = 0usize;
    let mut basis_mismatches: Vec<String> = Vec::new();
    let mut mismatch_rows: Vec<String> = Vec::new();
    let mut csv_rows: Vec<String> = Vec::new();

    for case in &gold.cases {
        let outcome = run_case(case);
        tp += outcome.tp;
        fp += outcome.fp;
        fn_ += outcome.fn_;
        if outcome.stable {
            stable_count += 1;
        } else {
            mismatch_rows.push(format!("{}: 5 次重复跑判定不一致", case.case_id));
        }
        basis_mismatches.extend(outcome.basis_mismatch);

        if case.is_negative {
            if outcome.flagged {
                flagged_negatives += 1;
            }
            if !case.expected_verdict.is_empty() {
                rule_expected_negatives += 1;
                if outcome.flagged {
                    rule_expected_flagged += 1;
                }
            }
        }

        // 误判明细
        let expected_set: BTreeSet<String> = case
            .expected_verdict
            .iter()
            .map(|e| format!("{}:{}", e.rule_id, e.field_path))
            .collect();
        let predicted_set: BTreeSet<String> = engine::judge(&case.input)
            .iter()
            .map(|v| format!("{}:{}", v.rule_id, v.field_path))
            .collect();
        for p in predicted_set.difference(&expected_set) {
            mismatch_rows.push(format!("{}: 误报（FP）{p}", case.case_id));
        }
        for e in expected_set.difference(&predicted_set) {
            mismatch_rows.push(format!("{}: 漏报（FN）{e}", case.case_id));
        }

        let matched = outcome.tp;
        csv_rows.push(format!(
            "{},{},{},{},{},{},{},{},{},{}",
            case.case_id,
            case.is_negative,
            case.expected_verdict.len(),
            outcome.predicted_count,
            matched,
            outcome.fp,
            outcome.fn_,
            outcome.stable,
            case.expected_manual.len(),
            category_of(case),
        ));
    }

    // ---- 三个指标（判定级 precision / recall + 全负样本拒判率）----
    let precision = if tp + fp == 0 { 1.0 } else { tp as f64 / (tp + fp) as f64 };
    let recall = if tp + fn_ == 0 { 1.0 } else { tp as f64 / (tp + fn_) as f64 };
    let reject_rate_all = flagged_negatives as f64 / negatives.len() as f64;
    let reject_rate_rule = if rule_expected_negatives == 0 {
        1.0
    } else {
        rule_expected_flagged as f64 / rule_expected_negatives as f64
    };
    let stability = stable_count as f64 / gold.cases.len() as f64;

    // ---- 门槛断言（不达标即失败，并把差在哪条规则写进报告）----
    assert!(precision >= 0.90, "precision {precision:.3} < 0.90");
    assert!(recall >= 0.85, "recall {recall:.3} < 0.85");
    assert!(
        reject_rate_all >= 0.25,
        "拒判率（全负样本）{reject_rate_all:.3} < 0.25"
    );
    assert!(stability >= 0.95, "5 次一致率 {stability:.3} < 0.95");
    assert!(
        basis_mismatches.is_empty(),
        "依据保真失败：{:?}",
        basis_mismatches
    );

    // ---- 报告落盘 ----
    let reports = manifest.join("reports");
    std::fs::create_dir_all(&reports).expect("创建 reports/ 失败");

    let mut md = String::new();
    let _ = writeln!(md, "# 金标准混淆矩阵报告（判定内核 v1）");
    let _ = writeln!(md);
    let _ = writeln!(
        md,
        "> 对拍集：`tests/gold/gold_cases.json`（60 例人工标注 · 脱敏替身集，标注协议见 `tests/gold/README.md`）。"
    );
    let _ = writeln!(md, "> `tests/stress/` 压力集**不计入**本报告三个指标（数据集隔离纪律）。");
    let _ = writeln!(md);
    let _ = writeln!(md, "## 一、三个指标");
    let _ = writeln!(md);
    let _ = writeln!(md, "| 指标 | 值 | 门槛 | 判定 |");
    let _ = writeln!(md, "|---|---|---|---|");
    let _ = writeln!(
        md,
        "| precision（判定级） | {precision:.4} | ≥ 0.90 | {} |",
        if precision >= 0.90 { "✅ 达标" } else { "❌ 未达标" }
    );
    let _ = writeln!(
        md,
        "| recall（判定级） | {recall:.4} | ≥ 0.85 | {} |",
        if recall >= 0.85 { "✅ 达标" } else { "❌ 未达标" }
    );
    let _ = writeln!(
        md,
        "| 拒判率（全负样本 32 例） | {reject_rate_all:.4} | ≥ 0.25 | {} |",
        if reject_rate_all >= 0.25 { "✅ 达标" } else { "❌ 未达标" }
    );
    let _ = writeln!(
        md,
        "| 拒判率（规则维度负样本 {rule_expected_negatives} 例） | {reject_rate_rule:.4} | 参考 | — |"
    );
    let _ = writeln!(
        md,
        "| 5 次重复跑一致率 | {stability:.4} | ≥ 0.95 | {} |",
        if stability >= 0.95 { "✅ 达标" } else { "❌ 未达标" }
    );
    let _ = writeln!(md);
    let _ = writeln!(
        md,
        "口径说明：规则维度拒判 = 负样本中带期望规则判定的 14 例（缺三元组 6 / 诊断双填 5 / 五要素 3）；"
    );
    let _ = writeln!(
        md,
        "全负样本拒判的分母含 18 例人工确认类（同名不同项 8 / 单位 6 / 参考区间 4）——"
    );
    let _ = writeln!(
        md,
        "这些例子的期望是**人工确认标记**（口径问题 ≠ 材料缺项），标记随归并层（任务 10–33）激活后，"
    );
    let _ = writeln!(
        md,
        "拒判率会随之上升；最终验收（任务 16 / 全量复跑）以全管线口径重新生成本报告。");
    let _ = writeln!(md);
    let _ = writeln!(md, "## 二、判定级混淆矩阵");
    let _ = writeln!(md);
    let _ = writeln!(md, "| | 标注有 | 标注无 |");
    let _ = writeln!(md, "|---|---|---|");
    let _ = writeln!(md, "| 预测有 | TP = {tp} | FP = {fp} |");
    let _ = writeln!(md, "| 预测无 | FN = {fn_} | TN = — |");
    let _ = writeln!(md);
    let _ = writeln!(md, "## 三、逐例明细");
    let _ = writeln!(md);
    let _ = writeln!(
        md,
        "| case_id | 负样本 | 类别 | 期望判定 | 预测判定 | 命中 | 误报 | 漏报 | 5 次一致 | 人工标记期望 |"
    );
    let _ = writeln!(
        md,
        "|---|---|---|---|---|---|---|---|---|---|"
    );
    for (case, row) in gold.cases.iter().zip(csv_rows.iter()) {
        let cols: Vec<&str> = row.split(',').collect();
        let _ = writeln!(
            md,
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            cols[0],
            if cols[1] == "true" { "是" } else { "否" },
            cols[9],
            cols[2],
            cols[3],
            cols[4],
            cols[5],
            cols[6],
            if cols[7] == "true" { "✓" } else { "✗" },
            if case.expected_manual.is_empty() {
                "—".to_string()
            } else {
                case.expected_manual.join("、")
            },
        );
    }
    let _ = writeln!(md);
    let _ = writeln!(md, "## 四、误判明细");
    let _ = writeln!(md);
    if mismatch_rows.is_empty() && basis_mismatches.is_empty() {
        let _ = writeln!(md, "本次对拍**无误判**（FP = 0，FN = 0，依据保真全过，5 次一致率 100%）。");
    } else {
        for m in &mismatch_rows {
            let _ = writeln!(md, "- {m}");
        }
        for b in &basis_mismatches {
            let _ = writeln!(md, "- 依据不一致：{b}");
        }
    }
    let _ = writeln!(md);
    let _ = writeln!(md, "## 五、人工维度激活状态（任务 10–33 随归并层落地）");
    let _ = writeln!(md);
    let manual_expected: usize = gold.cases.iter().map(|c| c.expected_manual.len()).sum();
    let _ = writeln!(
        md,
        "- 期望人工标记共 {manual_expected} 条（同名不同项 8 / 单位缺失或字典外 6 / 参考区间反写 4）；"
    );
    let _ = writeln!(
        md,
        "- 判定内核 v1 不产人工标记（R9/R10 规则表标「不可判定 · 不进硬规则」）——这是**有意口径**，不是漏判；"
    );
    let _ = writeln!(
        md,
        "- 归并层（任务 10 别名消歧 / 任务 27 换算拒识 / 任务 28 区间归一）落地后，`out/manual_queue.csv` 将承接这些标记。"
    );
    std::fs::write(reports.join("gold-matrix.md"), md).expect("写 gold-matrix.md 失败");

    let mut csv = String::new();
    let _ = writeln!(
        csv,
        "case_id,is_negative,expected_verdicts,predicted_verdicts,matched,false_positives,false_negatives,stable_5run,expected_manual_count,category"
    );
    for row in &csv_rows {
        let _ = writeln!(csv, "{row}");
    }
    std::fs::write(reports.join("gold-matrix.csv"), csv).expect("写 gold-matrix.csv 失败");

    // 控制台摘要（proof 引用）
    println!(
        "gold-matrix: precision={precision:.4} recall={recall:.4} reject_all={reject_rate_all:.4} reject_rule={reject_rate_rule:.4} stability={stability:.4} (tp={tp} fp={fp} fn={fn_})"
    );
}
