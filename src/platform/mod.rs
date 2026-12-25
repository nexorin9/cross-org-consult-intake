//! 区域平台对接层（任务 20 起）：`RegionalConsultClient` 真实出站客户端。
//!
//! 契约真源：`docs/api-contract.md`（端点 / 字段 / 错误码 / 幂等语义）。
//! 纪律：
//! - **真实 HTTPS 出站**（reqwest + rustls），凭据一律从环境变量读
//!   （`REGIONAL_CONSULT_BASE_URL` / `REGIONAL_CONSULT_TOKEN`），代码与配置无硬编码；
//! - 读不到就显式报错，**不返回空列表假装成功**；
//! - 失败语义分级（任务 21 的退避层在此之上）：401/403 不重试提示重配凭据；
//!   404 指名缺失的 request_id / att_id；超时 / 5xx 可退避重试（≤3 次后显式挂起）。

pub mod client;

pub use client::{
    AttachmentMeta, ConsultRequestDetail, ConsultRequestSummary, NotFoundKind, PlatformError,
    PlatformGateway, RegionalConsultClient, RegionalConsultConfig,
};
pub mod errors;

pub use errors::{
    AttemptRecord, FinalError, PendingEntry, PendingQueue, RetryPolicy, SharedPendingQueue,
};
pub mod writeback;

pub use writeback::{MissingItemDto, WritebackClient, WritebackOutcome, WritebackPayload};
pub mod reminders;

pub use reminders::{
    batch_submit_reminders, export_pending_csv, submit_reminder_http, ComparisonRow,
    FilledItemDto, ReminderCase, ReminderOutcome, ReminderPayload,
};
