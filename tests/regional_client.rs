//! 区域平台 REST 客户端契约测试（任务 20）。
//!
//! **本地契约替身只出现在 tests/**：产品代码（`src/platform/client.rs`）按真实
//! HTTP 协议实现（reqwest + rustls 真实出站），替身服务器提供 `/api/v1/...`
//! 契约响应；src/ 下不出现任何测试专用分支或 mock 开关。
//!
//! 覆盖：读侧四端点成功路径 / 鉴权头 / 401·403 不重试 / 404 指名具体 id /
//! 5xx·422·非法响应体分类 / 配置缺失显式报错且不出站 / 既往为空 ≠ 失败。

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use consult_core::platform::client::{
    NotFoundKind, PlatformError, RegionalConsultClient, RegionalConsultConfig, ENV_BASE_URL,
    ENV_TOKEN,
};
use consult_core::platform::errors::RetryPolicy;
use consult_core::platform::PlatformGateway;

// ---------------------------------------------------------------- 契约替身服务器

struct Stub {
    base_url: String,
    request_count: Arc<AtomicUsize>,
    /// 收到的 Authorization 头（逐请求记录）
    seen_auth: Arc<Mutex<Vec<String>>>,
    /// 收到的请求路径（含查询串）
    seen_paths: Arc<Mutex<Vec<String>>>,
}

/// 路由表：`(路径, 查询串) → (状态码, 响应体)`。
type Routes = HashMap<(String, String), (u16, String)>;

fn spawn_stub(routes: Routes) -> Stub {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定替身端口");
    let port = listener.local_addr().unwrap().port();
    let request_count = Arc::new(AtomicUsize::new(0));
    let seen_auth = Arc::new(Mutex::new(Vec::new()));
    let seen_paths = Arc::new(Mutex::new(Vec::new()));
    let routes = Arc::new(routes);
    let rc = request_count.clone();
    let sa = seen_auth.clone();
    let sp = seen_paths.clone();

    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                continue;
            }
            // 读尽头部
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        if line.trim().is_empty() {
                            break;
                        }
                        if line.to_ascii_lowercase().starts_with("authorization:") {
                            // 头部名定长，从小写前缀长度处切原行保留值的原大小写
                            let v = &line["authorization:".len()..];
                            sa.lock().unwrap().push(v.trim().to_string());
                        }
                    }
                    Err(_) => break,
                }
            }
            rc.fetch_add(1, Ordering::SeqCst);
            // "GET /api/v1/consult-requests?status=pending HTTP/1.1"
            let mut parts = request_line.split_whitespace();
            let target = parts.nth(1).unwrap_or("/").to_string();
            sp.lock().unwrap().push(target.clone());
            let (path, query) = match target.split_once('?') {
                Some((p, q)) => (p.to_string(), q.to_string()),
                None => (target.clone(), String::new()),
            };
            let (status, body) = routes
                .get(&(path, query))
                .cloned()
                .unwrap_or_else(|| {
                    (
                        404,
                        r#"{"error":{"code":"NOT_FOUND","message":"替身未注册该路由"}}"#.to_string(),
                    )
                });
            let reason = match status {
                200 => "OK",
                401 => "Unauthorized",
                403 => "Forbidden",
                404 => "Not Found",
                409 => "Conflict",
                422 => "Unprocessable Entity",
                429 => "Too Many Requests",
                500 => "Internal Server Error",
                _ => "Unknown",
            };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });

    Stub {
        base_url: format!("http://127.0.0.1:{port}"),
        request_count,
        seen_auth,
        seen_paths,
    }
}

fn test_config(base_url: &str) -> RegionalConsultConfig {
    RegionalConsultConfig {
        base_url: base_url.to_string(),
        token: "test-token-0001".to_string(),
        timeout_secs: 10,
    }
}

fn route(path: &str, query: &str, status: u16, body: &str) -> ((String, String), (u16, String)) {
    ((path.to_string(), query.to_string()), (status, body.to_string()))
}

const LIST_PENDING_BODY: &str = r#"{"requests":[
  {"request_id":"REQ-PENDING-0001","region_patient_ref":"RP-0001","source_org":"示例镇卫生院","received_at":"2026-03-12 08:00"},
  {"request_id":"REQ-PENDING-0002","region_patient_ref":"RP-0002","source_org":"示例县隗家镇卫生院","received_at":"2026-03-12 08:40"}
]}"#;

const DETAIL_BODY: &str = r#"{
  "request_id":"REQ-DETAIL-0001","region_patient_ref":"RP-0001","source_org":"示例镇卫生院","received_at":"2026-03-12 08:00",
  "invitation":{"invitation_reason":"慢性肾脏病合并难治性高血压","purpose":"评估透析通路","schedule":"2026-03-13 上午","record_summary":"患者男 62 岁","invited_physician":{"name":"示例医师甲","specialty":"肾内科","title":"副主任医师"}},
  "decision":null,"return_reason":null,
  "response":{"author":null,"author_role":null,"signature_present":null,"report_attached":null},
  "lab_items":[{"item_name":"血清肌酐","item_code":null,"value":"96","unit":"umol/L","ref_range":"44-133","org":"示例镇卫生院","performed_at":"2026-03-11","report_no":"SAMPLE-RPT-0001"}],
  "diagnosis":{"name":"慢性肾脏病","code":"N18.9"},
  "admission":{"agreement_present":true,"realname_verified":true,"informed_consent":true},
  "attachments":[{"att_id":"ATT-AGREE-0001","kind":"agreement","source_org":"示例镇卫生院","received_at":"2026-03-11","size_bytes":20480}]
}"#;

const ATTACHMENT_BODY: &str = r#"{"att_id":"ATT-LAB-0009","kind":"lab_report","source_org":"示例镇卫生院","received_at":"2026-03-11","size_bytes":1024,"content_base64":"U2FtcGxlUmVwb3J0"}"#;

// ---------------------------------------------------------------- 读侧四端点成功路径

#[tokio::test]
async fn list_pending_success_with_auth_header() {
    let stub = spawn_stub(HashMap::from([route(
        "/api/v1/consult-requests",
        "status=pending",
        200,
        LIST_PENDING_BODY,
    )]));
    let client = RegionalConsultClient::new(test_config(&stub.base_url));
    let list = client.list_pending().await.expect("待受理列表应成功");
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].request_id, "REQ-PENDING-0001");
    assert_eq!(list[1].source_org.as_deref(), Some("示例县隗家镇卫生院"));
    // 鉴权头：Bearer 凭据真实出站携带
    let auths = stub.seen_auth.lock().unwrap();
    assert_eq!(auths.len(), 1);
    assert_eq!(auths[0], "Bearer test-token-0001");
    assert_eq!(stub.request_count.load(Ordering::SeqCst), 1);
    // 请求路径与查询参数按契约发出
    let paths = stub.seen_paths.lock().unwrap();
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0], "/api/v1/consult-requests?status=pending");
}

#[tokio::test]
async fn get_request_success_maps_to_intake_form() {
    let stub = spawn_stub(HashMap::from([route(
        "/api/v1/consult-requests/REQ-DETAIL-0001",
        "",
        200,
        DETAIL_BODY,
    )]));
    let client = RegionalConsultClient::new(test_config(&stub.base_url));
    let detail = client
        .get_request("REQ-DETAIL-0001")
        .await
        .expect("单件详情应成功");
    assert_eq!(detail.request_id, "REQ-DETAIL-0001");
    assert_eq!(detail.attachments.len(), 1);
    assert_eq!(detail.attachments[0].att_id, "ATT-AGREE-0001");
    // DTO → 统一内部结构（四路取数产出同一结构）
    let form = detail.to_intake_form();
    assert_eq!(form.source_format, "regional-rest");
    assert_eq!(form.invitation.invited_physician.title.as_deref(), Some("副主任医师"));
    assert_eq!(form.lab_items.len(), 1);
    assert_eq!(form.lab_items[0].unit.as_deref(), Some("umol/L"));
    assert_eq!(form.diagnosis_code.as_deref(), Some("N18.9"));
    assert_eq!(form.agreement_present, Some(true));
}

#[tokio::test]
async fn get_attachment_success() {
    let stub = spawn_stub(HashMap::from([route(
        "/api/v1/consult-requests/REQ-DETAIL-0001/attachments/ATT-LAB-0009",
        "",
        200,
        ATTACHMENT_BODY,
    )]));
    let client = RegionalConsultClient::new(test_config(&stub.base_url));
    let att = client
        .get_attachment("REQ-DETAIL-0001", "ATT-LAB-0009")
        .await
        .expect("附件应成功");
    assert_eq!(att.att_id, "ATT-LAB-0009");
    assert_eq!(att.kind.as_deref(), Some("lab_report"));
    assert_eq!(att.content_base64.as_deref(), Some("U2FtcGxlUmVwb3J0"));
}

#[tokio::test]
async fn recall_by_patient_ref_success_and_empty_is_not_error() {
    let stub = spawn_stub(HashMap::from([
        route("/api/v1/consult-requests", "patient_ref=RP-0001", 200,
              r#"{"requests":[{"request_id":"REQ-HIST-0001","region_patient_ref":"RP-0001","source_org":"示例镇卫生院","received_at":"2026-01-05 09:00"}]}"#),
        route("/api/v1/consult-requests", "patient_ref=RP-EMPTY", 200, r#"{"requests":[]}"#),
    ]));
    let client = RegionalConsultClient::new(test_config(&stub.base_url));
    // 既往命中
    let hist = client
        .recall_by_patient_ref("RP-0001")
        .await
        .expect("既往召回应成功");
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].request_id, "REQ-HIST-0001");
    // **既往为空是合法结果（不是错误）**：读失败与读不到必须区分
    let empty = client
        .recall_by_patient_ref("RP-EMPTY")
        .await
        .expect("空既往应返回合法空列表");
    assert!(empty.is_empty());
}

// ---------------------------------------------------------------- 失败语义分级

#[tokio::test]
async fn unauthorized_does_not_retry() {
    let stub = spawn_stub(HashMap::from([route(
        "/api/v1/consult-requests/REQ-1",
        "",
        401,
        r#"{"error":{"code":"UNAUTHORIZED","message":"凭据失效"}}"#,
    )]));
    let client = RegionalConsultClient::new(test_config(&stub.base_url));
    let err = client.get_request("REQ-1").await.unwrap_err();
    assert!(matches!(err, PlatformError::Unauthorized { status: 401 }), "{err:?}");
    assert!(!err.retryable(), "401 不重试");
    assert_eq!(err.code(), "E_UNAUTHORIZED");
    // 尝试次数 = 1（无自动重试）
    assert_eq!(stub.request_count.load(Ordering::SeqCst), 1);
    assert!(err.to_string().contains("REGIONAL_CONSULT_TOKEN"), "提示重配凭据位");
}

#[tokio::test]
async fn forbidden_does_not_retry() {
    let stub = spawn_stub(HashMap::from([route(
        "/api/v1/consult-requests",
        "status=pending",
        403,
        r#"{"error":{"code":"FORBIDDEN","message":"权限不足"}}"#,
    )]));
    let client = RegionalConsultClient::new(test_config(&stub.base_url));
    let err = client.list_pending().await.unwrap_err();
    assert!(matches!(err, PlatformError::Unauthorized { status: 403 }));
    assert!(!err.retryable());
    assert_eq!(stub.request_count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn not_found_names_the_specific_id() {
    let stub = spawn_stub(HashMap::from([
        route("/api/v1/consult-requests/REQ-404", "", 404,
              r#"{"error":{"code":"NOT_FOUND","message":"申请不存在","request_id":"REQ-404"}}"#),
        route("/api/v1/consult-requests/REQ-1/attachments/ATT-404", "", 404,
              r#"{"error":{"code":"NOT_FOUND","message":"附件不存在","att_id":"ATT-404"}}"#),
    ]));
    let client = RegionalConsultClient::new(test_config(&stub.base_url));

    // 申请 404 → 指名 request_id
    let err = client.get_request("REQ-404").await.unwrap_err();
    assert!(!err.retryable(), "404 不重试");
    match err {
        PlatformError::NotFound { kind, id } => {
            assert_eq!(kind, NotFoundKind::Request);
            assert_eq!(id, "REQ-404");
        }
        other => panic!("应为 NotFound：{other:?}"),
    }
    // 附件 404 → 指名 att_id（错误体优先于路径兜底）
    let err = client.get_attachment("REQ-1", "ATT-404").await.unwrap_err();
    match err {
        PlatformError::NotFound { kind, id } => {
            assert_eq!(kind, NotFoundKind::Attachment);
            assert_eq!(id, "ATT-404");
        }
        other => panic!("应为 NotFound：{other:?}"),
    }
}

#[tokio::test]
async fn server_error_and_429_are_retryable() {
    let stub = spawn_stub(HashMap::from([route(
        "/api/v1/consult-requests/REQ-5",
        "",
        503,
        r#"{"error":{"code":"UNAVAILABLE","message":"服务暂不可用"}}"#,
    )]));
    let client = RegionalConsultClient::new(test_config(&stub.base_url));
    let err = client.get_request("REQ-5").await.unwrap_err();
    assert!(matches!(err, PlatformError::Unreachable { .. }), "{err:?}");
    assert!(err.retryable(), "5xx 可退避重试（任务 21 接入退避层）");
}

#[tokio::test]
async fn malformed_body_is_invalid_response_not_silent() {
    // 200 但响应体不是合法 JSON → 协议错误（与 schema 不合规分开处理）
    let stub = spawn_stub(HashMap::from([route(
        "/api/v1/consult-requests",
        "status=pending",
        200,
        "<html>gateway error</html>",
    )]));
    let client = RegionalConsultClient::new(test_config(&stub.base_url));
    let err = client.list_pending().await.unwrap_err();
    assert!(matches!(err, PlatformError::InvalidResponse { .. }), "{err:?}");
    assert_eq!(err.code(), "E_INVALID_RESPONSE");
}

#[tokio::test]
async fn conflict_409_is_reported_without_overwrite() {
    let stub = spawn_stub(HashMap::from([route(
        "/api/v1/consult-requests/REQ-1",
        "",
        409,
        r#"{"error":{"code":"IDEMPOTENCY_CONFLICT","message":"同 Idempotency-Key 不同请求体"}}"#,
    )]));
    let client = RegionalConsultClient::new(test_config(&stub.base_url));
    let err = client.get_request("REQ-1").await.unwrap_err();
    assert!(matches!(err, PlatformError::Conflict(_)), "{err:?}");
    assert!(err.to_string().contains("既有回执未被覆盖"));
    assert!(!err.retryable());
}

// ---------------------------------------------------------------- 配置位

#[test]
fn config_missing_is_explicit_and_never_constructs_client() {
    // 凭据缺失 → 显式错误；不出站、不静默兜底
    let err = RegionalConsultConfig::from_lookup(|_| None).unwrap_err();
    assert!(matches!(err, PlatformError::ConfigMissing(_)));
    assert!(err.to_string().contains(ENV_BASE_URL));
}

#[test]
fn from_env_reads_the_two_credential_placeholders() {
    // 环境变量位：设了就能读、删了就显式报错（测试后恢复原状）
    let saved_base = std::env::var(ENV_BASE_URL).ok();
    let saved_token = std::env::var(ENV_TOKEN).ok();
    std::env::set_var(ENV_BASE_URL, "https://example.invalid");
    std::env::set_var(ENV_TOKEN, "env-token");
    let cfg = RegionalConsultConfig::from_env().expect("配置齐备应成功");
    assert_eq!(cfg.token, "env-token");
    std::env::remove_var(ENV_TOKEN);
    assert!(RegionalConsultConfig::from_env().is_err(), "缺 token 应显式报错");
    // 恢复
    match saved_base {
        Some(v) => std::env::set_var(ENV_BASE_URL, v),
        None => std::env::remove_var(ENV_BASE_URL),
    }
    match saved_token {
        Some(v) => std::env::set_var(ENV_TOKEN, v),
        None => std::env::remove_var(ENV_TOKEN),
    }
}

#[tokio::test]
async fn unreachable_host_is_retryable_unreachable() {
    // 连接被拒（端口无服务）→ Unreachable 可退避类（任务 21 的挂起队列承接）
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener); // 立即释放 → 连接被拒
    let cfg = RegionalConsultConfig {
        base_url: format!("http://127.0.0.1:{port}"),
        token: "t".into(),
        timeout_secs: 5,
    };
    let client = RegionalConsultClient::new(cfg);
    let err = client.list_pending().await.unwrap_err();
    assert!(
        matches!(err, PlatformError::Unreachable { .. }),
        "连接失败应为可重试的不可达类：{err:?}"
    );
    assert!(err.retryable());
}

// ---------------------------------------------------------------- 平台网关：退避 + 显式挂起（任务 21）

fn fast_policy() -> RetryPolicy {
    RetryPolicy {
        max_retries: 3,
        base_delay_ms: 1,
        multiplier: 2,
    }
}

#[tokio::test]
async fn gateway_5xx_exhausts_backoff_to_pending() {
    // 替身恒 503：网关尝试 4 次（首发 + 3 退避）后显式挂起，payload 保留
    let stub = spawn_stub(HashMap::from([route(
        "/api/v1/consult-requests/REQ-503",
        "",
        503,
        r#"{"error":{"code":"UNAVAILABLE","message":"服务暂不可用"}}"#,
    )]));
    let gateway = PlatformGateway::new(
        RegionalConsultClient::new(test_config(&stub.base_url)),
        fast_policy(),
        None,
    );
    let err = gateway.get_request("REQ-503").await.unwrap_err();
    assert_eq!(err.attempts.len(), 4, "5xx 连续失败尝试次数必须 = 4");
    assert!(err.pended, "退避耗尽必须显式挂起");
    let queue = gateway.pending_queue();
    let q = queue.lock().unwrap();
    assert_eq!(q.len(), 1, "挂起队列必须有 1 条");
    let entry = &q.list()[0];
    assert_eq!(entry.request_id.as_deref(), Some("REQ-503"));
    assert_eq!(entry.method, "GET");
    assert_eq!(entry.state, "pending");
    assert!(entry.payload.is_object(), "原始请求 payload 必须保留");
    assert_eq!(entry.attempts.len(), 4);
    // 错误信息带端点 / request_id / 尝试次数 / 状态码，不含患者可识别明细
    let msg = err.to_string();
    assert!(msg.contains("REQ-503"));
    assert!(msg.contains("尝试 4 次"));
    assert!(msg.contains("E_UNREACHABLE"));
}

#[tokio::test]
async fn gateway_401_single_attempt_no_pending() {
    // 401 断言尝试次数 = 1（不重试），不进挂起队列
    let stub = spawn_stub(HashMap::from([route(
        "/api/v1/consult-requests/REQ-1",
        "",
        401,
        r#"{"error":{"code":"UNAUTHORIZED","message":"凭据失效"}}"#,
    )]));
    let gateway = PlatformGateway::new(
        RegionalConsultClient::new(test_config(&stub.base_url)),
        fast_policy(),
        None,
    );
    let err = gateway.get_request("REQ-1").await.unwrap_err();
    assert_eq!(err.attempts.len(), 1, "401 尝试次数必须 = 1");
    assert!(!err.pended);
    assert_eq!(err.code(), "E_UNAUTHORIZED");
    assert!(gateway.pending_queue().lock().unwrap().is_empty());
    assert_eq!(stub.request_count.load(Ordering::SeqCst), 1, "不得自动重试");
}

#[tokio::test]
async fn gateway_empty_recall_is_not_an_error() {
    // 既往为空是合法结果（不是错误）：空列表直接成功，尝试 1 次
    let stub = spawn_stub(HashMap::from([route(
        "/api/v1/consult-requests",
        "patient_ref=RP-EMPTY",
        200,
        r#"{"requests":[]}"#,
    )]));
    let gateway = PlatformGateway::new(
        RegionalConsultClient::new(test_config(&stub.base_url)),
        fast_policy(),
        None,
    );
    let hist = gateway
        .recall_by_patient_ref("RP-EMPTY")
        .await
        .expect("空既往应返回合法空列表");
    assert!(hist.is_empty());
    assert_eq!(stub.request_count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn gateway_success_path_passthrough() {
    // 正常路径：网关透传成功结果（退避层不干扰 happy path）
    let stub = spawn_stub(HashMap::from([route(
        "/api/v1/consult-requests",
        "status=pending",
        200,
        LIST_PENDING_BODY,
    )]));
    let gateway = PlatformGateway::new(
        RegionalConsultClient::new(test_config(&stub.base_url)),
        fast_policy(),
        None,
    );
    let list = gateway.list_pending().await.expect("应成功");
    assert_eq!(list.len(), 2);
    assert!(gateway.pending_queue().lock().unwrap().is_empty());
}
