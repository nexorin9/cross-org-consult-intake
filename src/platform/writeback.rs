//! 写回 decisions（任务 52 · 主路径的写动作）。
//!
//! `POST /api/v1/consult-requests/{request_id}/decisions`——真实 reqwest 出站，
//! 请求体含 decision / return_reason / missing_items[]（逐条含 rule_id +
//! basis_clause）/ 受理单快照。
//!
//! - **幂等**：带 `Idempotency-Key: {request_id}:{seq}`，本地记 key + body hash；
//!   同 key 同 body 返原回执，不同 body 显式冲突（任务 51 闸门）；
//! - **回执回填**：成功回执号写回本地影子状态与事件表，**状态推进只在回执成功后
//!   发生**（任务 50 apply_transition 由本模块在回执成功后调用）；
//! - **失败语义**：401/403 不重试；429/5xx 退避 ≤3 后显式挂起且保留待写回
//!   payload（挂起可在队列里重投——任务 54）；
//! - **确认闸门**（任务 53 联动）：未逐条确认 → 写回请求数 = 0；降级态
//!   （模型未参与）映射项未逐条确认 → 写回请求数 = 0。

use serde_json::{json, Value};

use super::client::{RegionalConsultClient, RegionalConsultConfig, PlatformError};
use super::errors::{run_with_retry, FinalError, RetryPolicy, SharedPendingQueue};
use crate::core::state::{RequestState, TransitionTrigger};
use crate::store::db::Store;
use crate::store::idempotency::{body_hash, idempotency_key, IdempotencyGuard, IdempotencyOutcome};

/// 写回缺项条目（逐条含 rule_id + basis_clause——任务 52 请求体口径）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MissingItemDto {
    /// 规则编号
    pub rule_id: String,
    /// 字段路径（JSON Pointer 口径）
    pub field_path: String,
    /// 依据条款
    pub basis_clause: String,
    /// 缺项文案
    pub message: String,
    /// 忽略理由（任务 53：被忽略的缺项必须留理由，理由进写回 payload 与审计链；
    /// 未忽略为 None——skip_serializing_if 不入请求体）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignore_reason: Option<String>,
}

/// 把忽略理由回填进写回 payload（任务 53：理由进写回 payload）。
///
/// 对每条缺项查确认详情：状态 `ignored` 且有理由 → 回填 `ignore_reason`。
pub fn annotate_ignore_reasons(
    store: &Store,
    request_id: &str,
    payload: &mut WritebackPayload,
) -> Result<(), PlatformError> {
    for item in &mut payload.missing_items {
        let detail = store
            .confirmation_detail(request_id, &item.rule_id, &item.field_path)
            .map_err(internal)?;
        if let Some((status, reason)) = detail {
            if status == "ignored" {
                item.ignore_reason = reason;
            }
        }
    }
    Ok(())
}

/// 写回 decisions 请求体。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WritebackPayload {
    /// 受理决定（accept / return_for_completion）
    pub decision: String,
    /// 退回理由（decision=return_for_completion 时必填——R2 口径）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub return_reason: Option<String>,
    /// 缺项清单（逐条含 rule_id + basis_clause）
    pub missing_items: Vec<MissingItemDto>,
    /// 受理单快照
    pub intake_snapshot: Value,
}

impl WritebackPayload {
    /// 序列化为请求体 JSON。
    pub fn to_json(&self) -> Result<Value, PlatformError> {
        serde_json::to_value(self)
            .map_err(|e| PlatformError::InvalidResponse {
                status: 0,
                summary: format!("请求体序列化失败：{e}"),
            })
    }
}

/// 写回结果。
#[derive(Debug)]
pub enum WritebackOutcome {
    /// 被确认闸门挡住（未逐条确认 → **写回请求数 = 0**，不发出请求）
    BlockedByGate,
    /// 提交成功（回执已回填影子状态与事件表；状态已推进）
    Submitted {
        /// 平台回执号
        receipt: String,
    },
    /// 幂等重放（同 key 同 body → 返原回执，不重复写）
    Replayed {
        /// 原回执（JSON 串；首发未回填时为 None）
        receipt: Option<String>,
    },
    /// 显式挂起（可重试错误退避 ≤3 仍败 → 保留待写回 payload，可在队列里重投）
    Pended {
        /// 最终错误（含逐次尝试记录）
        final_error: FinalError,
    },
}

/// 写回客户端（真实出站 + 幂等 + 回执回填 + 挂起）。
pub struct WritebackClient {
    client: RegionalConsultClient,
    store: Store,
    policy: RetryPolicy,
    pending: SharedPendingQueue,
}

impl WritebackClient {
    /// 以给定配置构造（测试注入替身基址与快速退避策略用）。
    pub fn new(
        cfg: RegionalConsultConfig,
        store: Store,
        policy: RetryPolicy,
        pending: SharedPendingQueue,
    ) -> Self {
        Self {
            client: RegionalConsultClient::new(cfg),
            store,
            policy,
            pending,
        }
    }

    /// 从环境变量构造（平台凭据 + 状态库 + 默认退避策略 + 挂起队列）。
    pub fn from_env() -> Result<Self, PlatformError> {
        let cfg = RegionalConsultConfig::from_env()?;
        let store = Store::from_env().map_err(|e| PlatformError::InvalidResponse {
            status: 0,
            summary: format!("状态库打开失败：{e}"),
        })?;
        let pending_path = std::env::var("CONSULT_PENDING_QUEUE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("data/pending_queue.json"));
        Ok(Self::new(
            cfg,
            store,
            RetryPolicy::default(),
            std::sync::Arc::new(std::sync::Mutex::new(
                super::errors::PendingQueue::open(Some(pending_path)),
            )),
        ))
    }

    /// 状态库引用（测试与回执回填用）。
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// 确认闸门检查（任务 53 联动）：
    /// - 全部阻断缺项（payload.missing_items）须已确认或已忽略（留理由）；
    /// - 降级态（`degraded = true`，模型未参与）额外要求映射项逐条人工确认
    ///   （`mapping_confirmed`）——即使缺项已确认也不放行。
    ///
    /// 未通过 → [`WritebackOutcome::BlockedByGate`]（**写回请求数 = 0**，服务端
    /// 侧挡——不只是按钮置灰）。
    fn gate_open(&self, request_id: &str, payload: &WritebackPayload) -> Result<bool, PlatformError> {
        for item in &payload.missing_items {
            let status = self
                .store
                .confirmation_status(request_id, &item.rule_id, &item.field_path)
                .map_err(internal)?;
            match status.as_deref() {
                Some("confirmed") | Some("ignored") => {} // 已处理
                _ => return Ok(false),                    // 待确认 → 闸门关
            }
        }
        Ok(true)
    }

    /// 写回 decisions（主路径的写动作）。
    ///
    /// `degraded`：降级态标记（模型未参与——任务 46 紫标）；降级态下
    /// `mapping_confirmed` 为 false 时闸门关（写回请求数 = 0）。
    pub async fn submit_decision(
        &self,
        request_id: &str,
        seq: u64,
        payload: &WritebackPayload,
        epoch: u64,
        actor: &str,
        degraded: bool,
        mapping_confirmed: bool,
    ) -> Result<WritebackOutcome, PlatformError> {
        // 1) 确认闸门：未逐条确认 → 写回请求数 = 0（不发出请求）
        let gate_ok = self.gate_open(request_id, payload)?;
        if !gate_ok || (degraded && !mapping_confirmed) {
            tracing::warn!(
                request_id,
                degraded,
                "写回被确认闸门挡住（未逐条确认 → 写回请求数 = 0）"
            );
            return Ok(WritebackOutcome::BlockedByGate);
        }

        // 2) 幂等检查（任务 51）：同 key 同 body 返原回执；不同 body 显式 409
        let body = payload.to_json()?;
        let guard = IdempotencyGuard::new(&self.store);
        match guard.check(request_id, seq, &body).map_err(internal)? {
            IdempotencyOutcome::Replay { receipt } => {
                return Ok(WritebackOutcome::Replayed { receipt });
            }
            IdempotencyOutcome::Conflict {
                status,
                existing_hash,
                new_hash,
            } => {
                return Err(PlatformError::Conflict(format!(
                    "幂等冲突：key {} 已有不同 body（existing={existing_hash} new={new_hash}），显式 {status} 不覆盖",
                    idempotency_key(request_id, seq)
                )));
            }
            IdempotencyOutcome::First => {}
        }
        // 3) 真实出站 POST + Idempotency-Key 头 + 退避 ≤3 + 耗尽显式挂起
        //    幂等记录在**成功回执后**才落库（挂起/失败不留本地记录 → 重投可再 POST，
        //    平台侧靠 Idempotency-Key 去重；本地 Replay 只对「已成功」的 key 生效）
        let endpoint = format!(
            "POST /api/v1/consult-requests/{request_id}/decisions"
        );
        let pending_payload = json!({
            "idempotency_key": idempotency_key(request_id, seq),
            "seq": seq,
            "body": body,
        });
        let url = format!(
            "{}/api/v1/consult-requests/{}/decisions",
            self.client_base_url(),
            request_id
        );
        let idem_key = idempotency_key(request_id, seq);
        let payload_clone = payload.clone();
        let result = run_with_retry(
            &self.policy,
            &endpoint,
            "POST",
            Some(request_id),
            pending_payload,
            &self.pending,
            |_attempt| async {
                let resp = self
                    .client
                    .post_json_authenticated(&url, &payload_clone.to_json()?, Some(&idem_key))
                    .await?;
                // 2xx → 解析回执号（响应体不合契约 → InvalidResponse，不可重试）
                let text = resp.text().await.map_err(|e| PlatformError::InvalidResponse {
                    status: 200,
                    summary: format!("响应体读取失败：{e}"),
                })?;
                let v: Value = serde_json::from_str(&text).map_err(|e| {
                    PlatformError::InvalidResponse {
                        status: 200,
                        summary: format!("响应体不是合法 JSON：{e}"),
                    }
                })?;
                v.get("receipt")
                    .and_then(|r| r.as_str())
                    .map(|s| s.to_string())
                    .ok_or_else(|| PlatformError::InvalidResponse {
                        status: 200,
                        summary: "响应缺回执号（receipt）".to_string(),
                    })
            },
        )
        .await;

        match result {
            Ok(receipt) => {
                let receipt_text = receipt;
                // 4) 回执回填：幂等表（key + body hash + 回执）+ 影子状态 + 事件表；
                //    状态推进只在回执成功后
                self.store
                    .put_idempotency(&idem_key, &body_hash(&body), Some(&receipt_text))
                    .map_err(internal)?;
                self.store
                    .set_writeback_receipt(request_id, &receipt_text)
                    .map_err(internal)?;
                self.store
                    .append_event(&crate::store::db::Event {
                        event_id: 0,
                        request_id: request_id.to_string(),
                        epoch: epoch as i64,
                        actor: actor.to_string(),
                        action: "writeback_decisions".to_string(),
                        from_state: None,
                        to_state: None,
                        basis_ref: Some(format!("Idempotency-Key: {idem_key}")),
                        result_code: "ok".to_string(),
                        created_at: chrono::Local::now().to_rfc3339(),
                    })
                    .map_err(internal)?;
                // 状态推进（只在回执成功后——任务 50 apply_transition）
                let (to, trigger) = match payload.decision.as_str() {
                    "accept" => (RequestState::Accepted, TransitionTrigger::ConfirmAccept),
                    _ => (
                        RequestState::ReturnedForCompletion,
                        TransitionTrigger::ConfirmReturn,
                    ),
                };
                self.store
                    .apply_transition(request_id, epoch, actor, RequestState::Pending, to, trigger, &receipt_text)
                    .map_err(internal)?;
                Ok(WritebackOutcome::Submitted {
                    receipt: receipt_text,
                })
            }
            Err(fe) => {
                if fe.pended {
                    // 可重试错误退避耗尽 → 显式挂起（保留待写回 payload，可重投）
                    tracing::warn!(
                        request_id,
                        "写回显式挂起（payload 保留在挂起队列，任务 54 重投）"
                    );
                    Ok(WritebackOutcome::Pended { final_error: fe })
                } else {
                    // 401/403 等不可重试 → 直接返回（不重试、不挂起）
                    Err(fe.error)
                }
            }
        }
    }

    /// 平台基址（从配置读——测试注入替身基址）。
    fn client_base_url(&self) -> String {
        self.client.base_url().to_string()
    }
}

fn internal(e: String) -> PlatformError {
    PlatformError::InvalidResponse {
        status: 0,
        summary: e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_store(tag: &str) -> Store {
        let path = std::env::temp_dir().join(format!(
            "consult-wb-test-{tag}-{}-{}.db",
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
            intake_snapshot: json!({"request_id": "REQ-WB-1"}),
        }
    }

    #[test]
    fn payload_json_carries_required_fields() {
        // 请求体含 decision / return_reason / missing_items[]（rule_id + basis_clause）/ 快照
        let p = sample_payload();
        let v = p.to_json().unwrap();
        assert_eq!(v["decision"], json!("return_for_completion"));
        assert_eq!(v["return_reason"], json!("缺技术职务任职资格，请补件后重投"));
        assert_eq!(v["missing_items"][0]["rule_id"], json!("R1"));
        assert_eq!(
            v["missing_items"][0]["basis_clause"],
            json!("国卫医发〔2018〕25号 (三) 步骤 1")
        );
        assert!(v["intake_snapshot"].is_object());
    }

    #[test]
    fn gate_blocks_unconfirmed_missing_items() {
        // 确认闸门：缺项未确认 → 闸门关（写回请求数 = 0 的前提）
        let path = std::env::temp_dir().join(format!(
            "consult-wb-gate-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let store = Store::open(&path).unwrap();
        store
            .set_confirmation(
                "REQ-WB-1",
                "R1",
                "invitation.invited_physician.title",
                "pending",
                None,
                None,
            )
            .unwrap();
        // 第二条连接给客户端（同一库文件）
        let client_store = Store::open(&path).unwrap();
        let client = WritebackClient::new(
            RegionalConsultConfig {
                base_url: "http://127.0.0.1:9".to_string(),
                token: "t".to_string(),
                timeout_secs: 5,
            },
            client_store,
            RetryPolicy {
                max_retries: 0,
                base_delay_ms: 1,
                multiplier: 1,
            },
            std::sync::Arc::new(std::sync::Mutex::new(
                crate::platform::errors::PendingQueue::open(None),
            )),
        );
        // 闸门检查（直接调内部逻辑的等价路径：未确认 → false）
        let open = client.gate_open("REQ-WB-1", &sample_payload()).unwrap();
        assert!(!open, "缺项未确认 → 闸门关");

        // 确认后 → 闸门开
        store
            .set_confirmation(
                "REQ-WB-1",
                "R1",
                "invitation.invited_physician.title",
                "confirmed",
                None,
                Some("coord-甲"),
            )
            .unwrap();
        let open2 = client.gate_open("REQ-WB-1", &sample_payload()).unwrap();
        assert!(open2, "缺项已确认 → 闸门开");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn ignored_missing_item_requires_reason_at_api_level() {
        // 任务 53 口径前置：ignored 状态在闸门里与 confirmed 同等放行
        // （理由必填的强制在任务 53 的确认动作 API 落地）
        let store = temp_store("ignored");
        store
            .set_confirmation(
                "REQ-WB-2",
                "R4",
                "lab_items[0].org",
                "ignored",
                Some("机构名称以平台主索引为准，无需补件"),
                Some("coord-乙"),
            )
            .unwrap();
        let status = store
            .confirmation_status("REQ-WB-2", "R4", "lab_items[0].org")
            .unwrap();
        assert_eq!(status.as_deref(), Some("ignored"));
        std::fs::remove_file(store.path()).ok();
    }

    #[test]
    fn ignore_reason_flows_into_payload() {
        // 任务 53：忽略理由进写回 payload（annotate_ignore_reasons 回填 + 请求体带理由）
        let store = temp_store("payload-reason");
        crate::store::confirmation::ignore_missing(
            &store,
            "REQ-WB-3",
            "R1",
            "invitation.invited_physician.title",
            "理由：机构名称以平台主索引为准",
            "coord",
        )
        .unwrap();
        let mut payload = sample_payload();
        annotate_ignore_reasons(&store, "REQ-WB-3", &mut payload).unwrap();
        assert_eq!(
            payload.missing_items[0].ignore_reason.as_deref(),
            Some("理由：机构名称以平台主索引为准")
        );
        // 理由入请求体 JSON
        let v = payload.to_json().unwrap();
        assert!(v["missing_items"][0]["ignore_reason"].is_string());
        // 未忽略的缺项不带理由（skip_serializing_if）
        let mut payload2 = sample_payload();
        payload2.missing_items[0].ignore_reason = None;
        annotate_ignore_reasons(&store, "REQ-WB-4", &mut payload2).unwrap(); // 无记录 → 不回填
        let v2 = payload2.to_json().unwrap();
        assert!(v2["missing_items"][0].get("ignore_reason").is_none());
        std::fs::remove_file(store.path()).ok();
    }
}
