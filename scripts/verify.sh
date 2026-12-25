#!/usr/bin/env bash
# ============================================================================
# 可重复验证脚本（任务 16）：安装 → 跑测试 → 跑一次离线重放 → 导出台账。
#
# 用法：
#   bash scripts/verify.sh
#
# 输出写入 logs/verify.log（运行时产物，发布前清理；本脚本是复现入口）。
# 核心库不依赖 GUI / 不联网：无图形环境、无凭据即可完整跑通（离线重放只读本地材料）。
# ============================================================================
set -euo pipefail

cd "$(dirname "$0")/.."
mkdir -p logs out
LOG="logs/verify.log"
: > "$LOG"

log() { echo "$@" | tee -a "$LOG"; }

log "== 跨机构会诊受理系统 · 可重复验证 =="
log "机器：$(uname -s 2>/dev/null || echo Windows) · rustc：$(rustc --version 2>/dev/null || echo '?')"
log ""

log "== 1/4 安装依赖（cargo fetch；离线工位机走 vendor source replacement）=="
cargo fetch 2>&1 | tail -3 | tee -a "$LOG"
log ""

log "== 2/4 跑测试（cargo test；核心库不依赖 GUI，无图形环境可完整运行）=="
cargo test 2>&1 | grep -E "^test result|error" | tee -a "$LOG"
log ""

log "== 3/4 跑一次离线重放（cli replay，不联网；产出四类产物）=="
cargo run --quiet --bin cli -- replay --input fixtures/basic_his_export.xlsx --out out/verify-replay 2>&1 | tail -8 | tee -a "$LOG"
log "重放产物："
ls -1 out/verify-replay out/verify-replay/intake 2>/dev/null | tee -a "$LOG"
log ""

log "== 4/4 导出受理台账（cli export，与界面口径一致）=="
cargo run --quiet --bin cli -- export --out out/verify-replay/ledger-export.csv 2>&1 | tee -a "$LOG"
log ""

log "== 验证完成：安装 / 测试 / 离线重放 / 台账导出 全链路可复现 =="
log "（退出码约定：0 成功 / 2 配置缺失 / 3 上游不可达 / 4 存在待处理问题）"