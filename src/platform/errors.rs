//! 统一重试与错误分级层（任务 21）：把失败语义做成一张明确的策略表，
//! 而不是散落的 if。
//!
//! | 类别 | 状态码 / 情形 | 策略 |
//! |---|---|---|
//! | 不可重试 | 401 / 403 / 404 / 422 / 配置缺失 | **立即返回结构化错误**（凭据与格式问题要人工介入，重试没有意义） |
//! | 可重试 | 429 / 5xx / 超时 / DNS / TLS | **指数退避 ≤3 次**（首发 + 3 次退避 = 至多 4 次尝试），记录每次尝试的延迟与状态码 |
//! | 退避上限 | 第 4 次仍失败 | **显式挂起**：写入挂起队列，保留原始请求与 payload；该单据留在待受理，**不得静默改状态** |
//!
//! 错误信息可读：每个错误带 request_id、端点、尝试次数、状态码与响应摘要
//! （截断 200 字符），**不含患者可识别明细**（姓名 / 主索引 / 住院号等不进日志）。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::client::PlatformError;

/// 一次尝试的记录（延迟与状态码/原因逐次可核对）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptRecord {
    /// 第几次尝试（1-based：1 = 首发，2..=4 = 退避重试）
    pub attempt: usize,
    /// 本次尝试前的退避延迟（毫秒；首发为 0）
    pub delay_before_ms: u64,
    /// 结果摘要（状态码或错误原因，截断；不含患者可识别明细）
    pub outcome: String,
}

/// 重试策略：指数退避，可重试错误最多退避 `max_retries` 次。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryPolicy {
    /// 退避重试上限（默认 3；总尝试 = 1 首发 + 3 退避 = 4）
    pub max_retries: usize,
    /// 首次退避延迟（毫秒，默认 500；测试注入 1）
    pub base_delay_ms: u64,
    /// 退避倍率（默认 2：500 → 1000 → 2000）
    pub multiplier: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 3,
            base_delay_ms: 500,
            multiplier: 2,
        }
    }
}

impl RetryPolicy {
    /// 总尝试次数 = 首发 + 退避重试。
    pub fn total_attempts(&self) -> usize {
        self.max_retries + 1
    }

    /// 第 `retry_index` 次退避（0-based）的延迟：base × multiplier^retry_index。
    pub fn delay_for(&self, retry_index: usize) -> u64 {
        self.base_delay_ms.saturating_mul(self.multiplier.saturating_pow(retry_index as u32))
    }
}

/// 最终失败：带全部尝试记录与错误上下文（request_id / 端点 / 尝试次数 / 状态码 / 摘要）。
#[derive(Debug, Clone)]
pub struct FinalError {
    /// 底层平台错误
    pub error: PlatformError,
    /// 端点（如 `GET /api/v1/consult-requests/REQ-1`）
    pub endpoint: String,
    /// 单据（可能为 None，如列表类端点）
    pub request_id: Option<String>,
    /// 逐次尝试记录
    pub attempts: Vec<AttemptRecord>,
    /// 是否已显式挂起（可重试错误耗尽退避上限 → true；不可重试错误 → false）
    pub pended: bool,
}

impl std::fmt::Display for FinalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "平台调用失败：端点 {}；request_id={}；尝试 {} 次；错误码 {}；详情 {}",
            self.endpoint,
            self.request_id.as_deref().unwrap_or("—"),
            self.attempts.len(),
            self.error.code(),
            truncate(&self.error.to_string(), 200),
        )
    }
}

impl FinalError {
    /// 机器可判码（透传底层错误）。
    pub fn code(&self) -> &'static str {
        self.error.code()
    }
}

/// 挂起队列条目：保留原始请求与 payload，供任务 54 的重试动作重投。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingEntry {
    /// 单据（列表类端点为 None）
    #[serde(default)]
    pub request_id: Option<String>,
    /// 端点
    pub endpoint: String,
    /// 方法（GET / POST）
    pub method: String,
    /// 原始请求描述（结构化信息：query 参数 / body；**不含患者可识别明细**）
    pub payload: serde_json::Value,
    /// 错误码
    pub error_code: String,
    /// 错误信息（截断 200 字符）
    pub error_message: String,
    /// 逐次尝试记录
    pub attempts: Vec<AttemptRecord>,
    /// 状态（`pending` = 等待重投；重投成功后移除）
    pub state: String,
    /// 挂起时间（ISO 8601 本地时区）
    pub created_at: String,
}

/// 挂起队列：内存 + JSON 文件持久化（缺省 `data/pending_queue.json`，
/// `data/` 在 .gitignore 内；库路径可用 `CONSULT_PENDING_QUEUE` 覆盖）。
#[derive(Debug, Default)]
pub struct PendingQueue {
    path: Option<PathBuf>,
    entries: Vec<PendingEntry>,
}

impl PendingQueue {
    /// 打开挂起队列（`path` 为 None → 纯内存；文件存在则载入）。
    pub fn open(path: Option<PathBuf>) -> Self {
        let mut q = Self {
            path: path.clone(),
            entries: Vec::new(),
        };
        if let Some(p) = &path {
            if p.exists() {
                if let Ok(text) = std::fs::read_to_string(p) {
                    if let Ok(loaded) = serde_json::from_str::<Vec<PendingEntry>>(&text) {
                        q.entries = loaded;
                    }
                }
            }
        }
        q
    }

    /// 入队并持久化（显式挂起：不静默改状态，保留原始请求与 payload）。
    pub fn push(&mut self, entry: PendingEntry) {
        self.entries.push(entry);
        self.save();
    }

    /// 全部条目（任务 54 的重试动作按此重投；可导出 out/pending.csv）。
    pub fn list(&self) -> &[PendingEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 重投成功后移除（按 endpoint + request_id 匹配）。
    pub fn remove(&mut self, endpoint: &str, request_id: Option<&str>) {
        self.entries.retain(|e| {
            !(e.endpoint == endpoint && e.request_id.as_deref() == request_id)
        });
        self.save();
    }

    fn save(&self) {
        if let Some(p) = &self.path {
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(text) = serde_json::to_string_pretty(&self.entries) {
                let _ = std::fs::write(p, text);
            }
        }
    }
}

/// 线程安全的挂起队列句柄（推送时短临界区，不跨 await 持锁）。
pub type SharedPendingQueue = Arc<Mutex<PendingQueue>>;

/// 统一的带退避重试执行器。
///
/// - 不可重试错误 → 立即返回 [`FinalError`]（不进挂起队列）；
/// - 可重试错误 → 指数退避 ≤ `max_retries` 次，逐次记录延迟与结果；
/// - 第 `max_retries + 1` 次仍失败 → **显式挂起**（写队列保留原始请求与
///   payload）并返回 [`FinalError`]（`pended = true`）。
pub async fn run_with_retry<T, F, Fut>(
    policy: &RetryPolicy,
    endpoint: &str,
    method: &str,
    request_id: Option<&str>,
    payload: serde_json::Value,
    pending: &SharedPendingQueue,
    mut op: F,
) -> Result<T, FinalError>
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = Result<T, PlatformError>>,
{
    let mut attempts: Vec<AttemptRecord> = Vec::new();
    let total = policy.total_attempts();

    for attempt in 1..=total {
        if attempt > 1 {
            let delay = policy.delay_for(attempt - 2);
            tokio::time::sleep(Duration::from_millis(delay)).await;
            attempts.push(AttemptRecord {
                attempt,
                delay_before_ms: delay,
                outcome: String::new(), // 尝试前的延迟记录；结果在下方回填
            });
        } else {
            attempts.push(AttemptRecord {
                attempt,
                delay_before_ms: 0,
                outcome: String::new(),
            });
        }
        let last_idx = attempts.len() - 1;

        match op(attempt).await {
            Ok(v) => {
                attempts[last_idx].outcome = "ok".to_string();
                return Ok(v);
            }
            Err(e) => {
                attempts[last_idx].outcome = truncate(&format!("{}：{}", e.code(), e), 200);
                if !e.retryable() {
                    // 不可重试：立即返回结构化错误（凭据/格式/不存在问题要人工介入）
                    return Err(FinalError {
                        error: e,
                        endpoint: endpoint.to_string(),
                        request_id: request_id.map(|s| s.to_string()),
                        attempts,
                        pended: false,
                    });
                }
                if attempt == total {
                    // 退避上限：第 4 次仍失败 → 显式挂起（保留原始请求与 payload，
                    // 单据留在待受理，不得静默改状态）
                    let entry = PendingEntry {
                        request_id: request_id.map(|s| s.to_string()),
                        endpoint: endpoint.to_string(),
                        method: method.to_string(),
                        payload,
                        error_code: e.code().to_string(),
                        error_message: truncate(&e.to_string(), 200),
                        attempts: attempts.clone(),
                        state: "pending".to_string(),
                        created_at: chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%:z").to_string(),
                    };
                    pending.lock().expect("挂起队列锁").push(entry);
                    return Err(FinalError {
                        error: e,
                        endpoint: endpoint.to_string(),
                        request_id: request_id.map(|s| s.to_string()),
                        attempts,
                        pended: true,
                    });
                }
                // 可重试且未达上限 → 继续退避
            }
        }
    }
    unreachable!("循环上限为 total_attempts ≥ 1，必有返回")
}

fn truncate(s: &str, max: usize) -> String {
    let one_line = s.replace('\n', " ").replace('\r', " ");
    if one_line.chars().count() <= max {
        one_line
    } else {
        let cut: String = one_line.chars().take(max).collect();
        format!("{cut}…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fast_policy() -> RetryPolicy {
        RetryPolicy {
            max_retries: 3,
            base_delay_ms: 1,
            multiplier: 2,
        }
    }

    fn mem_queue() -> SharedPendingQueue {
        Arc::new(Mutex::new(PendingQueue::open(None)))
    }

    #[test]
    fn policy_delay_sequence_is_exponential() {
        let p = RetryPolicy::default();
        assert_eq!(p.total_attempts(), 4, "首发 + 3 次退避 = 4 次尝试");
        assert_eq!(p.delay_for(0), 500);
        assert_eq!(p.delay_for(1), 1000);
        assert_eq!(p.delay_for(2), 2000);
    }

    #[tokio::test]
    async fn unauthorized_stops_at_first_attempt_without_pending() {
        // 401 断言尝试次数 = 1（不重试），且**不进挂起队列**
        let queue = mem_queue();
        let mut calls = 0;
        let result: Result<(), FinalError> = run_with_retry(
            &fast_policy(),
            "GET /api/v1/consult-requests/REQ-1",
            "GET",
            Some("REQ-1"),
            serde_json::json!({"query": {}}),
            &queue,
            |_| {
                calls += 1;
                std::future::ready(Err(PlatformError::Unauthorized { status: 401 }))
            },
        )
        .await;
        let err = result.unwrap_err();
        assert_eq!(err.attempts.len(), 1, "401 尝试次数必须 = 1");
        assert!(!err.pended);
        assert_eq!(calls, 1);
        assert!(queue.lock().unwrap().is_empty(), "不可重试错误不进挂起队列");
        assert_eq!(err.code(), "E_UNAUTHORIZED");
    }

    #[tokio::test]
    async fn five_xx_exhausts_backoff_to_pending() {
        // 5xx 连续失败断言尝试次数 = 4 且单据进入挂起队列（payload 保留）
        let queue = mem_queue();
        let mut calls = 0;
        let result: Result<(), FinalError> = run_with_retry(
            &fast_policy(),
            "GET /api/v1/consult-requests/REQ-5",
            "GET",
            Some("REQ-5"),
            serde_json::json!({"query": {}}),
            &queue,
            |_| {
                calls += 1;
                std::future::ready(Err(PlatformError::Unreachable {
                    reason: "HTTP 503：服务暂不可用".into(),
                }))
            },
        )
        .await;
        let err = result.unwrap_err();
        assert_eq!(err.attempts.len(), 4, "5xx 连续失败尝试次数必须 = 4");
        assert_eq!(calls, 4);
        assert!(err.pended, "退避耗尽必须显式挂起");
        let q = queue.lock().unwrap();
        assert_eq!(q.len(), 1);
        let entry = &q.list()[0];
        assert_eq!(entry.request_id.as_deref(), Some("REQ-5"));
        assert_eq!(entry.state, "pending");
        assert_eq!(entry.attempts.len(), 4);
        assert!(entry.payload.is_object(), "原始请求 payload 必须保留");
    }

    #[tokio::test]
    async fn retry_recovers_within_budget() {
        // 前两次失败、第三次成功 → Ok（退避预算内恢复）
        let queue = mem_queue();
        let mut calls = 0;
        let result: Result<i32, FinalError> = run_with_retry(
            &fast_policy(),
            "GET /api/v1/consult-requests",
            "GET",
            None,
            serde_json::json!({"query": {"status": "pending"}}),
            &queue,
            |_| {
                calls += 1;
                std::future::ready(if calls < 3 {
                    Err(PlatformError::Unreachable { reason: "timeout".into() })
                } else {
                    Ok(42)
                })
            },
        )
        .await;
        assert_eq!(result.unwrap(), 42);
        assert_eq!(calls, 3);
        assert!(queue.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn empty_result_is_not_an_error() {
        // 「读到了但是空」与「读失败」是两件事：Ok(空) 直接成功，尝试 1 次
        let queue = mem_queue();
        let result: Result<Vec<String>, FinalError> = run_with_retry(
            &fast_policy(),
            "GET /api/v1/consult-requests?patient_ref=RP-EMPTY",
            "GET",
            None,
            serde_json::json!({"query": {"patient_ref": "RP-EMPTY"}}),
            &queue,
            |_| std::future::ready(Ok(vec![])),
        )
        .await;
        assert!(result.unwrap().is_empty());
        assert!(queue.lock().unwrap().is_empty());
    }

    #[test]
    fn pending_queue_persists_across_reopen() {
        let dir = std::env::temp_dir().join("consult-pending-queue-test");
        std::fs::create_dir_all(&dir).ok();
        let path = dir.join("pending_queue.json");
        let mut q = PendingQueue::open(Some(path.clone()));
        q.push(PendingEntry {
            request_id: Some("REQ-1".into()),
            endpoint: "GET /api/v1/consult-requests/REQ-1".into(),
            method: "GET".into(),
            payload: serde_json::json!({"query": {}}),
            error_code: "E_UNREACHABLE".into(),
            error_message: "HTTP 503".into(),
            attempts: vec![AttemptRecord {
                attempt: 1,
                delay_before_ms: 0,
                outcome: "E_UNREACHABLE".into(),
            }],
            state: "pending".into(),
            created_at: "2026-12-20T01:00:00+08:00".into(),
        });
        drop(q);
        // 重新打开 → 条目还在（显式挂起可跨进程核对）
        let q2 = PendingQueue::open(Some(path.clone()));
        assert_eq!(q2.len(), 1);
        assert_eq!(q2.list()[0].request_id.as_deref(), Some("REQ-1"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn final_error_message_carries_context_without_patient_details() {
        let err = FinalError {
            error: PlatformError::NotFound {
                kind: super::super::client::NotFoundKind::Request,
                id: "REQ-404".into(),
            },
            endpoint: "GET /api/v1/consult-requests/REQ-404".into(),
            request_id: Some("REQ-404".into()),
            attempts: vec![AttemptRecord {
                attempt: 1,
                delay_before_ms: 0,
                outcome: "E_NOT_FOUND_REQUEST".into(),
            }],
            pended: false,
        };
        let msg = err.to_string();
        // request_id / 端点 / 尝试次数 / 错误码齐备
        assert!(msg.contains("REQ-404"));
        assert!(msg.contains("GET /api/v1/consult-requests/REQ-404"));
        assert!(msg.contains("尝试 1 次"));
        assert!(msg.contains("E_NOT_FOUND_REQUEST"));
        // 不含患者可识别明细字段（姓名/住院号等）——只有 id 与结构信息
        assert!(!msg.contains("姓名"));
    }
}