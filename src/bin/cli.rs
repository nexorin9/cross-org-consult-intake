//! 运维 CLI。
//!
//! 桌面壳是协调员日常用的入口；本 CLI 是信息科同事排障与批量重放的通道。
//! 核心库不依赖 GUI，`cargo test` 在无图形环境可完整运行。
//! 编排逻辑在 `consult_core::pipeline`（任务 19 起）与 `consult_core::ops`
//! （任务 59：doctor 自检报告 / 台账 CSV / 状态筛选的纯逻辑）；本文件只做
//! 参数解析、环境读取与输出。
//!
//! 子命令（任务 59）：
//! - `intake`  读取一份基层会诊申请材料 → 跑归并与判定 → 落四类产物；
//! - `doctor`  连通性自检（环境变量 + 区域平台 / 模型端点可达，**只输出脱敏结论**）；
//! - `replay`  离线重放归并与判定（不联网），输出与界面一致的四类产物；
//! - `export`  导出受理台账（与界面口径一致，支持按状态与日期区间筛选）。
//!
//! 退出码约定：
//! - `0` 成功
//! - `2` 配置缺失（文件找不到、参数缺失、环境变量缺失）
//! - `3` 上游不可达（区域平台 / 模型端点）
//! - `4` 存在待处理问题（受理单结构校验不过）—— 此时**不产出任何产物**

use std::path::PathBuf;
use std::process::ExitCode;

use consult_core::ingest::{IngestError, IngestMeta};
use consult_core::ops::{build_ledger_csv, doctor_report, parse_state_filter};
use consult_core::out::render::ArtifactPaths;
use consult_core::pipeline;

const USAGE: &str = "\
跨机构（远程）会诊受理系统 · 运维 CLI

用法：
  cli intake  --input <文件> --out <产物目录>
  cli doctor
  cli replay  --input fixtures/<样例> --out <产物目录>
  cli export  --out out/ledger.csv [--state <状态>] [--from <YYYY-MM-DD>] [--to <YYYY-MM-DD>]

子命令：
  intake   读取一份基层会诊申请材料 → 跑归并与判定 → 落四类产物
           （受理单 / 缺项清单 / 退回通知 / 受理台账）
  doctor   连通性自检：环境变量是否齐、区域平台与模型端点是否可达
           （只输出脱敏结论，不打印凭据），给出可读的下一步
  replay   离线重放归并与判定（不联网），输出与界面一致的四类产物
  export   导出受理台账（与界面口径一致），支持按状态与日期区间筛选

参数：
  --input <路径>     输入材料（.xlsx / .csv / .hl7）
  --out <目录|文件>  产物目录（intake/replay 默认 out/）或台账文件（export 默认 out/ledger.csv）
  --state <状态>     export 按状态筛选（pending/accepted/returned_for_completion/
                     awaiting_resubmission/responded/archived）
  --from / --to      export 按日期区间筛选（含端点，YYYY-MM-DD）

退出码：0 成功 / 2 配置缺失 / 3 上游不可达 / 4 存在待处理问题（不产出产物）
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help" || a == "help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match args[0].as_str() {
        "intake" => run_intake(&args[1..]),
        "doctor" => run_doctor(&args[1..]),
        "replay" => run_replay(&args[1..]),
        "export" => run_export(&args[1..]),
        other => {
            eprintln!("未知子命令：{other}\n");
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

// ---------------------------------------------------------------- intake / replay

/// 解析 --input / --out 参数（intake 与 replay 共用）。
fn parse_input_out(args: &[String]) -> Result<(PathBuf, PathBuf), ExitCode> {
    let mut input: Option<PathBuf> = None;
    let mut out = PathBuf::from("out");
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--input" | "-i" => {
                i += 1;
                match args.get(i) {
                    Some(v) => input = Some(PathBuf::from(v)),
                    None => {
                        eprintln!("--input 缺参数");
                        return Err(ExitCode::from(2));
                    }
                }
            }
            "--out" | "-o" => {
                i += 1;
                match args.get(i) {
                    Some(v) => out = PathBuf::from(v),
                    None => {
                        eprintln!("--out 缺参数");
                        return Err(ExitCode::from(2));
                    }
                }
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return Err(ExitCode::SUCCESS);
            }
            other => {
                eprintln!("未知参数：{other}");
                return Err(ExitCode::from(2));
            }
        }
        i += 1;
    }
    let input = match input {
        Some(p) => p,
        None => {
            eprintln!("--input 必填\n");
            eprintln!("{USAGE}");
            return Err(ExitCode::from(2));
        }
    };
    if !input.exists() {
        eprintln!("[E_CONFIG_MISSING] 找不到输入文件：{}", input.display());
        return Err(ExitCode::from(2));
    }
    Ok((input, out))
}

fn run_intake(args: &[String]) -> ExitCode {
    run_pipeline(args, "intake")
}

/// 离线重放（任务 59）：不联网，从本地样例重放归并与判定，输出与界面一致的四类产物。
fn run_replay(args: &[String]) -> ExitCode {
    run_pipeline(args, "replay")
}

fn run_pipeline(args: &[String], label: &str) -> ExitCode {
    let (input, out) = match parse_input_out(args) {
        Ok(v) => v,
        Err(code) => return code,
    };

    println!("== {label}（离线重放，不联网）==");
    let result = match pipeline::run_input(&input, &out) {
        Ok(r) => r,
        Err(pipeline::PipelineError::Ingest(e)) => {
            eprintln!("[{}] 取数失败：{e}", e.code());
            return ExitCode::from(match e {
                IngestError::Unreachable(_) => 3,
                _ => 2,
            });
        }
        Err(pipeline::PipelineError::Schema(issues)) => {
            eprintln!("\n[受理单结构校验未通过 —— 不产出任何产物]");
            for i in &issues {
                eprintln!(
                    "  · {} [{}] {}",
                    if i.path.is_empty() { "/" } else { &i.path },
                    i.keyword,
                    i.message
                );
            }
            return ExitCode::from(4);
        }
        Err(e) => {
            eprintln!("管线失败：{e}");
            return ExitCode::from(e.exit_code());
        }
    };

    print_ingest_meta(&result.meta);
    print_summary(&result.form, &result.verdicts, &result.paths, result.filtered_no_basis);
    ExitCode::SUCCESS
}

// ---------------------------------------------------------------- doctor

fn run_doctor(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let regional_base = std::env::var("REGIONAL_CONSULT_BASE_URL").ok();
    let regional_token = std::env::var("REGIONAL_CONSULT_TOKEN").ok();
    let model_base = std::env::var("MODEL_BASE_URL").ok();
    let model_name = std::env::var("MODEL_NAME").ok();

    // 可达性：TCP 连接检查（脱敏——只判可达，不涉凭据）
    let regional_reachable = regional_base.as_deref().map(tcp_reachable).unwrap_or(false);
    let model_reachable = model_base.as_deref().map(tcp_reachable).unwrap_or(false);
    let token_configured = regional_token
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);

    // 纯逻辑在 ops::doctor_report（脱敏：凭据值绝不进报告）——`cargo test --lib` 覆盖
    let report = doctor_report(
        regional_base.as_deref(),
        token_configured,
        model_base.as_deref(),
        model_name.as_deref(),
        regional_reachable,
        model_reachable,
    );
    println!("== doctor 连通性自检（脱敏结论）==");
    for l in &report.lines {
        println!("  · {l}");
    }
    ExitCode::from(report.exit)
}

/// TCP 可达性检查（从 URL 提取 host:port，连接超时 3 秒；只判可达，不涉凭据）。
fn tcp_reachable(url: &str) -> bool {
    use std::net::ToSocketAddrs;
    let hostport = url
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/');
    let hostport = hostport.split('/').next().unwrap_or(hostport);
    let addrs = match hostport.to_socket_addrs() {
        Ok(a) => a.collect::<Vec<_>>(),
        Err(_) => return false,
    };
    for addr in addrs {
        if std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(3)).is_ok() {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------- export

fn run_export(args: &[String]) -> ExitCode {
    let mut out = PathBuf::from("out/ledger.csv");
    let mut state: Option<String> = None;
    let mut from: Option<String> = None;
    let mut to: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" | "-o" => {
                i += 1;
                match args.get(i) {
                    Some(v) => out = PathBuf::from(v),
                    None => {
                        eprintln!("--out 缺参数");
                        return ExitCode::from(2);
                    }
                }
            }
            "--state" => {
                i += 1;
                match args.get(i) {
                    Some(v) => state = Some(v.clone()),
                    None => {
                        eprintln!("--state 缺参数");
                        return ExitCode::from(2);
                    }
                }
            }
            "--from" => {
                i += 1;
                match args.get(i) {
                    Some(v) => from = Some(v.clone()),
                    None => {
                        eprintln!("--from 缺参数");
                        return ExitCode::from(2);
                    }
                }
            }
            "--to" => {
                i += 1;
                match args.get(i) {
                    Some(v) => to = Some(v.clone()),
                    None => {
                        eprintln!("--to 缺参数");
                        return ExitCode::from(2);
                    }
                }
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("未知参数：{other}");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    // 状态筛选（纯逻辑在 ops::parse_state_filter）
    let state_filter = match state.as_deref() {
        None => None,
        Some(s) => match parse_state_filter(s) {
            Some(st) => Some(st),
            None => {
                eprintln!("未知状态：{s}（见 --help）");
                return ExitCode::from(2);
            }
        },
    };

    let store = match consult_core::store::db::Store::from_env() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[E_CONFIG_MISSING] 状态库打开失败：{e}");
            return ExitCode::from(2);
        }
    };
    let rows = match store.list_states(state_filter, from.as_deref(), to.as_deref()) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("查询台账失败：{e}");
            return ExitCode::from(2);
        }
    };

    // 台账 CSV（纯逻辑在 ops::build_ledger_csv，与界面口径一致：状态中文、只读不另算）
    let csv = build_ledger_csv(&rows);
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                eprintln!("创建导出目录失败：{e}");
                return ExitCode::from(2);
            }
        }
    }
    if let Err(e) = std::fs::write(&out, csv) {
        eprintln!("写 {} 失败：{e}", out.display());
        return ExitCode::from(2);
    }
    println!("== export 受理台账 ==");
    println!("导出 {} 条 → {}", rows.len(), out.display());
    ExitCode::SUCCESS
}

// ---------------------------------------------------------------- 输出辅助

fn print_ingest_meta(meta: &IngestMeta) {
    println!("== 取数 ==");
    println!("来源格式：{}", meta.source_format);
    if let Some(enc) = &meta.encoding {
        println!("实际编码：{enc}");
    }
    if !meta.skipped_header_rows.is_empty() {
        println!(
            "跳过表头前行：{}",
            meta.skipped_header_rows
                .iter()
                .map(|r| r.to_string())
                .collect::<Vec<_>>()
                .join("、")
        );
    }
    if !meta.dirty_rows.is_empty() {
        println!(
            "脏行（已逐行报出，未静默丢弃）：{}",
            meta.dirty_rows
                .iter()
                .map(|r| r.to_string())
                .collect::<Vec<_>>()
                .join("、")
        );
    }
    if !meta.unknown_columns.is_empty() {
        println!("未识别列（已忽略，不进受理单）：{}", meta.unknown_columns.join("、"));
    }
    if !meta.truncations.is_empty() {
        println!(
            "超长字段截断（已打标，原长可回溯，未静默改数）：{} 条",
            meta.truncations.len()
        );
        for t in &meta.truncations {
            println!(
                "  · {}（第 {} 行）原长 {} → 截断后 {}",
                t.field, t.row_no, t.original_len, t.truncated_len
            );
        }
    }
    if !meta.source_markers.is_empty() {
        println!(
            "合并单元格来源标记：{} 条（向下填充的值可回溯原值行与合并区）",
            meta.source_markers.len()
        );
    }
    if !meta.notices.is_empty() {
        println!("取数提示：");
        for n in &meta.notices {
            println!("  · {n}");
        }
    }
    println!();
}

fn print_summary(
    form: &consult_core::core::model::IntakeForm,
    verdicts: &[consult_core::judge::engine::Verdict],
    paths: &ArtifactPaths,
    filtered_no_basis: usize,
) {
    println!("== 受理结果 ==");
    println!("请求编号：{}", form.request_id);
    println!("缺项条数：{}", verdicts.len());
    if filtered_no_basis > 0 {
        println!("无依据判定过滤：{filtered_no_basis} 条（不进清单，计数上报）");
    }
    for v in verdicts {
        println!(
            "  · [{}] {} —— {}",
            v.rule_id,
            v.field_path,
            v.basis_clause
        );
        println!("    依据原文：{}", v.basis_quote);
    }
    println!();
    println!("== 产物 ==");
    println!("缺项清单：{}", paths.verdicts_csv.display());
    println!("受理单：{}", paths.intake_md.display());
    println!("退回通知：{}", paths.return_note_md.display());
    println!("受理台账：{}", paths.ledger_csv.display());
}