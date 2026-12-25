//! OpenAI-compatible 协议兼容性测试（任务 47 · 本地契约替身）。
//!
//! 替身只出现在 tests/：产品代码按真实 HTTP 协议实现（src/ 下无任何测试专用
//! 分支或 mock 开关——`tests/vendor_discipline.rs` 的 grep 测试断言该纪律）。
//!
//! 覆盖协议面：
//! - 带 schema 的结构化请求体（response_format.json_schema + temperature 0）；
//! - `Authorization: Bearer` 鉴权头；
//! - 响应 `choices[0].message.content` 的解析 + `usage` 统计；
//! - 错误体（message / type）解析；
//! - `/v1/models` 契约端点。
//!
//! 兼容用例：替身返回多 choice / 空 content / 非 JSON / 超时 / 429 / 5xx / 400
//! 错误体，各自断言落到对应错误分类。

use std::io::{Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use consult_core::model::gateway::{MergeRequest, ModelConfig, ModelError, ModelGateway};
use consult_core::model::openai_compat::OpenAiCompatGateway;

// ---------------------------------------------------------------- 契约替身

/// 替身场景（单场景队列：重复响应同一场景；多请求测试各自起替身）。
#[derive(Clone)]
enum Scenario {
    /// 正常 OpenAI-compatible 响应（content 为 JSON 字符串；usage 可选）
    Ok { content: String, usage: Option<serde_json::Value> },
    /// 多 choice（取第一个）
    MultiChoice { contents: Vec<String> },
    /// 空 content
    EmptyContent,
    /// 响应体非 JSON
    NonJsonBody(String),
    /// 指定状态码 + 响应体 + 可选 Retry-After
    Status {
        code: u16,
        body: String,
        retry_after: Option<u64>,
    },
    /// 延迟后响应（超时用例：客户端总超时 < 延迟）
    Delay { ms: u64, then: Box<Scenario> },
}

/// 记录到的请求。
#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    path: String,
    authorization: Option<String>,
    body: String,
}

/// 本地 OpenAI-compatible 契约替身（/v1/chat/completions + /v1/models）。
struct StubServer {
    addr: std::net::SocketAddr,
    shutdown: Arc<AtomicBool>,
    handles: Arc<Mutex<Vec<JoinHandle<()>>>>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

impl StubServer {
    fn spawn(scenario: Scenario) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("替身应能绑定端口");
        let addr = listener.local_addr().expect("本地地址");
        let shutdown = Arc::new(AtomicBool::new(false));
        let requests: Arc<Mutex<Vec<RecordedRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let scenario: Arc<Mutex<Scenario>> = Arc::new(Mutex::new(scenario));
        let handles: Arc<Mutex<Vec<JoinHandle<()>>>> = Arc::new(Mutex::new(Vec::new()));

        let (shutdown2, requests2, scenario2, handles2) = (
            Arc::clone(&shutdown),
            Arc::clone(&requests),
            Arc::clone(&scenario),
            Arc::clone(&handles),
        );
        let accept_thread = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if shutdown2.load(Ordering::SeqCst) {
                    break;
                }
                match stream {
                    Ok(stream) => {
                        let requests3 = Arc::clone(&requests2);
                        let scenario3 = Arc::clone(&scenario2);
                        let handles3 = Arc::clone(&handles2);
                        let h = std::thread::spawn(move || {
                            handle_connection(stream, &requests3, &scenario3);
                        });
                        handles3.lock().unwrap().push(h);
                    }
                    Err(_) => break,
                }
            }
        });
        handles.lock().unwrap().push(accept_thread);

        Self {
            addr,
            shutdown,
            handles,
            requests,
        }
    }

    fn base_url(&self) -> String {
        format!("http://{}/v1", self.addr)
    }

    fn recorded(&self) -> Vec<RecordedRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for StubServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // 连接唤醒 accept 循环退出；handler 线程自然结束
        let _ = TcpStream::connect(self.addr);
        for h in self.handles.lock().unwrap().drain(..) {
            let _ = h.join();
        }
    }
}

fn handle_connection(
    mut stream: TcpStream,
    requests: &Mutex<Vec<RecordedRequest>>,
    scenario: &Mutex<Scenario>,
) {
    use std::io::Read;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    // 读到 headers 结束（\r\n\r\n）
    let header_end = loop {
        match stream.read(&mut chunk) {
            Ok(0) => break None,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = find_subsequence(&buf, b"\r\n\r\n") {
                    break Some(pos + 4);
                }
                if buf.len() > 65536 {
                    break None;
                }
            }
            Err(_) => break None,
        }
    };
    let Some(hend) = header_end else { return };
    let header_text = String::from_utf8_lossy(&buf[..hend]).to_string();
    let mut body = buf[hend..].to_vec();

    let mut lines = header_text.lines();
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();

    let mut content_length = 0usize;
    let mut authorization = None;
    for line in lines {
        let lower = line.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("content-length:") {
            content_length = v.trim().parse().unwrap_or(0);
        } else if lower.starts_with("authorization:") {
            // 值保留原大小写（Bearer 前缀口径）
            authorization = Some(line["authorization:".len()..].trim().to_string());
        }
    }
    while body.len() < content_length {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    let body_str = String::from_utf8_lossy(&body).to_string();

    requests.lock().unwrap().push(RecordedRequest {
        method: method.clone(),
        path: path.clone(),
        authorization,
        body: body_str,
    });

    // /v1/models 契约端点
    if path.ends_with("/models") {
        let resp = r#"{"data": [{"id": "test-model", "object": "model"}]}"#;
        let _ = write_response(&mut stream, 200, "OK", resp, None);
        return;
    }
    if !path.ends_with("/chat/completions") {
        let _ = write_response(&mut stream, 404, "Not Found", "{}", None);
        return;
    }

    let sc = scenario.lock().unwrap().clone();
    dispatch_scenario(&mut stream, sc);
}

fn dispatch_scenario(stream: &mut TcpStream, scenario: Scenario) {
    match scenario {
        Scenario::Delay { ms, then } => {
            std::thread::sleep(Duration::from_millis(ms));
            dispatch_scenario(stream, *then);
        }
        Scenario::Ok { content, usage } => {
            let body = serde_json::json!({
                "id": "chatcmpl-stub",
                "object": "chat.completion",
                "model": "test-model",
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": content},
                    "finish_reason": "stop"
                }],
                "usage": usage.unwrap_or_else(|| serde_json::json!({
                    "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15
                }))
            });
            let _ = write_response(stream, 200, "OK", &body.to_string(), None);
        }
        Scenario::MultiChoice { contents } => {
            let choices: Vec<serde_json::Value> = contents
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    serde_json::json!({
                        "index": i,
                        "message": {"role": "assistant", "content": c},
                        "finish_reason": "stop"
                    })
                })
                .collect();
            let body = serde_json::json!({
                "id": "chatcmpl-stub", "object": "chat.completion", "model": "test-model",
                "choices": choices,
                "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
            });
            let _ = write_response(stream, 200, "OK", &body.to_string(), None);
        }
        Scenario::EmptyContent => {
            let body = serde_json::json!({
                "id": "chatcmpl-stub", "object": "chat.completion", "model": "test-model",
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": ""},
                    "finish_reason": "stop"
                }],
                "usage": {"prompt_tokens": 10, "completion_tokens": 0, "total_tokens": 10}
            });
            let _ = write_response(stream, 200, "OK", &body.to_string(), None);
        }
        Scenario::NonJsonBody(text) => {
            let _ = write_response(stream, 200, "OK", &text, None);
        }
        Scenario::Status { code, body, retry_after } => {
            let reason = match code {
                400 => "Bad Request",
                401 => "Unauthorized",
                403 => "Forbidden",
                429 => "Too Many Requests",
                500 => "Internal Server Error",
                503 => "Service Unavailable",
                _ => "Error",
            };
            let _ = write_response(stream, code, reason, &body, retry_after);
        }
    }
}

fn write_response(
    stream: &mut TcpStream,
    code: u16,
    reason: &str,
    body: &str,
    retry_after: Option<u64>,
) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(secs) = retry_after {
        head.push_str(&format!("Retry-After: {secs}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    stream.flush()
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

// ---------------------------------------------------------------- 测试夹具

/// env 串行锁（多个测试共用 MODEL_* 环境变量——构造期串行避免竞态）。
fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

struct GatewayFixture {
    gateway: OpenAiCompatGateway,
    config: ModelConfig,
}

/// 启动替身 + 构造指向它的网关（env 串行；超时与重试上限可配）。
fn setup_stub(
    scenario: Scenario,
    timeout_secs: Option<u64>,
    max_correction_retries: Option<usize>,
) -> (StubServer, GatewayFixture) {
    let _guard = env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let stub = StubServer::spawn(scenario);
    std::env::set_var("MODEL_BASE_URL", stub.base_url());
    std::env::set_var("MODEL_NAME", "test-model");
    std::env::set_var("MODEL_API_KEY", "stub-key");
    match timeout_secs {
        Some(t) => std::env::set_var("MODEL_TIMEOUT_SECS", t.to_string()),
        None => std::env::remove_var("MODEL_TIMEOUT_SECS"),
    }
    match max_correction_retries {
        Some(n) => std::env::set_var("MODEL_MAX_CORRECTION_RETRIES", n.to_string()),
        None => std::env::remove_var("MODEL_MAX_CORRECTION_RETRIES"),
    }
    let config = ModelConfig::from_env().expect("配置应加载");
    let gateway = OpenAiCompatGateway::new(config.clone()).expect("网关应构造");
    (stub, GatewayFixture { gateway, config })
}

fn merge_request() -> MergeRequest {
    MergeRequest {
        system: "归并提示".to_string(),
        prompt: "材料文本".to_string(),
        schema: serde_json::json!({
            "type": "object",
            "required": ["candidates"],
            "properties": { "candidates": { "type": "array" } }
        }),
        expected_fields: vec!["candidates".to_string()],
    }
}

// ---------------------------------------------------------------- 兼容用例

#[tokio::test]
async fn structured_request_body_auth_and_usage() {
    // 协议面：带 schema 的结构化请求体 + Bearer 鉴权头 + choices[0].message.content
    // 解析 + usage 统计
    let (stub, fx) = setup_stub(
        Scenario::Ok {
            content: "{\"candidates\": []}".to_string(),
            usage: Some(serde_json::json!({
                "prompt_tokens": 42, "completion_tokens": 7, "total_tokens": 49
            })),
        },
        None,
        None,
    );
    let resp = consult_core::model::gateway::call_with_correction(
        &fx.gateway,
        &merge_request(),
        "REQ-47-1",
        &fx.config,
    )
    .await
    .expect("应成功");

    // 响应解析 + usage 统计
    assert_eq!(resp.data, serde_json::json!({"candidates": []}));
    assert_eq!(resp.metadata.token_in, 42);
    assert_eq!(resp.metadata.token_out, 7);
    assert_eq!(resp.metadata.model, "test-model");

    // 请求面断言
    let reqs = stub.recorded();
    assert_eq!(reqs.len(), 1);
    let r = &reqs[0];
    assert_eq!(r.method, "POST");
    assert!(r.path.ends_with("/v1/chat/completions"), "path: {}", r.path);
    assert_eq!(r.authorization.as_deref(), Some("Bearer stub-key"), "鉴权头");
    // 请求体：结构化 schema + temperature 0 + model
    let body: serde_json::Value = serde_json::from_str(&r.body).expect("请求体 JSON");
    assert_eq!(body["model"], serde_json::json!("test-model"));
    assert_eq!(body["temperature"], serde_json::json!(0.0));
    assert_eq!(body["response_format"]["type"], serde_json::json!("json_schema"));
    assert!(body["response_format"]["json_schema"]["schema"].is_object());
    assert_eq!(
        body["response_format"]["json_schema"]["schema"]["required"],
        serde_json::json!(["candidates"])
    );
}

#[tokio::test]
async fn models_endpoint_contract() {
    // /v1/models 契约端点（替身提供；产品代码按真实协议实现）
    let (stub, _fx) = setup_stub(Scenario::Ok { content: "{}".to_string(), usage: None }, None, None);
    let client = reqwest::Client::new();
    let resp = client
        .get(format!("{}/models", stub.base_url()))
        .send()
        .await
        .expect("请求应成功");
    assert_eq!(resp.status().as_u16(), 200);
    let body: serde_json::Value = resp.json().await.expect("JSON");
    assert!(body["data"].is_array());
    assert_eq!(body["data"][0]["id"], serde_json::json!("test-model"));
}

#[tokio::test]
async fn multi_choice_takes_first() {
    // 替身返回多 choice → 取 choices[0]
    let (_stub, fx) = setup_stub(
        Scenario::MultiChoice {
            contents: vec![
                "{\"candidates\": [1]}".to_string(),
                "{\"candidates\": [2]}".to_string(),
            ],
        },
        None,
        None,
    );
    let resp = consult_core::model::gateway::call_with_correction(
        &fx.gateway,
        &merge_request(),
        "REQ-47-2",
        &fx.config,
    )
    .await
    .expect("应成功");
    assert_eq!(resp.data, serde_json::json!({"candidates": [1]}));
}

#[tokio::test]
async fn empty_content_is_protocol_error() {
    // 空 content → 协议错误（content 不是合法 JSON）
    let (_stub, fx) = setup_stub(Scenario::EmptyContent, None, None);
    let err = consult_core::model::gateway::call_with_correction(
        &fx.gateway,
        &merge_request(),
        "REQ-47-3",
        &fx.config,
    )
    .await
    .expect_err("应报协议错误");
    assert!(matches!(err, ModelError::Protocol { .. }), "{err:?}");
    assert!(err.to_string().contains("不是合法 JSON"));
}

#[tokio::test]
async fn non_json_response_is_protocol_error() {
    // 响应体非 JSON → 协议错误（明确区分于 schema 不合规）
    let (_stub, fx) = setup_stub(
        Scenario::NonJsonBody("<html>gateway error</html>".to_string()),
        None,
        None,
    );
    let err = consult_core::model::gateway::call_with_correction(
        &fx.gateway,
        &merge_request(),
        "REQ-47-4",
        &fx.config,
    )
    .await
    .expect_err("应报协议错误");
    assert!(matches!(err, ModelError::Protocol { .. }), "{err:?}");
    assert!(err.to_string().contains("不是合法 JSON"));
}

#[tokio::test]
async fn timeout_maps_to_timeout_class() {
    // 超时：客户端总超时 1s < 替身延迟 1.5s → Timeout（与协议错误分开归类）；
    // 重试上限设 0 → 单次调用即抛（加速测试）
    let (_stub, fx) = setup_stub(
        Scenario::Delay {
            ms: 1500,
            then: Box::new(Scenario::Ok {
                content: "{}".to_string(),
                usage: None,
            }),
        },
        Some(1),
        Some(0),
    );
    let err = consult_core::model::gateway::call_with_correction(
        &fx.gateway,
        &merge_request(),
        "REQ-47-5",
        &fx.config,
    )
    .await
    .expect_err("应报超时");
    // 超时 → 可重试类；重试上限 0 → 耗尽抛 Exhausted（last 含超时摘要），
    // 或单次调用路径直接 Timeout——两者都归类超时（与协议错误分开）
    // 超时与协议错误分开归类
    assert!(!matches!(err, ModelError::Protocol { .. }));
    match err {
        ModelError::Timeout { phase, .. } => assert_eq!(phase, "total"),
        ModelError::Exhausted { last, .. } => {
            assert!(last.contains("超时"), "耗尽错误带超时摘要：{last}");
        }
        other => panic!("应归类超时：{other:?}"),
    }
}

#[tokio::test]
async fn rate_429_with_retry_after_and_error_body() {
    // 429 + Retry-After + 错误体（message/type）→ RateLimited（携带 retry_after + 摘要）
    let (_stub, fx) = setup_stub(
        Scenario::Status {
            code: 429,
            body: r#"{"error": {"message": "slow down", "type": "rate_limit_error"}}"#.to_string(),
            retry_after: Some(3),
        },
        None,
        None,
    );
    let err = fx
        .gateway
        .call(&merge_request(), "REQ-47-6")
        .await
        .expect_err("应报限流");
    match err {
        ModelError::RateLimited { status, retry_after, summary, .. } => {
            assert_eq!(status, 429);
            assert_eq!(retry_after, Some(3), "Retry-After 解析");
            assert!(summary.contains("slow down"), "错误体 message 入摘要：{summary}");
        }
        other => panic!("应归类限流：{other:?}"),
    }
}

#[tokio::test]
async fn server_5xx_maps_to_server_class() {
    // 5xx → Server（指数退避由编排承接；单次调用直接归类）
    let (_stub, fx) = setup_stub(
        Scenario::Status {
            code: 503,
            body: r#"{"error": {"message": "unavailable", "type": "server_error"}}"#.to_string(),
            retry_after: None,
        },
        None,
        None,
    );
    let err = fx
        .gateway
        .call(&merge_request(), "REQ-47-7")
        .await
        .expect_err("应报服务端错误");
    match err {
        ModelError::Server { status, summary, .. } => {
            assert_eq!(status, 503);
            assert!(summary.contains("unavailable"));
        }
        other => panic!("应归类服务端错误：{other:?}"),
    }
}

#[tokio::test]
async fn error_400_body_message_type_parsed() {
    // 400 错误体（message / type）→ 协议错误带错误体解析（任务 47 契约面）
    let (_stub, fx) = setup_stub(
        Scenario::Status {
            code: 400,
            body: r#"{"error": {"message": "invalid schema", "type": "invalid_request_error"}}"#
                .to_string(),
            retry_after: None,
        },
        None,
        None,
    );
    let err = fx
        .gateway
        .call(&merge_request(), "REQ-47-8")
        .await
        .expect_err("应报协议错误");
    match err {
        ModelError::Protocol { message, .. } => {
            assert!(message.contains("invalid_request_error"), "type 解析：{message}");
            assert!(message.contains("invalid schema"), "message 解析：{message}");
        }
        other => panic!("应归类协议错误：{other:?}"),
    }
}

#[tokio::test]
async fn auth_401_maps_to_auth_class_no_retry() {
    // 401 → Auth（提示重配凭据；编排不重试——1 次调用即上抛）
    let (_stub, fx) = setup_stub(
        Scenario::Status {
            code: 401,
            body: r#"{"error": {"message": "bad key", "type": "authentication_error"}}"#.to_string(),
            retry_after: None,
        },
        None,
        None,
    );
    let err = consult_core::model::gateway::call_with_correction(
        &fx.gateway,
        &merge_request(),
        "REQ-47-9",
        &fx.config,
    )
    .await
    .expect_err("应报鉴权错误");
    match err {
        ModelError::Auth { status, summary, .. } => {
            assert_eq!(status, 401);
            assert!(summary.contains("bad key"));
        }
        other => panic!("应归类鉴权错误：{other:?}"),
    }
}
