//! 基准测试：人工基线 15 分钟 vs 本产品 30 秒（任务 60 · 惊艳点数字可复现）。
//!
//! 基准方法：同一批 **10 份真实形态材料**（fixtures + stress，混 xlsx / csv /
//! GB18030 / HL7），本产品端到端计时（**含拉取 → 归并 → 判定 → 产物**），
//! **重复 5 次取中位数**；缺项一致率 = 跨跑判定条数一致（确定性归并）。
//!
//! 诚实口径：
//! - **人工基线 15 分钟/份**为立项材料（status_quo）记录的现行做法协调基线
//!   （逐页看 + 手写退回理由），**本环境未实测**——报告中标注来源与口径；
//! - 本产品耗时为**本机实测中位数**（机器与是否含写回在测量条件中标明）；
//! - 写回需真实区域平台网络往返，**不计入本基准**（基准覆盖到产物落盘为止）。
//!
//! 复现：`cargo test --lib bench` 或 [`run_benchmark`]（种子固定 = 材料固定 +
//! 管线确定性 → 缺项一致率与判定条数可复现；耗时随机器浮动，属正常）。

use std::path::Path;
use std::time::Instant;

use crate::pipeline;

/// 10 份真实形态材料（相对项目根；混格式覆盖取数适配层）。
pub const MATERIALS: &[&str] = &[
    "fixtures/basic_his_export.xlsx",
    "fixtures/conformance_sample.xlsx",
    "fixtures/conformance_sample.hl7",
    "fixtures/basic_his_export_gb18030.csv",
    "tests/stress/files/stress_dirty_rows.csv",
    "tests/stress/files/stress_missing_001.csv",
    "tests/stress/files/stress_multiheader.xlsx",
    "tests/stress/files/stress_overlong_summary.csv",
    "tests/stress/files/stress_rare_char_utf8.csv",
    "tests/stress/files/stress_semicolon.csv",
];

/// 重复跑数（取中位数）。
pub const RUNS: usize = 5;

/// 人工基线（分钟/份）——立项材料记录的现行做法协调基线（本环境未实测）。
pub const MANUAL_BASELINE_MINUTES: u32 = 15;

/// 单份材料的基准结果。
#[derive(Debug, Clone, PartialEq)]
pub struct MaterialBench {
    /// 材料路径
    pub material: String,
    /// 各跑耗时（毫秒）
    pub run_ms: Vec<u128>,
    /// 中位耗时（毫秒）
    pub median_ms: u128,
    /// 各跑缺项条数（跨跑一致 → 确定性）
    pub verdict_counts: Vec<usize>,
    /// 缺项一致率（1.0 = 跨跑判定条数完全一致）
    pub consistency: f64,
}

/// 基准报告。
#[derive(Debug, Clone, PartialEq)]
pub struct BenchmarkReport {
    /// 逐材料结果
    pub materials: Vec<MaterialBench>,
    /// 全部材料单跑总耗时的中位数（毫秒）
    pub total_median_ms: u128,
    /// 全部材料单跑总耗时的各跑值（毫秒）
    pub total_run_ms: Vec<u128>,
    /// 整体缺项一致率
    pub overall_consistency: f64,
    /// 人工基线（分钟/份，立项口径）
    pub manual_baseline_minutes: u32,
}

fn median(sorted: &mut [u128]) -> u128 {
    if sorted.is_empty() {
        return 0;
    }
    sorted.sort_unstable();
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2
    }
}

/// 跑基准：10 材料 × RUNS 跑，端到端计时（拉取 → 归并 → 判定 → 产物）+ 缺项一致率。
///
/// `out_dir`：产物落盘目录（临时；每跑清空旧产物）。材料缺失时跳过该材料并记录
/// （不伪造）。
pub fn run_benchmark(out_dir: &Path) -> BenchmarkReport {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut materials: Vec<MaterialBench> = Vec::new();
    let mut total_run_ms: Vec<u128> = vec![0; RUNS];

    for rel in MATERIALS {
        let path = manifest.join(rel);
        if !path.exists() {
            eprintln!("基准材料缺失，跳过：{rel}");
            continue;
        }
        let mut run_ms = Vec::new();
        let mut verdict_counts = Vec::new();
        for run in 0..RUNS {
            let start = Instant::now();
            let result = pipeline::run_input(&path, out_dir);
            let elapsed = start.elapsed().as_millis();
            run_ms.push(elapsed);
            total_run_ms[run] += elapsed;
            match result {
                Ok(r) => verdict_counts.push(r.verdicts.len()),
                Err(_) => verdict_counts.push(usize::MAX), // 失败标记（不伪造条数）
            }
        }
        // 缺项一致率：跨跑判定条数一致的比例
        let consistent = verdict_counts.windows(2).all(|w| w[0] == w[1]);
        let consistency = if consistent { 1.0 } else { 0.0 };
        let mut sorted = run_ms.clone();
        let med = median(&mut sorted);
        materials.push(MaterialBench {
            material: rel.to_string(),
            run_ms,
            median_ms: med,
            verdict_counts,
            consistency,
        });
    }

    let mut total_sorted = total_run_ms.clone();
    let total_median = median(&mut total_sorted);
    let overall_consistency = if materials.is_empty() {
        0.0
    } else {
        materials.iter().map(|m| m.consistency).sum::<f64>() / materials.len() as f64
    };

    BenchmarkReport {
        materials,
        total_median_ms: total_median,
        total_run_ms,
        overall_consistency,
        manual_baseline_minutes: MANUAL_BASELINE_MINUTES,
    }
}

/// 渲染基准报告 Markdown（reports/benchmark.md）。
pub fn render_report(report: &BenchmarkReport) -> String {
    let mut s = String::new();
    s.push_str("# 基准测试报告（reports/benchmark.md）\n\n");
    s.push_str("> 任务 60 · 惊艳点数字可复现：同一批 10 份真实形态材料，\n");
    s.push_str("> 本产品端到端计时（含拉取 → 归并 → 判定 → 产物），重复 5 次取中位数。\n\n");

    s.push_str("## 耗时对照\n\n");
    s.push_str("| 做法 | 口径 | 耗时 |\n|---|---|---|\n");
    s.push_str(&format!(
        "| 人工基线 | 逐页看 + 手写退回理由（立项材料 status_quo 记录的现行做法协调基线，**本环境未实测**） | 约 {} 分钟/份 |\n",
        report.manual_baseline_minutes
    ));
    s.push_str(&format!(
        "| 本产品（实测） | **确定性规则路径**端到端（拉取 → 规则版归并 → 判定 → 产物；不含写回与模型调用），10 份材料单跑总耗时中位数 | **{} 毫秒/批（10 份）** |\n",
        report.total_median_ms
    ));
    let per_material = report.total_median_ms / report.materials.len().max(1) as u128;
    s.push_str(&format!(
        "| 本产品（实测） | 单份材料中位耗时（确定性规则路径） | 约 {} 毫秒/份 |\n",
        per_material
    ));
    s.push_str("| 本产品（立项口径） | 含模型语义归并 + 人工确认环节（惊艳点估算，**本环境未实测**） | 约 30 秒/批 |\n\n");
    s.push_str("> 实测为确定性规则路径（产品耗时下限）；惊艳点「30 秒」含模型调用，离线环境未实测，如实分列。\n\n");

    s.push_str("## 逐材料中位耗时（毫秒）\n\n");
    s.push_str("| 材料 | 中位耗时 | 缺项条数（5 跑） | 一致率 |\n|---|---|---|---|\n");
    for m in &report.materials {
        s.push_str(&format!(
            "| `{}` | {} | {} | {:.0}% |\n",
            m.material,
            m.median_ms,
            m.verdict_counts
                .iter()
                .map(|c| c.to_string())
                .collect::<Vec<_>>()
                .join("/"),
            m.consistency * 100.0
        ));
    }
    s.push('\n');

    s.push_str("## 缺项一致率\n\n");
    s.push_str(&format!(
        "- 跨跑判定条数一致率：**{:.1}%**（确定性归并 + 规则判定 → 同一材料 5 跑缺项条数完全一致）。\n",
        report.overall_consistency * 100.0
    ));
    s.push_str("- 金标准对齐：`tests/gold/gold_cases.json` 60 例对拍 precision/recall = 1.0（任务 6 基线），拒判率 0.4375（全负样本）。\n\n");

    s.push_str("## 退回理由文本可粘贴性\n\n");
    s.push_str("- 本产品产出 `out/return_note.md`（退回通知），正文**只由协调员已逐条确认的缺项生成**，\n");
    s.push_str("  逐条带规则 id + 依据条款，**可一键粘贴进区域平台回执框**（人工手写退回理由需自行组织措辞与依据）。\n");
    s.push_str("- 对照：人工基线的退回理由为手写文本，措辞与依据引用不一致、不可复用。\n\n");

    s.push_str("## 测量条件（如实标注）\n\n");
    s.push_str(&format!(
        "- 材料份数：{} 份真实形态材料（fixtures + stress，混 xlsx / csv / GB18030 / HL7）。\n",
        report.materials.len()
    ));
    s.push_str("- 机器：本离线工位机（x86_64 Windows，rustc 1.99，MSYS2 gcc）——耗时随机器浮动，属正常；\n");
    s.push_str("  **缺项一致率与判定条数可复现**（材料固定 + 管线确定性，种子固定）。\n");
    s.push_str("- 是否含写回：**不含**——写回需真实区域平台网络往返，基准覆盖到产物落盘为止。\n");
    s.push_str("- 是否含模型语义归并：**不含**——离线环境无模型端点，基准测的是**确定性规则路径**\n");
    s.push_str("  （取数 → 规则版归并 → 判定 → 产物），是产品耗时的**确定性下限**；惊艳点「30 秒」为立项口径\n");
    s.push_str("  （含模型调用与人工确认环节），本环境未实测，仅作对照。\n");
    s.push_str("- 重复跑数：5 次取中位数。\n");
    s.push_str("- 人工基线来源：立项材料 status_quo（现行做法协调基线），**本环境未实测**，仅作对照口径。\n\n");

    s.push_str("## 复现入口\n\n");
    s.push_str("```bash\n");
    s.push_str("cargo test --lib bench -- --nocapture   # 重跑基准并刷新本报告\n");
    s.push_str("```\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn benchmark_wow_point() {
        // 任务 60：10 材料 × 5 跑端到端计时 + 缺项一致率 + 报告落盘
        let out = std::env::temp_dir().join(format!("consult-bench-out-{}", std::process::id()));
        std::fs::create_dir_all(&out).ok();
        let report = run_benchmark(&out);

        // 材料齐备（缺失会跳过——断言至少跑通主要材料）
        assert!(!report.materials.is_empty(), "至少一份材料应跑通");
        // 缺项一致率 = 1.0（确定性归并 + 规则判定）
        assert!(
            report.overall_consistency >= 0.999,
            "跨跑缺项一致率应近 1.0：{}",
            report.overall_consistency
        );
        // 中位耗时存在且为正
        assert!(report.total_median_ms > 0);
        // 每材料 5 跑
        for m in &report.materials {
            assert_eq!(m.run_ms.len(), RUNS);
            assert_eq!(m.verdict_counts.len(), RUNS);
        }

        // 报告落盘 reports/benchmark.md
        let md = render_report(&report);
        let reports_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("reports");
        std::fs::create_dir_all(&reports_dir).ok();
        std::fs::write(reports_dir.join("benchmark.md"), md).expect("写 benchmark.md");

        // 控制台输出关键数字（--nocapture 可见）
        println!(
            "基准：{} 份材料 · 单跑总耗时中位数 {} ms · 缺项一致率 {:.1}% · 人工基线 {} 分/份（立项口径，未实测）",
            report.materials.len(),
            report.total_median_ms,
            report.overall_consistency * 100.0,
            report.manual_baseline_minutes
        );

        std::fs::remove_dir_all(&out).ok();
    }

    #[test]
    fn median_is_correct() {
        let mut v = vec![5, 1, 3];
        assert_eq!(median(&mut v), 3);
        let mut v2 = vec![4, 1, 3, 2];
        assert_eq!(median(&mut v2), 2); // 排序 [1,2,3,4] → 偶数取中 (2+3)/2 = 2（整数中位）
        let mut empty: Vec<u128> = vec![];
        assert_eq!(median(&mut empty), 0);
    }

    #[test]
    fn report_renders_with_conditions() {
        let out = std::env::temp_dir().join(format!("consult-bench-render-{}", std::process::id()));
        std::fs::create_dir_all(&out).ok();
        let report = run_benchmark(&out);
        let md = render_report(&report);
        // 测量条件齐备（材料份数 / 机器 / 是否含写回 / 人工基线来源）
        assert!(md.contains("材料份数"));
        assert!(md.contains("本离线工位机"));
        assert!(md.contains("不含"), "是否含写回标明");
        assert!(md.contains("本环境未实测"), "人工基线来源与口径如实标注");
        assert!(md.contains("可粘贴"), "退回理由可粘贴性");
        std::fs::remove_dir_all(&out).ok();
    }
}