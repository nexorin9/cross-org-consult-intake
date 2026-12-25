//! 写回 decisions 集成测试（任务 52 · 本地契约替身，真实 reqwest 出站）。
//!
//! 覆盖：成功路径（请求体字段 + 幂等头 + 回执回填 + 状态推进）/ 确认闸门
//! （未逐条确认 → 写回请求数 = 0）/ 降级态（映射未确认 → 写回请求数 = 0）/
//! 幂等重放与冲突 / 429·5xx 退避 ≤3 显式挂起 / 401 不重试。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use consult_core::core::state::RequestState;
use consult_core::platform::client::{RegionalConsultClient, RegionalConsultConfig, PlatformError};
use consult_core::platform::errors::{PendingQueue, RetryPolicy};
use consult_core::platform::writeback::{
    MissingItemDto, WritebackClient, WritebackOutcome, WritebackPayload,
};
use consult_core::store::db::Store;
use serde_json::json;

// ---------------------------------------------------------------- POST 替身

struct WbStub {
    base_url: String,
    request_count: Arc<AtomicUsize>,
    seen_bodies: Arc<Mutex<Vec<String>>>,
    seen_idem_keys: Arc<Mutex<Vec<Option<String>>>>,
    seen_auth: Arc<Mutex<Vec<Option<String>>>>,
}

/// 启动替身：所有请求返回 (status, body)；记录请求体与关键头（Idempotency-Key /
/// Authorization 值保留原大小写）。
fn spawn_wb_stub(status: u16, body: &str) -> WbStub {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定替身端口");
    let port = listener.local_addr().unwrap().port();
    // 所有权进线程（借用数据不得逃逸出函数）
    let body = body.to_string();
    let request_count = Arc::new(AtomicUsize::new(0));
    let seen_bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_idem: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_auth: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let (rc, sb, si, sa) = (
        request_count.clone(),
        seen_bodies.clone(),
        seen_idem.clone(),
        seen_auth.clone(),
    );
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (body_str, idem_key, auth) = match read_request(&mut stream) {
                Some(triple) => triple,
                None => continue,
            };
            rc.fetch_add(1, Ordering::SeqCst);
            sb.lock().unwrap().push(body_str);
            si.lock().unwrap().push(idem_key);
            sa.lock().unwrap().push(auth);
            let reason = match status {
                200 => "OK",
                401 => "Unauthorized",
                409 => "Conflict",
                503 => "Service Unavailable",
                _ => "Error",
            };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    WbStub {
        base_url: format!("http://127.0.0.1:{port}"),
        request_count,
        seen_bodies,
        seen_idem_keys: seen_idem,
        seen_auth,
    }
}

/// 读一个 HTTP 请求：返回 (body, Idempotency-Key, Authorization)。
fn read_request(stream: &mut TcpStream) -> Option<(String, Option<String>, Option<String>)> {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).ok();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        match stream.read(&mut chunk) {
            Ok(0) => break None,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(pos + 4);
                }
                if buf.len() > 65536 {
                    break None;
                }
            }
            Err(_) => break None,
        }
    };
    let hend = header_end?;
    let header_text = String::from_utf8_lossy(&buf[..hend]).to_string();
    let mut body_bytes = buf[hend..].to_vec();

    let mut content_length = 0usize;
    let mut idem_key = None;
    let mut auth = None;
    for line in header_text.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("content-length:") {
            content_length = v.trim().parse().unwrap_or(0);
        } else if lower.starts_with("idempotency-key:") {
            idem_key = Some(line["idempotency-key:".len()..].trim().to_string());
        } else if lower.starts_with("authorization:") {
            auth = Some(line["authorization:".len()..].trim().to_string());
        }
    }
    while body_bytes.len() < content_length {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => body_bytes.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    Some((
        String::from_utf8_lossy(&body_bytes).to_string(),
        idem_key,
        auth,
    ))
}

impl WbStub {
    fn requests(&self) -> usize {
        self.request_count.load(Ordering::SeqCst)
    }
}

// ---------------------------------------------------------------- 夹具

fn temp_store(tag: &str) -> Store {
    let path = std::env::temp_dir().join(format!(
        "consult-wb-int-{tag}-{}-{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    Store::open(&path).expect("库应能打开")
}

fn sample_payload() -> WritebackPayload {
    WritebackPayload {
        decision: "return_for_completion".to_string(),
        return_reason: Some("缺技术职务任职资格，请补件后重投".to_string()),
        missing_items: vec![MissingItemDto {
            rule_id: "R1".to_string(),
            field_path: "invitation.invited_physician.title".to_string(),
            basis_clause: "国卫医发〔2018〕25号 (三) 步骤 1".to_string(),
            message: "缺「技术职务任职资格」".to_string(),
            ignore_reason: None,
        }],
        intake_snapshot: json!({"request_id": "REQ-WB-INT", "decision": "return_for_completion"}),
    }
}

fn fast_policy() -> RetryPolicy {
    RetryPolicy {
        max_retries: 2,
        base_delay_ms: 1,
        multiplier: 1,
    }
}

fn mem_pending() -> Arc<Mutex<PendingQueue>> {
    Arc::new(Mutex::new(PendingQueue::open(None)))
}

fn confirm_item(store: &Store, request_id: &str, status: &str) {
    store
        .set_confirmation(
            request_id,
            "R1",
            "invitation.invited_physician.title",
            status,
            if status == "ignored" {
                Some("理由：以平台主索引为准")
            } else {
                None
            },
            Some("coord-甲"),
        )
        .unwrap();
}

fn client_for(stub: &WbStub, store: &Store, policy: RetryPolicy, pending: Arc<Mutex<PendingQueue>>) -> WritebackClient {
    // WritebackClient 持独立 Store 句柄（同一库文件再开一条连接）
    let client_store = Store::open(store.path()).expect("客户端库连接");
    WritebackClient::new(
        RegionalConsultConfig {
            base_url: stub.base_url.clone(),
            token: "tok".to_string(),
            timeout_secs: 5,
        },
        client_store,
        policy,
        pending,
    )
}

// ---------------------------------------------------------------- 用例

#[tokio::test]
async fn success_path_body_idempotency_header_receipt_and_transition() {
    // 成功路径：请求体字段 + 幂等头齐备；回执回填影子状态与事件表；状态推进只在回执成功后
    let stub = spawn_wb_stub(200, r#"{"receipt": "RCPT-INT-1"}"#);
    let store = temp_store("success");
    store.bump_epoch("REQ-WB-INT").unwrap(); // 影子状态 Pending, epoch=1
    confirm_item(&store, "REQ-WB-INT", "confirmed");

    let client = client_for(&stub, &store, fast_policy(), mem_pending());
    let outcome = client
        .submit_decision("REQ-WB-INT", 1, &sample_payload(), 1, "coord-甲", false, false)
        .await
        .expect("写回应成功");

    match outcome {
        WritebackOutcome::Submitted { receipt } => {
            assert_eq!(receipt, "RCPT-INT-1", "回执号解析自响应体");
        }
        other => panic!("应 Submitted：{other:?}"),
    }

    // 替身收到 1 次请求
    assert_eq!(stub.requests(), 1);
    // 幂等头 = {request_id}:{seq}
    let keys = stub.seen_idem_keys.lock().unwrap();
    assert_eq!(keys[0].as_deref(), Some("REQ-WB-INT:1"), "Idempotency-Key 头");
    drop(keys);
    // 鉴权头（Bearer）
    let auths = stub.seen_auth.lock().unwrap();
    assert!(auths[0].as_deref().unwrap().starts_with("Bearer "));
    drop(auths);
    // 请求体字段齐备：decision / return_reason / missing_items[]（rule_id + basis_clause）/ 快照
    let bodies = stub.seen_bodies.lock().unwrap();
    let body: serde_json::Value = serde_json::from_str(&bodies[0]).expect("请求体 JSON");
    assert_eq!(body["decision"], json!("return_for_completion"));
    assert_eq!(body["return_reason"], json!("缺技术职务任职资格，请补件后重投"));
    assert_eq!(body["missing_items"][0]["rule_id"], json!("R1"));
    assert_eq!(
        body["missing_items"][0]["basis_clause"],
        json!("国卫医发〔2018〕25号 (三) 步骤 1")
    );
    assert!(body["intake_snapshot"].is_object());
    drop(bodies);

    // 回执回填影子状态 + 状态推进（return → ReturnedForCompletion，只在回执成功后）
    let s = store.get_state("REQ-WB-INT").unwrap().expect("影子状态应存在");
    assert_eq!(s.state, RequestState::ReturnedForCompletion, "回执成功后才推进");
    assert!(s.writeback_receipt.is_some(), "回执号回填影子状态");
    // 事件表：writeback_decisions ok + state_transition allowed
    let events = store.events_for("REQ-WB-INT").unwrap();
    assert!(events.iter().any(|e| e.action == "writeback_decisions" && e.result_code == "ok"));
    assert!(events.iter().any(|e| e.result_code == "allowed"));
    std::fs::remove_file(store.path()).ok();
}

#[tokio::test]
async fn unconfirmed_gate_blocks_writeback_zero_requests() {
    // 确认闸门：缺项未逐条确认 → 写回请求数 = 0（服务端侧挡，不只按钮置灰）
    let stub = spawn_wb_stub(200, r#"{"receipt": "RCPT-X"}"#);
    let store = temp_store("gate");
    store.bump_epoch("REQ-WB-GATE").unwrap();
    confirm_item(&store, "REQ-WB-GATE", "pending"); // 未确认

    let client = client_for(&stub, &store, fast_policy(), mem_pending());
    let outcome = client
        .submit_decision("REQ-WB-GATE", 1, &sample_payload(), 1, "coord-甲", false, false)
        .await
        .expect("闸门挡下应为 Ok(BlockedByGate)");
    assert!(matches!(outcome, WritebackOutcome::BlockedByGate));
    assert_eq!(stub.requests(), 0, "未确认 → 写回请求数 = 0");
    // 状态未推进
    assert_eq!(
        store.get_state("REQ-WB-GATE").unwrap().unwrap().state,
        RequestState::Pending
    );
    std::fs::remove_file(store.path()).ok();
}

#[tokio::test]
async fn degraded_state_blocks_writeback_until_mapping_confirmed() {
    // 降级态（模型未参与）：映射项未逐条确认 → 写回请求数 = 0（即使缺项已确认）
    let stub = spawn_wb_stub(200, r#"{"receipt": "RCPT-X"}"#);
    let store = temp_store("degraded");
    store.bump_epoch("REQ-WB-DEG").unwrap();
    confirm_item(&store, "REQ-WB-DEG", "confirmed"); // 缺项已确认

    let client = client_for(&stub, &store, fast_policy(), mem_pending());
    // degraded=true + mapping_confirmed=false → 闸门关
    let outcome = client
        .submit_decision("REQ-WB-DEG", 1, &sample_payload(), 1, "coord-甲", true, false)
        .await
        .expect("降级闸门挡下应为 Ok(BlockedByGate)");
    assert!(matches!(outcome, WritebackOutcome::BlockedByGate));
    assert_eq!(stub.requests(), 0, "降级态映射未确认 → 写回请求数 = 0");

    // 映射逐条确认后 → 解锁（写回发出）
    let outcome2 = client
        .submit_decision("REQ-WB-DEG", 1, &sample_payload(), 1, "coord-甲", true, true)
        .await
        .expect("映射确认后应写回");
    assert!(matches!(outcome2, WritebackOutcome::Submitted { .. }));
    assert_eq!(stub.requests(), 1);
    std::fs::remove_file(store.path()).ok();
}

#[tokio::test]
async fn idempotent_replay_and_conflict() {
    // 幂等：同 key 同 body → 返原回执不重复写（替身只收 1 次）；同 key 不同 body → 显式 409
    let stub = spawn_wb_stub(200, r#"{"receipt": "RCPT-IDEM"}"#);
    let store = temp_store("idem");
    store.bump_epoch("REQ-WB-IDEM").unwrap();
    confirm_item(&store, "REQ-WB-IDEM", "confirmed");
    let client = client_for(&stub, &store, fast_policy(), mem_pending());

    // 首发
    let o1 = client
        .submit_decision("REQ-WB-IDEM", 1, &sample_payload(), 1, "coord-甲", false, false)
        .await
        .expect("首发放行");
    assert!(matches!(o1, WritebackOutcome::Submitted { .. }));
    assert_eq!(stub.requests(), 1);

    // 同 key 同 body → Replay（不重复写，替身仍 1 次）
    let o2 = client
        .submit_decision("REQ-WB-IDEM", 1, &sample_payload(), 1, "coord-甲", false, false)
        .await
        .expect("重放应为 Ok(Replayed)");
    match o2 {
        WritebackOutcome::Replayed { .. } => {}
        other => panic!("同 key 同 body 应 Replayed：{other:?}"),
    }
    assert_eq!(stub.requests(), 1, "重放不重复发出请求");

    // 同 key 不同 body → 显式 409 冲突（不覆盖既有记录）
    let mut payload_b = sample_payload();
    payload_b.return_reason = Some("不同的理由".to_string());
    let err = client
        .submit_decision("REQ-WB-IDEM", 1, &payload_b, 1, "coord-乙", false, false)
        .await
        .expect_err("不同 body 应冲突");
    assert!(
        matches!(err, PlatformError::Conflict(_)),
        "应显式 409 Conflict：{err:?}"
    );
    assert_eq!(stub.requests(), 1, "冲突不发出请求");
    std::fs::remove_file(store.path()).ok();
}

#[tokio::test]
async fn server_5xx_pends_with_payload_and_no_state_change() {
    // 429/5xx 退避 ≤3 后显式挂起且保留待写回 payload；状态只在成功单上推进（此处全败 → 不推进）
    let stub = spawn_wb_stub(503, r#"{"error": {"message": "unavailable"}}"#);
    let store = temp_store("pend");
    store.bump_epoch("REQ-WB-PEND").unwrap();
    confirm_item(&store, "REQ-WB-PEND", "confirmed");
    let pending = mem_pending();
    let client = client_for(&stub, &store, fast_policy(), Arc::clone(&pending));

    let outcome = client
        .submit_decision("REQ-WB-PEND", 1, &sample_payload(), 1, "coord-甲", false, false)
        .await
        .expect("挂起应为 Ok(Pended)");
    match outcome {
        WritebackOutcome::Pended { final_error } => {
            assert!(final_error.pended, "应标记已挂起");
            assert_eq!(final_error.attempts.len(), 3, "首发 + 2 次退避 = 3 次尝试");
        }
        other => panic!("应 Pended：{other:?}"),
    }
    // 替身收到 3 次（退避重试）
    assert_eq!(stub.requests(), 3);
    // 挂起队列保留 payload（可重投——任务 54）
    let q = pending.lock().unwrap();
    assert_eq!(q.len(), 1, "挂起队列应保留待写回 payload");
    let entry = &q.list()[0];
    assert_eq!(entry.method, "POST");
    assert!(entry.payload.get("idempotency_key").is_some());
    drop(q);
    // 状态未推进（仍 Pending——不静默改状态）
    assert_eq!(
        store.get_state("REQ-WB-PEND").unwrap().unwrap().state,
        RequestState::Pending,
        "失败单状态不推进"
    );
    std::fs::remove_file(store.path()).ok();
}

#[tokio::test]
async fn auth_401_no_retry_no_pend() {
    // 401/403 不重试（1 次请求即返回），不进挂起队列
    let stub = spawn_wb_stub(401, r#"{"error": {"message": "bad token"}}"#);
    let store = temp_store("auth");
    store.bump_epoch("REQ-WB-AUTH").unwrap();
    confirm_item(&store, "REQ-WB-AUTH", "confirmed");
    let pending = mem_pending();
    let client = client_for(&stub, &store, fast_policy(), Arc::clone(&pending));

    let err = client
        .submit_decision("REQ-WB-AUTH", 1, &sample_payload(), 1, "coord-甲", false, false)
        .await
        .expect_err("401 应返回错误");
    assert!(
        matches!(err, PlatformError::Unauthorized { status: 401 }),
        "应归类鉴权错误：{err:?}"
    );
    assert_eq!(stub.requests(), 1, "401 不重试");
    assert_eq!(pending.lock().unwrap().len(), 0, "401 不进挂起队列");
    std::fs::remove_file(store.path()).ok();
}

// ---------------------------------------------------------------- 催办真实出站（任务 54）

#[tokio::test]
async fn reminder_http_real_post_with_idempotency() {
    // 催办重投真实出站：POST /reminders + 幂等头 + 材料包请求体；
    // 同 key 同 body → 返原回执不重复催办
    use consult_core::platform::reminders::{
        submit_reminder_http, ComparisonRow, FilledItemDto, ReminderPayload,
    };
    let stub = spawn_wb_stub(200, r#"{"receipt": "RCPT-REM-1"}"#);
    let store = temp_store("rem-http");
    let client = RegionalConsultClient::new(RegionalConsultConfig {
        base_url: stub.base_url.clone(),
        token: "tok".to_string(),
        timeout_secs: 5,
    });
    let payload = ReminderPayload {
        filled_items: vec![FilledItemDto {
            rule_id: "R1".to_string(),
            field_path: "invitation.invited_physician.title".to_string(),
            filled_value: "副主任医师".to_string(),
        }],
        comparison: vec![ComparisonRow {
            rule_id: "R1".to_string(),
            field_path: "invitation.invited_physician.title".to_string(),
            before: "（缺失）".to_string(),
            after: "副主任医师".to_string(),
            status: "filled".to_string(),
        }],
        note: None,
    };
    let receipt = submit_reminder_http(&client, &store, "REQ-REM", 1, &payload)
        .await
        .expect("催办应成功");
    assert_eq!(receipt, "RCPT-REM-1");

    // 幂等头 = {request_id}:{seq}（与 decisions 同规则）
    let keys = stub.seen_idem_keys.lock().unwrap();
    assert_eq!(keys[0].as_deref(), Some("REQ-REM:1"), "Idempotency-Key 头");
    drop(keys);
    // 请求体带材料包（已补齐缺项 + 对照表）
    let bodies = stub.seen_bodies.lock().unwrap();
    let body: serde_json::Value = serde_json::from_str(&bodies[0]).expect("请求体 JSON");
    assert_eq!(body["filled_items"][0]["filled_value"], json!("副主任医师"));
    assert_eq!(body["comparison"][0]["after"], json!("副主任医师"));
    drop(bodies);

    // 同 key 同 body → Replay 返原回执（不重复催办，替身仍 1 次）
    let receipt2 = submit_reminder_http(&client, &store, "REQ-REM", 1, &payload)
        .await
        .expect("重放应成功");
    assert_eq!(receipt2, "RCPT-REM-1", "返原回执");
    assert_eq!(stub.requests(), 1, "重放不重复发出催办");
    std::fs::remove_file(store.path()).ok();
}
