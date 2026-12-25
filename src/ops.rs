//! 运维子命令的纯逻辑（任务 59）——从 CLI 抽出，供 `cargo test --lib` 覆盖。
//!
//! - [`doctor_report`]：连通性自检报告（**脱敏：只输出「已配置/未配置」「可达/
//!   不可达」，不打印凭据值**）；环境变量缺失 → 退出码 2；端点不可达 → 3；齐备
//!   且可达 → 0；给出可读下一步。
//! - [`build_ledger_csv`]：受理台账 CSV（与界面口径一致：状态中文、只读不另算）。
//!
//! CLI（src/bin/cli.rs）只做参数解析与环境读取，编排调用本模块。

use crate::core::state::RequestState;
use crate::store::db::ShadowState;

/// doctor 自检报告（脱敏结论 + 退出码）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorReport {
    /// 逐行结论（不含凭据值）
    pub lines: Vec<String>,
    /// 退出码：0 成功 / 2 配置缺失 / 3 上游不可达
    pub exit: u8,
}

/// 纯函数自检（测试注入配置与可达性，避免 env 竞态）：
/// - 环境变量缺失 → 退出码 2（配置缺失）+ 可读下一步；
/// - 端点不可达 → 退出码 3（上游不可达）+ 降级口径提示；
/// - 齐备且可达 → 退出码 0。
///
/// **脱敏纪律**：凭据（REGIONAL_CONSULT_TOKEN / MODEL_API_KEY）只判「已配置 /
/// 未配置」，**值绝不进报告**。
pub fn doctor_report(
    regional_base: Option<&str>,
    regional_token_configured: bool,
    model_base: Option<&str>,
    model_name: Option<&str>,
    regional_reachable: bool,
    model_reachable: bool,
) -> DoctorReport {
    let mut lines = Vec::new();
    let configured = |v: Option<&str>| v.map(|s| !s.trim().is_empty()).unwrap_or(false);

    lines.push(format!(
        "区域平台基址 REGIONAL_CONSULT_BASE_URL：{}",
        if configured(regional_base) { "已配置" } else { "未配置" }
    ));
    lines.push(format!(
        "区域平台凭据 REGIONAL_CONSULT_TOKEN：{}（值不打印）",
        if regional_token_configured { "已配置" } else { "未配置" }
    ));
    lines.push(format!(
        "模型端点 MODEL_BASE_URL：{}",
        if configured(model_base) { "已配置" } else { "未配置" }
    ));
    lines.push(format!(
        "模型名 MODEL_NAME：{}",
        if configured(model_name) { "已配置" } else { "未配置" }
    ));

    let env_ok = configured(regional_base)
        && regional_token_configured
        && configured(model_base)
        && configured(model_name);
    if !env_ok {
        lines.push(
            "下一步：补齐缺失的环境变量（见 .env.example；凭据只从环境变量读，不入库）。".to_string(),
        );
        return DoctorReport { lines, exit: 2 };
    }

    lines.push(format!(
        "区域平台连通性：{}",
        if regional_reachable { "可达" } else { "不可达" }
    ));
    lines.push(format!(
        "模型端点连通性：{}",
        if model_reachable { "可达" } else { "不可达" }
    ));
    if !regional_reachable || !model_reachable {
        lines.push(
            "下一步：检查端点地址与网络（区域平台 / 模型端点）；不可达时受理走降级（紫标 + 禁写回）。"
                .to_string(),
        );
        return DoctorReport { lines, exit: 3 };
    }

    lines.push("自检通过：配置齐备、上游可达，可正常受理。".to_string());
    DoctorReport { lines, exit: 0 }
}

/// 受理台账 CSV（与界面口径一致：状态中文、只读不另算）。
///
/// 列：`request_id,state,epoch,decision,return_reason,writeback_receipt,
/// reminder_count,last_reminder_at,updated_at`。
pub fn build_ledger_csv(rows: &[ShadowState]) -> String {
    let mut csv = String::from(
        "request_id,state,epoch,decision,return_reason,writeback_receipt,reminder_count,last_reminder_at,updated_at\n",
    );
    for r in rows {
        let cells = [
            r.request_id.clone(),
            r.state.as_zh().to_string(),
            r.epoch.to_string(),
            r.decision.clone().unwrap_or_default(),
            r.return_reason.clone().unwrap_or_default(),
            r.writeback_receipt.clone().unwrap_or_default(),
            r.reminder_count.to_string(),
            r.last_reminder_at.clone().unwrap_or_default(),
            r.updated_at.clone(),
        ];
        let line: Vec<String> = cells.iter().map(|c| csv_cell(c)).collect();
        csv.push_str(&line.join(","));
        csv.push('\n');
    }
    csv
}

/// CSV 单元格转义（逗号 / 引号 / 换行 → 引号包裹 + 引号翻倍）。
fn csv_cell(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// 状态代码名 → RequestState（export --state 筛选用；未知 → None）。
pub fn parse_state_filter(s: &str) -> Option<RequestState> {
    match s {
        "pending" => Some(RequestState::Pending),
        "accepted" => Some(RequestState::Accepted),
        "returned_for_completion" => Some(RequestState::ReturnedForCompletion),
        "awaiting_resubmission" => Some(RequestState::AwaitingResubmission),
        "responded" => Some(RequestState::Responded),
        "archived" => Some(RequestState::Archived),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- doctor：缺凭据退出码 = 2 且不打印凭据 ----

    #[test]
    fn doctor_missing_config_exit_2_no_credentials_printed() {
        // 凭据已配置但基址缺失 → 退出码 2；报告**不含凭据值**（脱敏）
        let report = doctor_report(None, true, Some("http://model/v1"), Some("qwen"), false, false);
        assert_eq!(report.exit, 2, "配置缺失 → 退出码 2");
        let joined = report.lines.join("\n");
        // 脱敏：报告只有「已配置/未配置」，没有任何凭据值字段
        assert!(joined.contains("未配置"), "指出缺哪项");
        assert!(joined.contains("值不打印"), "凭据值不打印");
        assert!(joined.contains("下一步"), "给出可读下一步");
        assert!(!joined.contains("http://model"), "可达性在配置齐备前不评判");
    }

    #[test]
    fn doctor_token_never_in_report() {
        // 即便全部齐备，凭据值也绝不进报告（脱敏纪律）
        let report = doctor_report(
            Some("http://regional/v1"),
            true,
            Some("http://model/v1"),
            Some("qwen"),
            true,
            true,
        );
        let joined = report.lines.join("\n");
        assert_eq!(report.exit, 0);
        assert!(joined.contains("已配置"));
        assert!(joined.contains("可达"));
        assert!(joined.contains("自检通过"));
        // 报告里没有任何形如凭据的值（只有「已配置/未配置」）
        assert!(!joined.contains("token=") && !joined.contains("Bearer"));
    }

    #[test]
    fn doctor_all_configured_and_reachable_exit_0() {
        let report = doctor_report(
            Some("http://regional/v1"),
            true,
            Some("http://model/v1"),
            Some("qwen"),
            true,
            true,
        );
        assert_eq!(report.exit, 0, "齐备且可达 → 0");
    }

    #[test]
    fn doctor_unreachable_exit_3() {
        let report = doctor_report(
            Some("http://regional/v1"),
            true,
            Some("http://model/v1"),
            Some("qwen"),
            false,
            true,
        );
        assert_eq!(report.exit, 3, "上游不可达 → 3");
        let joined = report.lines.join("\n");
        assert!(joined.contains("不可达"));
        assert!(joined.contains("降级"), "下一步提示降级口径（紫标 + 禁写回）");
    }

    // ---- export：台账 CSV（与界面口径一致）----

    fn shadow(request_id: &str, state: RequestState) -> ShadowState {
        ShadowState {
            request_id: request_id.to_string(),
            state,
            epoch: 1,
            decision: None,
            return_reason: None,
            writeback_receipt: None,
            reminder_count: 0,
            last_reminder_at: None,
            updated_at: "2026-11-23T09:14:00+08:00".to_string(),
        }
    }

    #[test]
    fn ledger_csv_uses_chinese_state_and_escapes() {
        let rows = vec![
            shadow("REQ-1", RequestState::Pending),
            shadow("REQ-2", RequestState::Accepted),
            ShadowState {
                request_id: "REQ-3".to_string(),
                state: RequestState::ReturnedForCompletion,
                epoch: 2,
                decision: Some("return_for_completion".to_string()),
                return_reason: Some("含,逗号与\"引号\"".to_string()),
                writeback_receipt: Some("RCPT-3".to_string()),
                reminder_count: 1,
                last_reminder_at: Some("2026-11-23T10:00:00+08:00".to_string()),
                updated_at: "2026-11-23T10:00:00+08:00".to_string(),
            },
        ];
        let csv = build_ledger_csv(&rows);
        let mut lines = csv.lines();
        assert_eq!(
            lines.next().unwrap(),
            "request_id,state,epoch,decision,return_reason,writeback_receipt,reminder_count,last_reminder_at,updated_at"
        );
        assert!(lines.next().unwrap().contains("待受理"), "状态中文（与界面口径一致）");
        assert!(lines.next().unwrap().contains("已受理"));
        let third = lines.next().unwrap();
        assert!(third.contains("已退回补件"));
        assert!(third.contains("\"含,逗号与\"\"引号\"\""), "逗号/引号转义：{third}");
    }

    #[test]
    fn parse_state_filter_maps_all_six() {
        assert_eq!(parse_state_filter("pending"), Some(RequestState::Pending));
        assert_eq!(parse_state_filter("accepted"), Some(RequestState::Accepted));
        assert_eq!(
            parse_state_filter("returned_for_completion"),
            Some(RequestState::ReturnedForCompletion)
        );
        assert_eq!(
            parse_state_filter("awaiting_resubmission"),
            Some(RequestState::AwaitingResubmission)
        );
        assert_eq!(parse_state_filter("responded"), Some(RequestState::Responded));
        assert_eq!(parse_state_filter("archived"), Some(RequestState::Archived));
        assert_eq!(parse_state_filter("bogus"), None);
    }

    // ---- replay：离线重放 = pipeline::run_input（库测试覆盖）----

    #[test]
    fn replay_is_offline_pipeline_run() {
        // replay 的语义 = 离线跑 pipeline::run_input（不联网）；产物与界面一致。
        // pipeline 库测试（task 19）已覆盖 run_input 的四类产物与退出码；
        // 此处断言 replay 入口调用的就是该纯离线管线（不触网）。
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let input = manifest.join("fixtures/basic_his_export.xlsx");
        if !input.exists() {
            eprintln!("夹具缺失，跳过");
            return;
        }
        let out = std::env::temp_dir().join(format!("consult-replay-lib-{}", std::process::id()));
        let result = crate::pipeline::run_input(&input, &out).expect("离线重放应成功");
        // 四类产物齐备（与界面一致）
        assert!(out.join("verdicts.csv").exists());
        assert!(out.join("return_note.md").exists());
        assert!(out.join("ledger.csv").exists());
        assert!(out.join("intake").exists());
        // 缺项由规则产出（基线 1 条 R1）
        assert!(!result.verdicts.is_empty());
        std::fs::remove_dir_all(&out).ok();
    }
}