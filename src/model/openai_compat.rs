//! OpenAI-compatible HTTP 协议实现（任务 12）。
//!
//! `POST {base_url}/chat/completions` + `Authorization: Bearer`，请求体带结构化
//! schema（`response_format.json_schema`）。响应解析取 `choices[0].message.content`
//! 并解析为 JSON；**解析失败归类为协议错误**（与 schema 不合规分开处理）。
//!
//! 错误归类（任务 44 口径）：
//! - 连接 / 总超时 → [`ModelError::Timeout`]（与协议错误分开归类）；
//! - 401 / 403 → [`ModelError::Auth`]（提示重配凭据，**不重试**）；
//! - 429 → [`ModelError::RateLimited`]（携带 Retry-After，指数退避最多 2 次）；
//! - 5xx → [`ModelError::Server`]（指数退避最多 2 次，仍败抛不可恢复错误）；
//! - 返回体不是合法 JSON / 结构不是预期形状 → [`ModelError::Protocol`]。
//!
//! 错误信息含 endpoint / model / attempts / 状态码 / 响应摘要（截断 200 字符），
//! **不含患者可识别明细**。

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::gateway::{CallMetadata, MergeRequest, MergeResponse, ModelError, ModelConfig, ModelGateway};

/// 构造请求体（纯函数，可测）：model + messages + temperature 0 + 结构化 schema。
pub fn build_request_body(config: &ModelConfig, req: &MergeRequest) -> Value {
    json!({
        "model": config.model,
        "messages": [
            {"role": "system", "content": req.system},
            {"role": "user", "content": req.prompt},
        ],
        "temperature": 0.0,
        "response_format": {
            "type": "json_schema",
            "json_schema": {
                "name": "consult_merge",
                "strict": true,
                "schema": req.schema,
            },
        },
    })
}

/// 附鉴权头（纯函数，可测）：`Authorization: Bearer {key}`；无凭据时不加头。
pub fn apply_auth(
    request: reqwest::RequestBuilder,
    api_key: Option<&str>,
) -> reqwest::RequestBuilder {
    match api_key.filter(|k| !k.trim().is_empty()) {
        Some(key) => request.bearer_auth(key),
        None => request,
    }
}

/// SHA-256 十六进制（转发 gateway 的中性工具；避免跨层重复实现）。
pub use super::gateway::sha256_hex;

/// 从响应 JSON 提取 `choices[0].message.content`（结构不合预期 → 协议错误）。
fn extract_content(body: &Value, endpoint: &str, model: &str, attempts: usize, raw: &str) -> Result<Value, ModelError> {
    let content = body
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .and_then(|c| c.as_str())
        .ok_or_else(|| ModelError::Protocol {
            message: "响应结构不合预期（缺 choices[0].message.content）".to_string(),
            endpoint: endpoint.to_string(),
            model: model.to_string(),
            attempts,
            summary: clip(raw),
        })?;
    serde_json::from_str(content).map_err(|e| ModelError::Protocol {
        message: format!("content 不是合法 JSON：{e}"),
        endpoint: endpoint.to_string(),
        model: model.to_string(),
        attempts,
        summary: clip(content),
    })
}

/// 响应摘要截断（200 字符；不含患者可识别明细的脱敏在 audit 层，任务 45）。
fn clip(s: &str) -> String {
    let one_line = s.replace('\n', " ").replace('\r', " ");
    if one_line.chars().count() <= 200 {
        one_line
    } else {
        let cut: String = one_line.chars().take(200).collect();
        format!("{cut}…")
    }
}

/// 从错误响应体提取 message / type（OpenAI-compatible 错误体；任务 47 契约面）。
fn error_body_message(text: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        let msg = v
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
            .unwrap_or("");
        let typ = v
            .get("error")
            .and_then(|e| e.get("type"))
            .and_then(|t| t.as_str())
            .unwrap_or("");
        if !msg.is_empty() || !typ.is_empty() {
            return format!("type={typ} message={msg}");
        }
    }
    clip(text)
}

/// 解析 Retry-After 头（秒；缺失 / 非法 → None）。
fn parse_retry_after(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

/// OpenAI-compatible 网关实现。
pub struct OpenAiCompatGateway {
    config: ModelConfig,
    client: reqwest::Client,
}

impl OpenAiCompatGateway {
    /// 构造（reqwest client 带连接 / 总超时）。
    pub fn new(config: ModelConfig) -> Result<Self, ModelError> {
        if !config.is_configured() {
            return Err(ModelError::Config(
                "MODEL_BASE_URL / MODEL_NAME 未配置".to_string(),
            ));
        }
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(config.connect_timeout_secs))
            .timeout(Duration::from_secs(config.timeout_secs))
            .build()
            .map_err(|e| ModelError::Config(format!("构造 HTTP 客户端失败：{e}")))?;
        Ok(Self { config, client })
    }

    /// 配置引用（测试与降级判定用）。
    pub fn config(&self) -> &ModelConfig {
        &self.config
    }
}

impl ModelGateway for OpenAiCompatGateway {
    fn name(&self) -> &'static str {
        "openai-compatible"
    }

    fn call<'a>(
        &'a self,
        req: &'a MergeRequest,
        request_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<MergeResponse, ModelError>> + Send + 'a>> {
        Box::pin(async move {
            let start = Instant::now();
            let endpoint = format!("{}/chat/completions", self.config.base_url);
            let body = build_request_body(&self.config, req);
            let prompt_hash = sha256_hex(&format!("{}\u{1}{}", req.system, req.prompt));
            let schema_hash = sha256_hex(&req.schema.to_string());

            let request = self.client.post(&endpoint).json(&body);
            let request = apply_auth(request, self.config.api_key.as_deref());

            let response = request.send().await.map_err(|e| {
                // 传输层错误：超时单独归类（任务 44），其余归协议错误
                if e.is_timeout() {
                    ModelError::Timeout {
                        phase: "total",
                        endpoint: endpoint.clone(),
                        model: self.config.model.clone(),
                    }
                } else if e.is_connect() {
                    ModelError::Timeout {
                        phase: "connect",
                        endpoint: endpoint.clone(),
                        model: self.config.model.clone(),
                    }
                } else {
                    ModelError::Protocol {
                        message: format!("传输层错误：{e}"),
                        endpoint: endpoint.clone(),
                        model: self.config.model.clone(),
                        attempts: 1,
                        summary: clip(&e.to_string()),
                    }
                }
            })?;

            let status = response.status().as_u16();
            // 先取 Retry-After（headers 借用），再消费 response（text 取所有权）
            let retry_after = parse_retry_after(response.headers());
            let text = response.text().await.map_err(|e| ModelError::Protocol {
                message: format!("读取响应体失败：{e}"),
                endpoint: endpoint.clone(),
                model: self.config.model.clone(),
                attempts: 1,
                summary: clip(&e.to_string()),
            })?;

            // 错误归类（任务 44）
            if status == 401 || status == 403 {
                return Err(ModelError::Auth {
                    status,
                    endpoint: endpoint.clone(),
                    model: self.config.model.clone(),
                    attempts: 1,
                    summary: clip(&text),
                });
            }
            if status == 429 {
                return Err(ModelError::RateLimited {
                    status,
                    endpoint: endpoint.clone(),
                    model: self.config.model.clone(),
                    attempts: 1,
                    retry_after,
                    summary: clip(&text),
                });
            }
            if status >= 500 {
                return Err(ModelError::Server {
                    status,
                    endpoint: endpoint.clone(),
                    model: self.config.model.clone(),
                    attempts: 1,
                    summary: clip(&text),
                });
            }
            if !(200..300).contains(&status) {
                // 其他 4xx → 协议错误（带错误体 message/type，任务 47 契约面）
                return Err(ModelError::Protocol {
                    message: format!("HTTP {status}：{}", error_body_message(&text)),
                    endpoint: endpoint.clone(),
                    model: self.config.model.clone(),
                    attempts: 1,
                    summary: clip(&text),
                });
            }

            // 2xx：解析 choices[0].message.content（结构不合 → 协议错误）
            let body_json: Value = serde_json::from_str(&text).map_err(|e| ModelError::Protocol {
                message: format!("响应体不是合法 JSON：{e}"),
                endpoint: endpoint.clone(),
                model: self.config.model.clone(),
                attempts: 1,
                summary: clip(&text),
            })?;
            let data = extract_content(&body_json, &endpoint, &self.config.model, 1, &text)?;

            // usage 统计（缺失时 0；任务 45 审计字段）
            let (token_in, token_out) = body_json
                .get("usage")
                .map(|u| {
                    (
                        u.get("prompt_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                        u.get("completion_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                    )
                })
                .unwrap_or((0, 0));

            let metadata = CallMetadata {
                request_id: request_id.to_string(),
                model: self.config.model.clone(),
                prompt_hash,
                schema_hash,
                attempts: 1,
                latency_ms: start.elapsed().as_millis(),
                token_in,
                token_out,
                validation_issues: 0, // schema 强制在 structured 层（任务 42）
                result: "ok".to_string(),
            };
            Ok(MergeResponse { data, metadata })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ModelConfig {
        ModelConfig {
            base_url: "http://127.0.0.1:9/v1".to_string(),
            api_key: Some("test-key".to_string()),
            model: "test-model".to_string(),
            timeout_secs: 60,
            connect_timeout_secs: 10,
            max_correction_retries: 2,
        }
    }

    #[test]
    fn request_body_structure_and_schema() {
        // 请求体结构：model + messages + temperature 0 + response_format.json_schema
        let req = MergeRequest {
            system: "sys".to_string(),
            prompt: "usr".to_string(),
            schema: json!({"type": "object", "required": ["candidates"]}),
            expected_fields: vec!["candidates".to_string()],
        };
        let body = build_request_body(&config(), &req);
        assert_eq!(body["model"], json!("test-model"));
        assert_eq!(body["temperature"], json!(0.0), "温度固定 0");
        assert_eq!(body["messages"][0]["role"], json!("system"));
        assert_eq!(body["messages"][0]["content"], json!("sys"));
        assert_eq!(body["messages"][1]["role"], json!("user"));
        assert_eq!(body["messages"][1]["content"], json!("usr"));
        assert_eq!(body["response_format"]["type"], json!("json_schema"));
        assert_eq!(body["response_format"]["json_schema"]["strict"], json!(true));
        assert_eq!(
            body["response_format"]["json_schema"]["schema"],
            req.schema,
            "请求体带结构化 schema"
        );
    }

    #[test]
    fn auth_header_applied_only_when_key_present() {
        // 鉴权头：有凭据 → Bearer；无凭据 → 不加头（本地替身可无凭据）
        let client = reqwest::Client::new();
        let with_key = apply_auth(client.post("http://127.0.0.1:9/x"), Some("k"));
        let built = with_key.build().unwrap();
        assert_eq!(
            built.headers().get("authorization").map(|v| v.to_str().unwrap()),
            Some("Bearer k")
        );

        let no_key = apply_auth(client.post("http://127.0.0.1:9/x"), None);
        let built2 = no_key.build().unwrap();
        assert!(built2.headers().get("authorization").is_none());

        // 空白凭据视为无凭据
        let blank = apply_auth(client.post("http://127.0.0.1:9/x"), Some("  "));
        let built3 = blank.build().unwrap();
        assert!(built3.headers().get("authorization").is_none());
    }

    #[test]
    fn extract_content_parses_or_classifies_protocol_error() {
        let cfg = config();
        // 正常：choices[0].message.content 为 JSON 字符串
        let ok = json!({"choices": [{"message": {"content": "{\"a\": 1}"}}]});
        let v = extract_content(&ok, "http://x", "m", 1, "").expect("应解析");
        assert_eq!(v["a"], json!(1));

        // 结构不合预期（缺 choices）→ 协议错误
        let bad_shape = json!({"foo": 1});
        let e = extract_content(&bad_shape, "http://x", "m", 1, r#"{"foo":1}"#)
            .expect_err("应报协议错误");
        assert!(matches!(e, ModelError::Protocol { .. }));
        assert!(e.to_string().contains("choices[0].message.content"));

        // content 非合法 JSON → 协议错误（与 schema 不合规分开）
        let bad_json = json!({"choices": [{"message": {"content": "not-json"}}]});
        let e2 = extract_content(&bad_json, "http://x", "m", 1, "not-json")
            .expect_err("应报协议错误");
        assert!(matches!(e2, ModelError::Protocol { .. }));
        assert!(e2.to_string().contains("不是合法 JSON"));
        let _ = cfg;
    }

    #[test]
    fn error_body_message_extracts_type_and_message() {
        let body = r#"{"error": {"message": "rate limited", "type": "rate_limit_error"}}"#;
        let m = error_body_message(body);
        assert!(m.contains("rate_limit_error"));
        assert!(m.contains("rate limited"));
        // 非 JSON → 截断摘要
        let m2 = error_body_message("plain text error");
        assert!(m2.contains("plain text error"));
    }

    #[test]
    fn sha256_hex_stable() {
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(sha256_hex("abc"), sha256_hex("abc"), "同输入同 hash（可复现）");
        assert_ne!(sha256_hex("abc"), sha256_hex("abd"));
    }

    #[test]
    fn gateway_requires_config() {
        // 未配置 → 显式错误（不静默兜底）
        let mut cfg = config();
        cfg.base_url = String::new();
        assert!(OpenAiCompatGateway::new(cfg).is_err());
    }
}
