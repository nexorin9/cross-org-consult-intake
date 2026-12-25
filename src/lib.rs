//! 跨机构（远程）会诊受理系统 —— 核心库。
//!
//! 核心库**不依赖 GUI**：桌面壳（Tauri）与运维 CLI 都只调用本库，
//! 因此 `cargo test` 在无图形环境可完整运行。
//!
//! 模块划分：
//!
//! - [`core::model`] —— 受理单内部统一结构 `IntakeForm`（四路取数必须产出同一结构）
//! - [`core::schema`] —— 受理单 JSON Schema 与强制校验（不转型 / 不丢字段 / 不填默认值）
//! - [`core::basis`] —— 依据条款载体（文号 + 条款号 + 原文）与待确认清单
//! - [`core::rules`] —— 规则表 registry（R1–R10 依据 / 口径来源三档 / 可判定性）
//! - [`core::state`] —— 单据状态机类型骨架（状态枚举 + 迁移表声明 + 事件结构）
//! - [`ingest`] —— 取数适配层（文件投递 xlsx / csv-GB18030；REST 与 SQL 视图后续接入）
//! - [`normalize`] —— 归并层（检验项目字典 / 别名识别与同名消歧；任务 10–34）
//! - [`judge::engine`] —— 规则判定引擎（每条判定带条款出处）
//! - [`judge::dsl`] —— 规则表 DSL（算子注册表 + 解释器；新增规则只改数据）
//! - [`platform`] —— 区域平台对接层（`RegionalConsultClient` 真实出站 + 凭据位 + 错误语义）
//! - [`out::render`] —— 产物渲染（受理单 / 缺项清单 / 退回通知 / 受理台账）
//! - [`pipeline`] —— 管线串接（取数 → 归并 → 判定 → schema 强制 → 产物落盘）

pub mod bench;
pub mod core;
pub mod ingest;
pub mod judge;
pub mod model;
pub mod normalize;
pub mod ops;
pub mod platform;
pub mod out;
pub mod pipeline;
pub mod recall;
pub mod store;
