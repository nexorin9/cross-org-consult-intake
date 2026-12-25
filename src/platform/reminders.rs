//! 催办重投 reminders + 部分失败显式挂起（任务 54 · 不静默改状态）。
//!
//! `POST /api/v1/consult-requests/{request_id}/reminders`——真实出站，携带
//! **重投材料包**（已补齐的缺项 + 缺项对照表）；**幂等键与 decisions 同规则**
//! （`Idempotency-Key: {request_id}:{seq}`，同 key 同 body 返原回执不重复催办）。
//!
//! - **批量重投的部分失败**：逐单记录成功 / 失败，失败单进挂起队列并保留
//!   payload，**状态只在成功单上推进**；
//! - **挂起队列可查看、可重试、可导出**（`out/pending.csv`）；重试仍走幂等键，
//!   不产生重复催办；
//! - **催办次数与最后催办时间落影子状态**（供协调员判断是否要电话跟进）。

use serde_json::{json, Value};

use super::client::{RegionalConsultClient, PlatformError};
use super::errors::{PendingEntry, SharedPendingQueue};
use crate::core::state::{RequestState, TransitionTrigger};
use crate::store::db::Store;
use crate::store::idempotency::{body_hash, idempotency_key, IdempotencyGuard, IdempotencyOutcome};

/// 已补齐的缺项条目（重投材料包）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FilledItemDto {
    /// 规则编号
    pub rule_id: String,
    /// 字段路径
    pub field_path: String,
    /// 补齐后的值
    pub filled_value: String,
}

/// 缺项对照表行（补齐前 → 补齐后）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ComparisonRow {
    /// 规则编号
    pub rule_id: String,
    /// 字段路径
    pub field_path: String,
    /// 补齐前
    pub before: String,
    /// 补齐后
    pub after: String,
    /// 状态（filled / ignored_with_reason …）
    pub status: String,
}

/// 催办重投材料包（已补齐的缺项 + 缺项对照表）。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReminderPayload {
    /// 已补齐的缺项
    pub filled_items: Vec<FilledItemDto>,
    /// 缺项对照表
    pub comparison: Vec<ComparisonRow>,
    /// 附言（可选）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl ReminderPayload {
    /// 序列化为请求体 JSON。
    pub fn to_json(&self) -> Result<Value, PlatformError> {
        serde_json::to_value(self)
            .map_err(|e| PlatformError::InvalidResponse {
                status: 0,
                summary: format!("催办请求体序列化失败：{e}"),
            })
    }
}

/// 催办结果（逐单）。
#[derive(Debug)]
pub enum ReminderOutcome {
    /// 提交成功（催办次数与最后催办时间已落影子状态；成功单状态推进）
    Submitted {
        /// 平台回执号
        receipt: String,
    },
    /// 显式挂起（失败单进挂起队列保留 payload；状态未推进）
    Pended {
        /// 错误码
        error_code: String,
        /// 错误摘要（截断 200 字符，不含患者明细）
        error_message: String,
    },
}

/// 一个催办重投用例。
#[derive(Debug, Clone)]
pub struct ReminderCase {
    /// 单据
    pub request_id: String,
    /// 序号（幂等键 {request_id}:{seq}）
    pub seq: u64,
    /// 重投材料包
    pub payload: ReminderPayload,
    /// epoch
    pub epoch: u64,
    /// 触发者
    pub actor: String,
    /// 成功后状态推进（原状态, 目标状态, 触发者）；None → 只记催办不迁移
    pub advance: Option<(RequestState, RequestState, TransitionTrigger)>,
}

/// 真实出站提交催办（POST /reminders + 幂等键与 decisions 同规则）。
///
/// 同 key 同 body → 返原回执**不重复催办**；不同 body → 显式冲突。
pub async fn submit_reminder_http(
    client: &RegionalConsultClient,
    store: &Store,
    request_id: &str,
    seq: u64,
    payload: &ReminderPayload,
) -> Result<String, PlatformError> {
    // 幂等检查（与 decisions 同规则）
    let body = payload.to_json()?;
    let guard = IdempotencyGuard::new(store);
    match guard.check(request_id, seq, &body).map_err(internal)? {
        IdempotencyOutcome::Replay { receipt } => {
            return Ok(receipt.unwrap_or_default()); // 返原回执，不重复催办
        }
        IdempotencyOutcome::Conflict { status, .. } => {
            return Err(PlatformError::Conflict(format!(
                "催办幂等冲突：key {} 已有不同 body，显式 {status} 不覆盖",
                idempotency_key(request_id, seq)
            )));
        }
        IdempotencyOutcome::First => {}
    }
    // 真实出站 POST + Idempotency-Key 头
    let url = format!(
        "{}/api/v1/consult-requests/{}/reminders",
        client.base_url(),
        request_id
    );
    let idem = idempotency_key(request_id, seq);
    let resp = client
        .post_json_authenticated(&url, &body, Some(&idem))
        .await?;
    let text = resp.text().await.map_err(|e| PlatformError::InvalidResponse {
        status: 200,
        summary: format!("响应体读取失败：{e}"),
    })?;
    let v: Value = serde_json::from_str(&text).map_err(|e| PlatformError::InvalidResponse {
        status: 200,
        summary: format!("响应体不是合法 JSON：{e}"),
    })?;
    let receipt = v
        .get("receipt")
        .and_then(|r| r.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| PlatformError::InvalidResponse {
            status: 200,
            summary: "响应缺回执号（receipt）".to_string(),
        })?;
    // 成功才落幂等记录（key + body hash + 回执）
    store
        .put_idempotency(&idem, &body_hash(&body), Some(&receipt))
        .map_err(internal)?;
    Ok(receipt)
}

/// 批量重投：逐单记录成功 / 失败；失败单进挂起队列保留 payload，状态只在成功单上推进。
///
/// `submit`：单提交函数（真实出站或测试注入）；返回 Ok(回执) / Err(平台错误)。
pub fn batch_submit_reminders(
    store: &Store,
    pending: &SharedPendingQueue,
    submit: &dyn Fn(&ReminderCase) -> Result<String, PlatformError>,
    cases: &[ReminderCase],
) -> Vec<(String, ReminderOutcome)> {
    let mut results = Vec::new();
    for case in cases {
        match submit(case) {
            Ok(receipt) => {
                // 成功单：催办次数与最后催办时间落影子状态 + 事件 + 状态推进
                let _ = store.record_reminder(&case.request_id);
                let _ = store.append_event(&crate::store::db::Event {
                    event_id: 0,
                    request_id: case.request_id.clone(),
                    epoch: case.epoch as i64,
                    actor: case.actor.clone(),
                    action: "reminder_submitted".to_string(),
                    from_state: None,
                    to_state: None,
                    basis_ref: Some(format!("Idempotency-Key: {}", idempotency_key(&case.request_id, case.seq))),
                    result_code: "ok".to_string(),
                    created_at: chrono::Local::now().to_rfc3339(),
                });
                if let Some((from, to, trigger)) = &case.advance {
                    let _ = store.apply_transition(
                        &case.request_id,
                        case.epoch,
                        &case.actor,
                        *from,
                        *to,
                        *trigger,
                        &receipt,
                    );
                }
                results.push((case.request_id.clone(), ReminderOutcome::Submitted { receipt }));
            }
            Err(e) => {
                // 失败单：显式挂起保留 payload（状态不推进——不静默改状态）
                let payload_json = json!({
                    "idempotency_key": idempotency_key(&case.request_id, case.seq),
                    "seq": case.seq,
                    "body": case.payload.to_json().unwrap_or(Value::Null),
                    "epoch": case.epoch,
                    "actor": case.actor,
                });
                let mut q = pending.lock().expect("挂起队列锁");
                q.push(PendingEntry {
                    request_id: Some(case.request_id.clone()),
                    endpoint: format!(
                        "POST /api/v1/consult-requests/{}/reminders",
                        case.request_id
                    ),
                    method: "POST".to_string(),
                    payload: payload_json,
                    error_code: e.code().to_string(),
                    error_message: truncate(&e.to_string(), 200),
                    attempts: vec![],
                    state: "pending".to_string(),
                    created_at: chrono::Local::now().to_rfc3339(),
                });
                results.push((
                    case.request_id.clone(),
                    ReminderOutcome::Pended {
                        error_code: e.code().to_string(),
                        error_message: truncate(&e.to_string(), 200),
                    },
                ));
            }
        }
    }
    results
}

/// 导出挂起队列到 CSV（`out/pending.csv`——可查看、可导出）。
///
/// 列：`request_id,endpoint,method,error_code,error_message,state,created_at,payload`。
pub fn export_pending_csv(pending: &SharedPendingQueue, path: &std::path::Path) -> Result<usize, String> {
    let q = pending.lock().expect("挂起队列锁");
    let mut out = String::from("request_id,endpoint,method,error_code,error_message,state,created_at,payload\n");
    for e in q.list() {
        let row = [
            e.request_id.as_deref().unwrap_or(""),
            e.endpoint.as_str(),
            e.method.as_str(),
            e.error_code.as_str(),
            e.error_message.as_str(),
            e.state.as_str(),
            e.created_at.as_str(),
            &e.payload.to_string(),
        ];
        let cells: Vec<String> = row.iter().map(|c| csv_cell(c)).collect();
        out.push_str(&cells.join(","));
        out.push('\n');
    }
    drop(q);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建导出目录失败：{e}"))?;
        }
    }
    let n = {
        let q = pending.lock().expect("挂起队列锁");
        q.len()
    };
    std::fs::write(path, out).map_err(|e| format!("写 {} 失败：{e}", path.display()))?;
    Ok(n)
}

fn csv_cell(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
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

fn internal(e: String) -> PlatformError {
    PlatformError::InvalidResponse { status: 0, summary: e }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    fn temp_store(tag: &str) -> Store {
        let path = std::env::temp_dir().join(format!(
            "consult-rem-test-{tag}-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        Store::open(&path).expect("库应能打开")
    }

    fn payload() -> ReminderPayload {
        ReminderPayload {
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
        }
    }

    fn case(rid: &str, seq: u64) -> ReminderCase {
        ReminderCase {
            request_id: rid.to_string(),
            seq,
            payload: payload(),
            epoch: 1,
            actor: "coord-甲".to_string(),
            advance: Some((
                RequestState::AwaitingResubmission,
                RequestState::Accepted,
                TransitionTrigger::ConfirmAccept,
            )),
        }
    }

    #[test]
    fn batch_one_of_three_fails_pends_and_others_advance() {
        // 任务 54：3 单中 1 单失败——成功单状态推进、失败单挂起且状态未变、payload 可导出
        let store = temp_store("batch");
        let pending: SharedPendingQueue = Arc::new(Mutex::new(
            super::super::errors::PendingQueue::open(None),
        ));
        // 种子三单：待重投
        for rid in ["REQ-B-1", "REQ-B-2", "REQ-B-3"] {
            store.bump_epoch(rid).unwrap();
            store
                .apply_transition(
                    rid,
                    1,
                    "sys",
                    RequestState::Pending,
                    RequestState::ReturnedForCompletion,
                    TransitionTrigger::ConfirmReturn,
                    "R1",
                )
                .unwrap();
            store
                .apply_transition(
                    rid,
                    1,
                    "sys",
                    RequestState::ReturnedForCompletion,
                    RequestState::AwaitingResubmission,
                    TransitionTrigger::Resubmit,
                    "R1",
                )
                .unwrap();
        }

        // 合成提交：REQ-B-2 失败（503 可重试 → 挂起），其余成功
        let results = batch_submit_reminders(
            &store,
            &pending,
            &|c: &ReminderCase| {
                if c.request_id == "REQ-B-2" {
                    Err(PlatformError::Unreachable {
                        reason: "HTTP 503：unavailable".to_string(),
                    })
                } else {
                    Ok(format!("RCPT-{}", c.request_id))
                }
            },
            &[case("REQ-B-1", 1), case("REQ-B-2", 1), case("REQ-B-3", 1)],
        );

        // 逐单记录成功 / 失败
        assert_eq!(results.len(), 3);
        assert!(matches!(results[0].1, ReminderOutcome::Submitted { .. }));
        assert!(matches!(results[1].1, ReminderOutcome::Pended { .. }));
        assert!(matches!(results[2].1, ReminderOutcome::Submitted { .. }));

        // 成功单状态推进（AwaitingResubmission → Accepted）+ 催办次数落影子
        let s1 = store.get_state("REQ-B-1").unwrap().unwrap();
        assert_eq!(s1.state, RequestState::Accepted, "成功单状态推进");
        assert_eq!(s1.reminder_count, 1, "催办次数落影子状态");
        assert!(s1.last_reminder_at.is_some(), "最后催办时间落影子状态");
        let s3 = store.get_state("REQ-B-3").unwrap().unwrap();
        assert_eq!(s3.state, RequestState::Accepted);

        // 失败单挂起且状态未变（仍 AwaitingResubmission——不静默改状态）
        let s2 = store.get_state("REQ-B-2").unwrap().unwrap();
        assert_eq!(
            s2.state,
            RequestState::AwaitingResubmission,
            "失败单状态未变"
        );
        assert_eq!(s2.reminder_count, 0, "失败单不记催办");

        // 挂起队列保留 payload（REQ-B-2）
        let q = pending.lock().unwrap();
        assert_eq!(q.len(), 1);
        assert_eq!(q.list()[0].request_id.as_deref(), Some("REQ-B-2"));
        assert!(q.list()[0].payload.get("idempotency_key").is_some());
        drop(q);

        // payload 可导出（out/pending.csv）
        let csv_path = std::env::temp_dir().join(format!("consult-rem-export-{}.csv", std::process::id()));
        let n = export_pending_csv(&pending, &csv_path).unwrap();
        assert_eq!(n, 1);
        let text = std::fs::read_to_string(&csv_path).unwrap();
        assert!(text.contains("REQ-B-2"), "导出含失败单：{text}");
        assert!(text.starts_with("request_id,endpoint,method,"));
        std::fs::remove_file(&csv_path).ok();
        std::fs::remove_file(store.path()).ok();
    }

    #[test]
    fn reminder_payload_carries_material_package() {
        // 重投材料包：已补齐的缺项 + 缺项对照表
        let p = payload();
        let v = p.to_json().unwrap();
        assert_eq!(v["filled_items"][0]["rule_id"], json!("R1"));
        assert_eq!(v["filled_items"][0]["filled_value"], json!("副主任医师"));
        assert_eq!(v["comparison"][0]["before"], json!("（缺失）"));
        assert_eq!(v["comparison"][0]["after"], json!("副主任医师"));
        assert_eq!(v["comparison"][0]["status"], json!("filled"));
    }

    #[test]
    fn idempotency_key_same_rule_as_decisions() {
        // 幂等键与 decisions 同规则 {request_id}:{seq}
        assert_eq!(idempotency_key("REQ-1", 2), "REQ-1:2");
        // 同 key 同 body → Replay 返原回执（不重复催办）——IdempotencyGuard 口径
        let store = temp_store("idem");
        let guard = IdempotencyGuard::new(&store);
        let body = payload().to_json().unwrap();
        assert_eq!(guard.check("REQ-R", 1, &body).unwrap(), IdempotencyOutcome::First);
        store.put_idempotency("REQ-R:1", &body_hash(&body), Some("{\"receipt\":\"RCPT-R\"}")).unwrap();
        match guard.check("REQ-R", 1, &body).unwrap() {
            IdempotencyOutcome::Replay { receipt } => {
                assert_eq!(receipt.as_deref(), Some("{\"receipt\":\"RCPT-R\"}"));
            }
            other => panic!("同 key 同 body 应 Replay：{other:?}"),
        }
        std::fs::remove_file(store.path()).ok();
    }
}
