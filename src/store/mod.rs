//! 本地状态库（任务 13 / 50–55）：SQLite 影子状态 + 事件审计链 + 幂等键 + 挂起队列。
//!
//! **平台是状态权威源**：本地只存影子状态，写回成功后才推进；影子与平台不一致时
//! 以平台为准并记一条对账事件。

pub mod confirmation;
pub mod db;
pub mod idempotency;