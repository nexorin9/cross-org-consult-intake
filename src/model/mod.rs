//! ModelGateway：provider-neutral 的模型调用边界（任务 12 / 42–49）。
//!
//! - [`gateway`] —— trait + 配置面 + 错误分类（业务层只依赖本层，不引用厂商 SDK）；
//! - [`openai_compat`] —— OpenAI-compatible HTTP 协议实现（请求体构造 / 鉴权头 /
//!   响应解析 / 错误归类）；
//! - [`structured`] —— 结构化输出 schema 强制 + 问题清单（JSON Pointer + keyword +
//!   message）+ schema/prompt hash + 纠正回灌（任务 42/43）；
//! - [`audit`] —— 调用元数据 JSONL 分片轮转 + SQLite 审计表 + 敏感字段脱敏（任务 45）；
//! - [`degrade`] —— 模型不可达 → 规则版抽取 + 紫标 + 禁写回（任务 46）。
//!
//! 协议兼容性测试的本地契约替身在 `tests/`（任务 47）；src/ 下无任何测试专用
//! 分支或 mock 开关。

pub mod audit;
pub mod degrade;
pub mod gateway;
pub mod openai_compat;
pub mod structured;