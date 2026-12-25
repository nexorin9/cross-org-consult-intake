# src-tauri/ —— 桌面壳

本目录放 Tauri v2 工程（Rust 后端 + 系统托盘常驻 + WebView 窗口）。

## 约定（后续任务落地时必须遵守）

- **核心库与 GUI 解耦**：`src-tauri/` 的命令层只调用 `consult_core` 里的核心库，**不含业务判定**；判定与归并一律在 `src/core`、`src/judge`、`src/normalize` 里。
- **托盘常驻**：托盘图标常驻，菜单含「打开受理台 / 立即拉取 / 退出」；气泡显示待受理数，数字取自本地影子状态。
- **`frontendDist` 指向 `../ui`**，图标为 RGBA PNG（`icons/icon.png`）。
- **打包**：Windows MSI + macOS `.app` / `.dmg`。
- `cargo test` 不得依赖本目录：无图形环境（含 CI）可完整跑通。

## 当前状态

桌面壳工程已落地（任务 56）：

- `src/main.rs` —— 托盘常驻（菜单「打开受理台 / 立即拉取 / 退出」）+ 气泡待受理数
  （取自本地影子状态 `Store::count_state(Pending)`，随影子状态刷新）+ 三条 Tauri command
  （`fetch_pending` / `open_request` / `trigger_writeback`）——**命令层只调用 `consult_core`，
  不含业务判定**；
- `tauri.conf.json` —— `frontendDist` 指向 `../ui`；打包 targets 含 Windows MSI/NSIS +
  macOS `.app` / `.dmg`；
- `icons/icon.png` —— RGBA PNG（32×32）；
- `capabilities/default.json` —— 主窗口与托盘能力。

### 环境限制（如实记录）

本机为**离线工位机**（无外网），vendor 缓存（955 包）**缺少 Tauri 的 macOS 专属传递依赖
（objc2-\* 系列，0 个在 vendor）**，故 `cargo build` / `cargo tauri dev` 的桌面壳完整编译与
图形运行时自检（托盘窗口起窗、气泡数字与影子状态一致）**无法在本机执行**。

已验证的部分：

- **核心库与 GUI 解耦**——`consult_core`（含 cli 子命令）不依赖 Tauri：`cargo test`
  在无图形环境完整跑通（326 用例全绿）；
- 桌面壳代码 / 打包配置 / 图标 / 能力声明就位，按 Tauri v2 标准 API 编写；
- 托盘气泡待受理数取自核心库 `Store::count_state`（命令层只读取，不含判定）。

未实连范围（需有网环境 + 图形会话）：桌面壳完整编译、`cargo tauri dev` 起窗自检、
MSI / `.dmg` 打包产物。
在此之前，`cargo run --bin cli -- intake ...` 是等价的离线入口，核心库与 CLI 完全不依赖 GUI。
