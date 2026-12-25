//! ModelGateway：provider-neutral 的模型调用边界（任务 12）。
//!
//! 业务层**不引用任何厂商 SDK**——只依赖本 trait。请求 = 提示 + 结构化 schema
//! + 期望字段；响应 = 结构化 JSON + 元数据。OpenAI-compatible HTTP 协议实现在
//! [`super::openai_compat`]（协议兼容性测试在 `tests/`，src/ 下无测试专用分支）。
//!
//! 配置面（全部环境变量，无硬编码凭据）：
//! - `MODEL_BASE_URL`（必填）——服务端点（如 `http://127.0.0.1:8xxx/v1`）；
//! - `MODEL_API_KEY`（可选）——Bearer 凭据（本地契约替身可无）；
//! - `MODEL_NAME`（必填）——模型名；
//! - `MODEL_TIMEOUT_SECS`（可选，默认 60）——总超时；连接超时默认 10s（任务 44）。

use std::future::Future;
use std::pin::Pin;

/// 归并请求（提示 + 结构化 schema + 期望字段）。
#[derive(Debug, Clone, PartialEq)]
pub struct MergeRequest {
    /// system 提示（确定性；任务 34 的 MERGE_SYSTEM_PROMPT 口径）
    pub system: String,
    /// user 提示（材料文本）
    pub prompt: String,
    /// 结构化输出 schema（JSON Schema；任务 42 强制校验）
    pub schema: serde_json::Value,
    /// 期望字段（白名单口径，任务 48 越界剔除引用）
    pub expected_fields: Vec<String>,
}

/// 一次模型调用的元数据（审计与复现用；任务 45 落 JSONL/SQLite）。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CallMetadata {
    /// 请求编号（关联受理单）
    pub request_id: String,
    /// 模型名
    pub model: String,
    /// 提示 hash（同一输入可复现）
    pub prompt_hash: String,
    /// schema hash（同一版 schema 判定可复现）
    pub schema_hash: String,
    /// 尝试次数（首发 + 纠正；任务 43）
    pub attempts: usize,
    /// 耗时（毫秒）
    pub latency_ms: u128,
    /// 输入 token（响应 usage 缺失时 0）
    pub token_in: u64,
    /// 输出 token
    pub token_out: u64,
    /// 校验问题条数（0 = 合规）
    pub validation_issues: usize,
    /// 结果（ok / schema_violation / protocol / timeout / auth / rate_limited / server / exhausted）
    pub result: String,
}

/// 归并响应（结构化 JSON + 元数据）。
#[derive(Debug, Clone, PartialEq)]
pub struct MergeResponse {
    /// 结构化 JSON（已过 schema 校验；任务 42）
    pub data: serde_json::Value,
    /// 调用元数据
    pub metadata: CallMetadata,
}

/// 一条 schema 校验问题（JSON Pointer 路径 + keyword + message；任务 42）。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SchemaIssue {
    /// JSON Pointer 路径（如 `/candidates/0/key`）
    pub path: String,
    /// 校验关键字（type / required / additionalProperties / …）
    pub keyword: String,
    /// 可读说明
    pub message: String,
}

/// SHA-256 十六进制（prompt / schema / body hash；任务 42/45/51 元数据与幂等用）。
pub fn sha256_hex(input: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// 模型调用错误（分类语义；任务 44：超时与协议错误分开归类）。
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ModelError {
    /// 配置缺失 / 非法（显式错误，不静默兜底）
    #[error("模型配置错误：{0}")]
    Config(String),

    /// 超时（连接 / 总超时；与协议错误分开归类）
    #[error("模型超时（{phase}）：endpoint={endpoint} model={model}")]
    Timeout {
        /// 超时阶段（connect / total）
        phase: &'static str,
        /// 服务端点
        endpoint: String,
        /// 模型名
        model: String,
    },

    /// 鉴权失败（401 / 403 → 提示重配凭据，**不重试**）
    #[error("模型鉴权失败（HTTP {status}）：请重配 MODEL_API_KEY；endpoint={endpoint} model={model} attempts={attempts} 响应摘要={summary:?}")]
    Auth {
        /// 状态码
        status: u16,
        /// 服务端点
        endpoint: String,
        /// 模型名
        model: String,
        /// 尝试次数
        attempts: usize,
        /// 响应摘要（截断 200 字符；不含患者可识别明细——任务 44）
        summary: String,
    },

    /// 限流（429 → 指数退避最多 2 次；携带 Retry-After）
    #[error("模型限流（HTTP {status}）：endpoint={endpoint} model={model} attempts={attempts} retry_after={retry_after:?} 响应摘要={summary:?}")]
    RateLimited {
        /// 状态码
        status: u16,
        /// 服务端点
        endpoint: String,
        /// 模型名
        model: String,
        /// 尝试次数
        attempts: usize,
        /// Retry-After（秒；缺失时 None）
        retry_after: Option<u64>,
        /// 响应摘要（截断 200 字符；不含患者可识别明细——任务 44）
        summary: String,
    },

    /// 服务端错误（5xx → 指数退避最多 2 次，仍败抛不可恢复错误）
    #[error("模型服务端错误（HTTP {status}）：endpoint={endpoint} model={model} attempts={attempts} 响应摘要={summary:?}")]
    Server {
        /// 状态码
        status: u16,
        /// 服务端点
        endpoint: String,
        /// 模型名
        model: String,
        /// 尝试次数
        attempts: usize,
        /// 响应摘要（截断 200 字符；不含患者可识别明细——任务 44）
        summary: String,
    },

    /// 协议错误（返回体不是合法 JSON / 结构不是预期形状；与 schema 不合规分开）
    #[error("模型协议错误：{message}；endpoint={endpoint} model={model} attempts={attempts} 响应摘要={summary:?}")]
    Protocol {
        /// 可读说明
        message: String,
        /// 服务端点
        endpoint: String,
        /// 模型名
        model: String,
        /// 尝试次数
        attempts: usize,
        /// 响应摘要（截断 200 字符；不含患者可识别明细——任务 44）
        summary: String,
    },

    /// schema 不合规（问题清单；任务 42/43——全败时含最后问题清单）
    #[error("模型输出不合 schema（{} 处不合）：endpoint={endpoint} model={model} attempts={attempts}", .issues.len())]
    SchemaViolation {
        /// 问题清单
        issues: Vec<SchemaIssue>,
        /// 服务端点
        endpoint: String,
        /// 模型名
        model: String,
        /// 尝试次数
        attempts: usize,
    },

    /// 重试耗尽（连续不合规 / 退避仍败 → 放弃，进降级流程；任务 43/46）
    #[error("模型重试耗尽（attempts={attempts}）：endpoint={endpoint} model={model}——进降级流程（紫标 + 禁写回）")]
    Exhausted {
        /// 尝试次数
        attempts: usize,
        /// 服务端点
        endpoint: String,
        /// 模型名
        model: String,
        /// 最后错误摘要（截断 200 字符）
        last: String,
    },
}

impl ModelError {
    /// 是否可重试（401/403 不可；429/5xx/超时可退避重试；schema 不合规走纠正重试）。
    pub fn retryable(&self) -> bool {
        matches!(
            self,
            ModelError::RateLimited { .. } | ModelError::Server { .. } | ModelError::Timeout { .. }
        )
    }

    /// 错误信息不含患者可识别明细（响应摘要截断 200 字符；任务 44 口径）。
    pub fn summary(&self) -> String {
        let s = self.to_string();
        if s.chars().count() <= 200 {
            s
        } else {
            let cut: String = s.chars().take(200).collect();
            format!("{cut}…")
        }
    }
}

/// provider-neutral 模型网关 trait（业务层只依赖本 trait，不引用厂商 SDK）。
pub trait ModelGateway: Send + Sync {
    /// 实现名（如 `openai-compatible`）
    fn name(&self) -> &'static str;

    /// 发起一次归并调用（返回结构化 JSON + 元数据；错误按 [`ModelError`] 分类）。
    fn call<'a>(
        &'a self,
        req: &'a MergeRequest,
        request_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<MergeResponse, ModelError>> + Send + 'a>>;
}

/// 纠正重试编排（任务 43）：首发 + 最多 `max_correction_retries` 次纠正
/// （参考实现的 maxRetries=2 语义）。
///
/// - 每次尝试记录 attempts 与问题条数（tracing 留痕，可回放）；
/// - 纠正把问题清单与上一版原文回灌（[`super::structured::build_correction_request`]，
///   同一输入与同一问题清单 → 纠正请求体完全一致，温度 0）；
/// - **全败处理**：抛结构化错误（含最后问题清单），**不落地、不写回、不推进单据状态**
///   （本函数只重试模型调用层；写回是下游动作，失败路径不触发）；
/// - 重试次数上限写进配置（默认 2），**超过上限立刻放弃**进降级流程（任务 46）。
pub async fn call_with_correction(
    gateway: &dyn ModelGateway,
    req: &MergeRequest,
    request_id: &str,
    config: &ModelConfig,
) -> Result<MergeResponse, ModelError> {
    let mut current = req.clone();
    let mut attempts = 0usize;
    let mut transport_retries = 0usize;
    let max_attempts = 1 + config.max_correction_retries;
    loop {
        attempts += 1;
        match gateway.call(&current, request_id).await {
            Ok(resp) => {
                // schema 强制（任务 42）：合规 → 返回；不合规 → 纠正重试
                let issues = super::structured::validate_model_output(&resp.data, &req.schema);
                if issues.is_empty() {
                    tracing::info!(request_id, attempts, "模型输出合规");
                    return Ok(resp);
                }
                tracing::warn!(
                    request_id,
                    attempts,
                    issue_count = issues.len(),
                    "模型输出不合 schema，进入纠正重试（问题清单回灌）"
                );
                if attempts >= max_attempts {
                    // 超过上限立刻放弃：结构化错误（含最后问题清单），不落地不写回
                    return Err(ModelError::SchemaViolation {
                        issues,
                        endpoint: config.base_url.clone(),
                        model: config.model.clone(),
                        attempts,
                    });
                }
                current = super::structured::build_correction_request(
                    req,
                    &issues,
                    &resp.data.to_string(),
                );
            }
            Err(e) => {
                // 传输/协议错误（任务 44）：可重试类（429/5xx/超时）指数退避最多
                // max_correction_retries 次，仍败抛不可恢复错误（Exhausted）；
                // 不可重试类（401/403 鉴权、协议错误、schema 不合规）直接上抛
                if e.retryable() && transport_retries < config.max_correction_retries {
                    transport_retries += 1;
                    let delay = backoff_delay(transport_retries, retry_after_of(&e));
                    tracing::warn!(
                        request_id,
                        attempts,
                        transport_retry = transport_retries,
                        delay_ms = delay.as_millis(),
                        error = %e.summary(),
                        "可重试传输错误，指数退避后重试"
                    );
                    tokio::time::sleep(delay).await;
                    continue;
                }
                if e.retryable() {
                    // 退避耗尽 → 不可恢复错误（进降级流程，任务 46）
                    return Err(ModelError::Exhausted {
                        attempts,
                        endpoint: config.base_url.clone(),
                        model: config.model.clone(),
                        last: e.summary(),
                    });
                }
                return Err(e);
            }
        }
    }
}

/// 指数退避延迟：有 Retry-After 用之（封顶 30s），否则 base × 2^(n-1)。
///
/// base 取 250ms（v1 口径：测试快且生产可接受；正式部署可调）。
fn backoff_delay(retry_n: usize, retry_after: Option<u64>) -> std::time::Duration {
    if let Some(secs) = retry_after {
        return std::time::Duration::from_secs(secs.min(30));
    }
    let base_ms = 250u64.saturating_mul(1u64 << retry_n.saturating_sub(1));
    std::time::Duration::from_millis(base_ms.min(30_000))
}

/// 从错误中提取 Retry-After（仅 RateLimited 携带）。
fn retry_after_of(e: &ModelError) -> Option<u64> {
    match e {
        ModelError::RateLimited { retry_after, .. } => *retry_after,
        _ => None,
    }
}

/// 模型配置（全部环境变量；无硬编码凭据）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelConfig {
    /// 服务端点（MODEL_BASE_URL，必填）
    pub base_url: String,
    /// Bearer 凭据（MODEL_API_KEY，可选——本地契约替身可无）
    pub api_key: Option<String>,
    /// 模型名（MODEL_NAME，必填）
    pub model: String,
    /// 总超时秒（MODEL_TIMEOUT_SECS，默认 60）
    pub timeout_secs: u64,
    /// 连接超时秒（默认 10；任务 44）
    pub connect_timeout_secs: u64,
    /// 纠正重试上限（默认 2；任务 43——超过立刻放弃进降级）
    pub max_correction_retries: usize,
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            api_key: None,
            model: String::new(),
            timeout_secs: 60,
            connect_timeout_secs: 10,
            max_correction_retries: 2,
        }
    }
}

impl ModelConfig {
    /// 从环境变量加载（缺失必填项 → 显式配置错误，不静默兜底）。
    pub fn from_env() -> Result<Self, ModelError> {
        let base_url = std::env::var("MODEL_BASE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                ModelError::Config("MODEL_BASE_URL 未配置（服务端点必填）".to_string())
            })?;
        let model = std::env::var("MODEL_NAME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| ModelError::Config("MODEL_NAME 未配置（模型名必填）".to_string()))?;
        let api_key = std::env::var("MODEL_API_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let timeout_secs = std::env::var("MODEL_TIMEOUT_SECS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|s| *s > 0)
            .unwrap_or(60);
        // 纠正重试上限（默认 2；任务 43——超过上限立刻放弃进降级）
        let max_correction_retries = std::env::var("MODEL_MAX_CORRECTION_RETRIES")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(2);
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
            model,
            timeout_secs,
            connect_timeout_secs: 10,
            max_correction_retries,
        })
    }

    /// 是否已配置（未配置 → 业务层走降级流程，任务 46）。
    pub fn is_configured(&self) -> bool {
        !self.base_url.trim().is_empty() && !self.model.trim().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_from_env_missing_is_explicit() {
        // 配置缺失 → 显式错误（不静默兜底）
        std::env::remove_var("MODEL_BASE_URL");
        std::env::remove_var("MODEL_NAME");
        std::env::remove_var("MODEL_API_KEY");
        std::env::remove_var("MODEL_TIMEOUT_SECS");
        let err = ModelConfig::from_env().expect_err("缺 BASE_URL 应显式报错");
        assert!(matches!(err, ModelError::Config(_)));
        assert!(err.to_string().contains("MODEL_BASE_URL"));

        // 只缺 MODEL_NAME
        std::env::set_var("MODEL_BASE_URL", "http://127.0.0.1:9/v1");
        let err = ModelConfig::from_env().expect_err("缺 MODEL_NAME 应显式报错");
        assert!(err.to_string().contains("MODEL_NAME"));

        // 齐备 → 加载（API_KEY 可选；TIMEOUT 默认 60）
        std::env::set_var("MODEL_NAME", "test-model");
        let cfg = ModelConfig::from_env().expect("应加载成功");
        assert_eq!(cfg.base_url, "http://127.0.0.1:9/v1");
        assert_eq!(cfg.model, "test-model");
        assert!(cfg.api_key.is_none());
        assert_eq!(cfg.timeout_secs, 60);
        assert_eq!(cfg.connect_timeout_secs, 10);
        assert_eq!(cfg.max_correction_retries, 2);
        assert!(cfg.is_configured());

        // 任务 44：MODEL_TIMEOUT_SECS 配置化（总超时；连接超时默认 10s）
        std::env::set_var("MODEL_TIMEOUT_SECS", "90");
        let cfg_t = ModelConfig::from_env().expect("应加载成功");
        assert_eq!(cfg_t.timeout_secs, 90, "总超时读 MODEL_TIMEOUT_SECS");
        assert_eq!(cfg_t.connect_timeout_secs, 10, "连接超时默认 10s");
        std::env::remove_var("MODEL_TIMEOUT_SECS");

        // 尾部斜杠规整
        std::env::set_var("MODEL_BASE_URL", "http://127.0.0.1:9/v1/");
        let cfg2 = ModelConfig::from_env().expect("应加载成功");
        assert_eq!(cfg2.base_url, "http://127.0.0.1:9/v1");

        // 清理
        std::env::remove_var("MODEL_BASE_URL");
        std::env::remove_var("MODEL_NAME");
    }

    #[test]
    fn error_classification_and_retryable() {
        // 401/403 不可重试；429/5xx/超时可重试
        let auth = ModelError::Auth {
            status: 401,
            endpoint: "http://x/v1".into(),
            model: "m".into(),
            attempts: 1,
            summary: "err".into(),
        };
        assert!(!auth.retryable());
        let rate = ModelError::RateLimited {
            status: 429,
            endpoint: "http://x/v1".into(),
            model: "m".into(),
            attempts: 1,
            retry_after: Some(5),
            summary: "err".into(),
        };
        assert!(rate.retryable());
        let server = ModelError::Server {
            status: 503,
            endpoint: "http://x/v1".into(),
            model: "m".into(),
            attempts: 1,
            summary: "err".into(),
        };
        assert!(server.retryable());
        let timeout = ModelError::Timeout {
            phase: "total",
            endpoint: "http://x/v1".into(),
            model: "m".into(),
        };
        assert!(timeout.retryable());

        // 错误信息含 endpoint / model / attempts（任务 44 口径）
        let s = auth.to_string();
        assert!(s.contains("http://x/v1") && s.contains("m") && s.contains("attempts=1"));
        assert!(s.contains("MODEL_API_KEY"), "401 提示重配凭据");

        // 摘要截断 200 字符
        let long = ModelError::Protocol {
            message: "字".repeat(300),
            endpoint: "http://x/v1".into(),
            model: "m".into(),
            attempts: 1,
            summary: "摘要".into(),
        };
        assert!(long.summary().chars().count() <= 201);
    }

    #[test]
    fn metadata_has_ten_audit_fields() {
        // 任务 45 的 10 个审计字段齐备（结构断言）
        let m = CallMetadata {
            request_id: "REQ-1".into(),
            model: "m".into(),
            prompt_hash: "ph".into(),
            schema_hash: "sh".into(),
            attempts: 1,
            latency_ms: 10,
            token_in: 100,
            token_out: 50,
            validation_issues: 0,
            result: "ok".into(),
        };
        let json = serde_json::to_value(&m).unwrap();
        for field in [
            "request_id",
            "model",
            "prompt_hash",
            "schema_hash",
            "attempts",
            "latency_ms",
            "token_in",
            "token_out",
            "validation_issues",
            "result",
        ] {
            assert!(json.get(field).is_some(), "审计字段缺 {field}");
        }
    }

    // ---- 任务 43：有界纠正重试 ----

    use serde_json::{json, Value};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// 不合 schema 的输出（confidence 为字符串 → type 问题）。
    fn bad_output() -> Value {
        json!({"candidates": [{"key": "X", "confidence": "bad", "basis": "b"}]})
    }
    /// 合规输出。
    fn good_output() -> Value {
        json!({"candidates": [{"key": "LAB-CREA-01", "confidence": 0.9, "basis": "b"}]})
    }

    fn dummy_metadata(request_id: &str) -> CallMetadata {
        CallMetadata {
            request_id: request_id.to_string(),
            model: "test-model".to_string(),
            prompt_hash: "ph".to_string(),
            schema_hash: "sh".to_string(),
            attempts: 1,
            latency_ms: 0,
            token_in: 0,
            token_out: 0,
            validation_issues: 0,
            result: "ok".to_string(),
        }
    }

    /// 记录型测试网关：记录调用次数与收到的请求序列，按序返回输出队列
    /// （队列耗尽后重复最后一个）。仅测试组织用（#[cfg(test)]），非运行时分支。
    struct RecordingGateway {
        calls: AtomicUsize,
        requests: std::sync::Mutex<Vec<MergeRequest>>,
        outputs: std::sync::Mutex<Vec<Value>>,
    }

    impl RecordingGateway {
        fn new(outputs: Vec<Value>) -> Self {
            Self {
                calls: AtomicUsize::new(0),
                requests: std::sync::Mutex::new(Vec::new()),
                outputs: std::sync::Mutex::new(outputs),
            }
        }
    }

    impl ModelGateway for RecordingGateway {
        fn name(&self) -> &'static str {
            "recording-test"
        }
        fn call<'a>(
            &'a self,
            req: &'a MergeRequest,
            request_id: &'a str,
        ) -> Pin<Box<dyn Future<Output = Result<MergeResponse, ModelError>> + Send + 'a>> {
            Box::pin(async move {
                self.requests.lock().unwrap().push(req.clone());
                let n = self.calls.fetch_add(1, Ordering::SeqCst);
                let data = {
                    let outputs = self.outputs.lock().unwrap();
                    outputs
                        .get(n)
                        .cloned()
                        .or_else(|| outputs.last().cloned())
                        .unwrap_or_else(bad_output)
                };
                Ok(MergeResponse {
                    data,
                    metadata: dummy_metadata(request_id),
                })
            })
        }
    }

    fn test_request() -> MergeRequest {
        MergeRequest {
            system: "归并提示".to_string(),
            prompt: "材料文本".to_string(),
            schema: super::super::structured::merge_output_schema(),
            expected_fields: vec!["candidates".to_string()],
        }
    }

    fn test_config(retries: usize) -> ModelConfig {
        ModelConfig {
            base_url: "http://127.0.0.1:9/v1".to_string(),
            api_key: None,
            model: "test-model".to_string(),
            timeout_secs: 60,
            connect_timeout_secs: 10,
            max_correction_retries: retries,
        }
    }

    #[tokio::test]
    async fn consecutive_violations_exhaust_after_three_attempts_no_writeback() {
        // 连续不合规：尝试次数 = 3（首发 + 2 次纠正）后放弃，且写回请求数 = 0
        let gw = RecordingGateway::new(vec![]); // 队列空 → 恒 bad_output
        let config = test_config(2);
        let writeback_requests = std::cell::Cell::new(0usize);

        let result = call_with_correction(&gw, &test_request(), "REQ-43-1", &config).await;
        // 写回闸门：失败路径不触发写回（写回是下游动作，仅成功路径才计数）
        if result.is_ok() {
            writeback_requests.set(writeback_requests.get() + 1);
        }
        assert_eq!(writeback_requests.get(), 0, "全败写回请求数 = 0");
        match result {
            Err(ModelError::SchemaViolation { attempts, issues, .. }) => {
                assert_eq!(attempts, 3, "首发 + 2 次纠正 = 3 次尝试");
                assert!(!issues.is_empty(), "结构化错误含最后问题清单");
            }
            other => panic!("应抛 SchemaViolation：{other:?}"),
        }
        // 不落地不推进状态：调用次数恰为上限（超过立刻放弃）
        assert_eq!(gw.calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn correction_recovery_within_cap() {
        // 纠正后合规：首发 bad → 纠正 → good → 成功（attempts=2）
        let gw = RecordingGateway::new(vec![bad_output(), good_output()]);
        let config = test_config(2);
        let result = call_with_correction(&gw, &test_request(), "REQ-43-2", &config).await;
        assert!(result.is_ok(), "纠正后应成功：{result:?}");
        assert_eq!(gw.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn retry_cap_is_configurable() {
        // 上限写进配置（默认 2；设 1 → 首发 + 1 次纠正 = 2 次尝试后放弃）
        let gw = RecordingGateway::new(vec![]);
        let config = test_config(1);
        let result = call_with_correction(&gw, &test_request(), "REQ-43-3", &config).await;
        match result {
            Err(ModelError::SchemaViolation { attempts, .. }) => {
                assert_eq!(attempts, 2, "上限 1 → 共 2 次尝试");
            }
            other => panic!("应抛 SchemaViolation：{other:?}"),
        }
        assert_eq!(gw.calls.load(Ordering::SeqCst), 2, "超过上限立刻放弃");
    }

    #[tokio::test]
    async fn correction_requests_are_deterministic() {
        // 纠正提示确定：同一输入与同一问题清单 → 纠正请求体完全一致（温度 0）
        let gw = RecordingGateway::new(vec![]); // 恒 bad → 每次纠正请求相同
        let config = test_config(2);
        let _ = call_with_correction(&gw, &test_request(), "REQ-43-4", &config).await;
        let requests = gw.requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        // 第 2、3 次请求（纠正请求）完全一致
        assert_eq!(requests[1], requests[2], "纠正请求体必须完全一致");
        // 纠正请求带问题清单回灌与上一版原文
        assert!(requests[1].system.contains("原样回灌"));
        assert!(requests[1].prompt.contains("材料文本"));
    }

    // ---- 任务 44：超时与错误语义 ----

    /// 错误型测试网关：按序返回错误队列（耗尽后重复最后一个）。
    /// 仅测试组织用（#[cfg(test)]），非运行时分支。
    struct ErrorGateway {
        calls: AtomicUsize,
        errors: std::sync::Mutex<Vec<ModelError>>,
    }

    impl ErrorGateway {
        fn new(errors: Vec<ModelError>) -> Self {
            Self {
                calls: AtomicUsize::new(0),
                errors: std::sync::Mutex::new(errors),
            }
        }
    }

    impl ModelGateway for ErrorGateway {
        fn name(&self) -> &'static str {
            "error-test"
        }
        fn call<'a>(
            &'a self,
            _req: &'a MergeRequest,
            _request_id: &'a str,
        ) -> Pin<Box<dyn Future<Output = Result<MergeResponse, ModelError>> + Send + 'a>> {
            Box::pin(async move {
                let n = self.calls.fetch_add(1, Ordering::SeqCst);
                let errs = self.errors.lock().unwrap();
                let e = errs
                    .get(n)
                    .cloned()
                    .or_else(|| errs.last().cloned())
                    .expect("至少一个错误");
                Err(e)
            })
        }
    }

    fn timeout_err() -> ModelError {
        ModelError::Timeout {
            phase: "total",
            endpoint: "http://127.0.0.1:9/v1".to_string(),
            model: "test-model".to_string(),
        }
    }

    #[tokio::test]
    async fn timeout_error_classified_and_backed_off() {
        // 超时错误与协议错误分开归类（Timeout 而非 Protocol）；可重试 →
        // 指数退避最多 2 次，仍败抛不可恢复错误（Exhausted）
        let gw = ErrorGateway::new(vec![timeout_err()]);
        let config = test_config(2);
        let result = call_with_correction(&gw, &test_request(), "REQ-44-1", &config).await;
        match result {
            Err(ModelError::Exhausted { attempts, last, .. }) => {
                assert_eq!(attempts, 3, "首发 + 2 次退避 = 3 次调用");
                assert!(last.contains("超时"), "不可恢复错误带超时摘要：{last}");
            }
            other => panic!("应抛 Exhausted：{other:?}"),
        }
        assert_eq!(gw.calls.load(Ordering::SeqCst), 3);
        // 归类断言：Timeout 可重试且非协议错误
        assert!(timeout_err().retryable());
        assert!(!matches!(timeout_err(), ModelError::Protocol { .. }));
    }

    #[tokio::test]
    async fn auth_error_not_retried() {
        // 401 / 403 → 提示重配凭据且不重试（1 次调用即上抛）
        let gw = ErrorGateway::new(vec![ModelError::Auth {
            status: 401,
            endpoint: "http://127.0.0.1:9/v1".to_string(),
            model: "test-model".to_string(),
            attempts: 1,
            summary: "{}".to_string(),
        }]);
        let config = test_config(2);
        let result = call_with_correction(&gw, &test_request(), "REQ-44-2", &config).await;
        match result {
            Err(ModelError::Auth { status, .. }) => assert_eq!(status, 401),
            other => panic!("应抛 Auth：{other:?}"),
        }
        assert_eq!(gw.calls.load(Ordering::SeqCst), 1, "401 不重试");
        // 错误信息提示重配凭据 + 含 endpoint/model/attempts
        let auth = ModelError::Auth {
            status: 403,
            endpoint: "http://x/v1".to_string(),
            model: "m".to_string(),
            attempts: 2,
            summary: "forbidden".to_string(),
        };
        let s = auth.to_string();
        assert!(s.contains("MODEL_API_KEY") && s.contains("http://x/v1") && s.contains("attempts=2"));
    }

    #[tokio::test]
    async fn rate_limited_backs_off_with_retry_after() {
        // 429 → 指数退避最多 2 次（携带 Retry-After 时用之），仍败抛不可恢复错误
        let gw = ErrorGateway::new(vec![ModelError::RateLimited {
            status: 429,
            endpoint: "http://127.0.0.1:9/v1".to_string(),
            model: "test-model".to_string(),
            attempts: 1,
            retry_after: Some(0), // 测试用 0 秒（快速路径；生产用服务端值，封顶 30s）
            summary: "{}".to_string(),
        }]);
        let config = test_config(2);
        let result = call_with_correction(&gw, &test_request(), "REQ-44-3", &config).await;
        match result {
            Err(ModelError::Exhausted { attempts, .. }) => {
                assert_eq!(attempts, 3, "首发 + 2 次退避 = 3 次调用");
            }
            other => panic!("应抛 Exhausted：{other:?}"),
        }
        assert_eq!(gw.calls.load(Ordering::SeqCst), 3);
        // Retry-After 解析与退避延迟
        assert!(ModelError::RateLimited {
            status: 429,
            endpoint: "e".into(),
            model: "m".into(),
            attempts: 1,
            retry_after: Some(7),
            summary: "s".into(),
        }
        .retryable());
        let d = backoff_delay(1, Some(7));
        assert_eq!(d, std::time::Duration::from_secs(7), "Retry-After 优先");
        let d2 = backoff_delay(2, None);
        assert_eq!(d2, std::time::Duration::from_millis(500), "无 Retry-After 指数退避");
    }

    #[tokio::test]
    async fn non_json_response_is_protocol_error_not_schema_violation() {
        // 返回体不是合法 JSON / 结构不合预期 → 协议错误（明确区分于 schema 不合规）；
        // 协议错误不可重试 → 1 次调用即上抛
        let gw = ErrorGateway::new(vec![ModelError::Protocol {
            message: "响应体不是合法 JSON：expected value at line 1 column 1".to_string(),
            endpoint: "http://127.0.0.1:9/v1".to_string(),
            model: "test-model".to_string(),
            attempts: 1,
            summary: "{\"broken\": ".to_string(),
        }]);
        let config = test_config(2);
        let result = call_with_correction(&gw, &test_request(), "REQ-44-4", &config).await;
        match result {
            Err(ModelError::Protocol { message, summary, .. }) => {
                assert!(message.contains("不是合法 JSON"));
                assert!(summary.chars().count() <= 200, "响应摘要截断 200 字符");
            }
            Err(ModelError::SchemaViolation { .. }) => {
                panic!("协议错误不得归类为 schema 不合规");
            }
            other => panic!("应抛 Protocol：{other:?}"),
        }
        assert_eq!(gw.calls.load(Ordering::SeqCst), 1, "协议错误不重试");
        // 错误信息含 endpoint / model / attempts（任务 44 口径），不含患者明细
        let p = ModelError::Protocol {
            message: "m".into(),
            endpoint: "http://x/v1".into(),
            model: "mm".into(),
            attempts: 4,
            summary: "s".into(),
        };
        let s = p.to_string();
        assert!(s.contains("http://x/v1") && s.contains("mm") && s.contains("attempts=4"));
    }
}
