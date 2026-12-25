//! 幂等键 + epoch 闸门（任务 51 · 借鉴参考实现的 epoch / reset_if_epoch 机制）。
//!
//! - **幂等键** `{request_id}:{seq}` + body hash 落库：同 key 同 body → 返原回执
//!   不重复写；同 key 不同 body → **显式 409 冲突，不覆盖既有记录**；
//! - **epoch 闸门**：每次新一次受理请求自增 epoch，旧一次的迟到结果因 epoch
//!   不匹配被丢弃——**记事件（discarded_stale_result）可核对，不静默丢弃**；
//! - **并发场景**：两个协调员同时写回同一单据，只有一条生效，另一条得到幂等
//!   冲突提示（同 key 不同 body → 409）。

use serde_json::Value;

use super::db::{Event, Store};
use crate::model::gateway::sha256_hex;

/// 幂等键（{request_id}:{seq}）。
pub fn idempotency_key(request_id: &str, seq: u64) -> String {
    format!("{request_id}:{seq}")
}

/// body hash（sha256；同 body 同 hash）。
pub fn body_hash(body: &Value) -> String {
    sha256_hex(&body.to_string())
}

/// 写回幂等检查结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdempotencyOutcome {
    /// 首发：记录 key + body hash + 回执（写动作生效）
    First,
    /// 同 key 同 body → 返原回执，**不重复写**
    Replay {
        /// 原回执（JSON 串）
        receipt: Option<String>,
    },
    /// 同 key 不同 body → **显式 409 冲突，不覆盖既有记录**
    Conflict {
        /// HTTP 语义冲突码
        status: u16,
        /// 既有 body hash
        existing_hash: String,
        /// 新 body hash
        new_hash: String,
    },
}

impl IdempotencyOutcome {
    /// 是否允许执行写动作（首发允许；重放与冲突都不重复写）。
    pub fn allows_write(&self) -> bool {
        matches!(self, IdempotencyOutcome::First)
    }
}

/// 幂等闸门：写回前检查幂等键 + body hash。
pub struct IdempotencyGuard<'a> {
    store: &'a Store,
}

impl<'a> IdempotencyGuard<'a> {
    pub fn new(store: &'a Store) -> Self {
        Self { store }
    }

    /// 检查写回幂等：`request_id` + `seq` + 请求体。
    ///
    /// - 无记录 → [`IdempotencyOutcome::First`]（调用方执行写动作后回填回执）；
    /// - 同 key 同 body → [`IdempotencyOutcome::Replay`]（返原回执，不重复写）；
    /// - 同 key 不同 body → [`IdempotencyOutcome::Conflict`]（显式 409，不覆盖）。
    pub fn check(
        &self,
        request_id: &str,
        seq: u64,
        body: &Value,
    ) -> Result<IdempotencyOutcome, String> {
        let key = idempotency_key(request_id, seq);
        let hash = body_hash(body);
        match self.store.get_idempotency(&key)? {
            None => Ok(IdempotencyOutcome::First),
            Some(rec) => {
                if rec.body_hash == hash {
                    Ok(IdempotencyOutcome::Replay { receipt: rec.receipt })
                } else {
                    Ok(IdempotencyOutcome::Conflict {
                        status: 409,
                        existing_hash: rec.body_hash,
                        new_hash: hash,
                    })
                }
            }
        }
    }

    /// 首发落库：记 key + body hash（回执待写成功后由 [`Self::confirm_receipt`] 回填）。
    pub fn record_first(&self, request_id: &str, seq: u64, body: &Value) -> Result<(), String> {
        let key = idempotency_key(request_id, seq);
        self.store
            .put_idempotency(&key, &body_hash(body), None)?;
        Ok(())
    }

    /// 写成功回执回填（只在回执成功后；状态推进见任务 50/52）。
    pub fn confirm_receipt(
        &self,
        request_id: &str,
        seq: u64,
        receipt: &str,
    ) -> Result<(), String> {
        let key = idempotency_key(request_id, seq);
        // 回填：保留原 body hash，更新 receipt
        if let Some(rec) = self.store.get_idempotency(&key)? {
            self.store.put_idempotency(&key, &rec.body_hash, Some(receipt))?;
        }
        Ok(())
    }
}

/// epoch 闸门检查结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EpochGateOutcome {
    /// epoch 匹配 → 接受（结果属于当前这一次受理）
    Accept,
    /// epoch 不匹配 → 旧一次迟到结果被丢弃（**记事件可核对，不静默丢弃**）
    DiscardStale {
        /// 当前 epoch
        current_epoch: i64,
        /// 结果携带的过期 epoch
        stale_epoch: u64,
    },
}

/// epoch 闸门：结果携带的 epoch 与当前影子 epoch 比对。
///
/// 每次新一次受理请求经 [`Store::bump_epoch`] 自增 epoch；旧一次的迟到结果
/// （epoch 不匹配）→ [`EpochGateOutcome::DiscardStale`] 并写
/// `discarded_stale_result` 事件（谁/何时/哪单/过期 epoch/当前 epoch 可核对）。
pub fn check_epoch(store: &Store, request_id: &str, result_epoch: u64) -> Result<EpochGateOutcome, String> {
    let current = store
        .get_state(request_id)?
        .map(|s| s.epoch)
        .unwrap_or(0);
    if result_epoch as i64 == current && current > 0 {
        return Ok(EpochGateOutcome::Accept);
    }
    // epoch 不匹配（含单据尚无影子记录）→ 丢弃迟到结果 + 记事件
    store.append_event(&Event {
        event_id: 0,
        request_id: request_id.to_string(),
        epoch: current.max(0),
        actor: "epoch-gate".to_string(),
        action: "epoch_gate".to_string(),
        from_state: None,
        to_state: None,
        basis_ref: Some(format!(
            "结果 epoch {result_epoch} ≠ 当前 epoch {current}：旧一次迟到结果被丢弃（不静默）"
        )),
        result_code: "discarded_stale_result".to_string(),
        created_at: chrono::Local::now().to_rfc3339(),
    })?;
    Ok(EpochGateOutcome::DiscardStale {
        current_epoch: current,
        stale_epoch: result_epoch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_store(tag: &str) -> Store {
        let path = std::env::temp_dir().join(format!(
            "consult-idem-test-{tag}-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        Store::open(&path).expect("库应能打开")
    }

    // ---- 用例组 1：同 key 同 body → 返原回执不重复写 ----

    #[test]
    fn same_key_same_body_replays_original_receipt() {
        let store = temp_store("replay");
        let guard = IdempotencyGuard::new(&store);
        let body = json!({"decision": "accept", "missing_items": []});

        // 首发
        assert_eq!(guard.check("REQ-I-1", 1, &body).unwrap(), IdempotencyOutcome::First);
        guard.record_first("REQ-I-1", 1, &body).unwrap();
        guard.confirm_receipt("REQ-I-1", 1, "{\"receipt\":\"RCPT-OLD\"}").unwrap();

        // 同 key 同 body → Replay 返原回执（不重复写）
        match guard.check("REQ-I-1", 1, &body).unwrap() {
            IdempotencyOutcome::Replay { receipt } => {
                assert_eq!(receipt.as_deref(), Some("{\"receipt\":\"RCPT-OLD\"}"));
            }
            other => panic!("同 key 同 body 应 Replay：{other:?}"),
        }
        // 回执未被覆盖（仍是原回执）
        let rec = store.get_idempotency("REQ-I-1:1").unwrap().unwrap();
        assert_eq!(rec.receipt.as_deref(), Some("{\"receipt\":\"RCPT-OLD\"}"));
        std::fs::remove_file(store.path()).ok();
    }

    // ---- 用例组 2：同 key 不同 body → 显式 409 冲突不覆盖 ----

    #[test]
    fn same_key_different_body_is_409_conflict() {
        let store = temp_store("conflict");
        let guard = IdempotencyGuard::new(&store);
        let body_a = json!({"decision": "accept"});
        let body_b = json!({"decision": "return_for_completion", "return_reason": "缺项"});

        // 首发 A
        assert_eq!(guard.check("REQ-I-2", 1, &body_a).unwrap(), IdempotencyOutcome::First);
        guard.record_first("REQ-I-2", 1, &body_a).unwrap();

        // 同 key 不同 body → 409 冲突（不覆盖既有记录）
        match guard.check("REQ-I-2", 1, &body_b).unwrap() {
            IdempotencyOutcome::Conflict { status, existing_hash, new_hash } => {
                assert_eq!(status, 409, "显式 409");
                assert_eq!(existing_hash, body_hash(&body_a));
                assert_eq!(new_hash, body_hash(&body_b));
                assert_ne!(existing_hash, new_hash);
            }
            other => panic!("同 key 不同 body 应 Conflict：{other:?}"),
        }
        // 既有记录未被覆盖（body hash 仍是 A 的）
        let rec = store.get_idempotency("REQ-I-2:1").unwrap().unwrap();
        assert_eq!(rec.body_hash, body_hash(&body_a), "不覆盖既有记录");
        std::fs::remove_file(store.path()).ok();
    }

    // ---- 用例组 3：旧 epoch 迟到 → 丢弃 + 记事件可核对 ----

    #[test]
    fn stale_epoch_result_is_discarded_with_event() {
        let store = temp_store("epoch");
        // 首次受理 epoch=1
        store.bump_epoch("REQ-E-1").unwrap();
        // 新一次受理请求 → epoch 自增到 2
        let epoch2 = store.bump_epoch("REQ-E-1").unwrap();
        assert_eq!(epoch2, 2);

        // 当前 epoch 的结果 → 接受
        assert_eq!(
            check_epoch(&store, "REQ-E-1", 2).unwrap(),
            EpochGateOutcome::Accept
        );

        // 旧一次（epoch=1）的迟到结果 → 丢弃 + 记事件（不静默）
        match check_epoch(&store, "REQ-E-1", 1).unwrap() {
            EpochGateOutcome::DiscardStale { current_epoch, stale_epoch } => {
                assert_eq!(current_epoch, 2);
                assert_eq!(stale_epoch, 1);
            }
            other => panic!("旧 epoch 应 DiscardStale：{other:?}"),
        }
        let events = store.events_for("REQ-E-1").unwrap();
        let discarded = events
            .iter()
            .find(|e| e.result_code == "discarded_stale_result")
            .expect("丢弃应记事件可核对");
        assert!(discarded.basis_ref.as_deref().unwrap().contains("epoch"));
        assert_eq!(discarded.actor, "epoch-gate");
        std::fs::remove_file(store.path()).ok();
    }

    // ---- 用例组 4：并发双写 → 只有一条生效，另一条幂等冲突 ----

    #[test]
    fn concurrent_double_write_one_wins_one_conflicts() {
        // 模拟两个协调员同时写回同一单据（同 key 不同 body）：
        // 只有一条生效（First），另一条得到幂等冲突提示（Conflict 409）
        let store = temp_store("double");
        let guard_a = IdempotencyGuard::new(&store);
        let guard_b = IdempotencyGuard::new(&store);
        let body_a = json!({"decision": "accept", "by": "coord-甲"});
        let body_b = json!({"decision": "accept", "by": "coord-乙"});

        // 甲先检查并落库（生效）
        let out_a = guard_a.check("REQ-D-1", 1, &body_a).unwrap();
        assert_eq!(out_a, IdempotencyOutcome::First, "甲首发应生效");
        assert!(out_a.allows_write());
        guard_a.record_first("REQ-D-1", 1, &body_a).unwrap();

        // 乙后检查 → 幂等冲突提示（不生效、不覆盖）
        let out_b = guard_b.check("REQ-D-1", 1, &body_b).unwrap();
        assert!(
            matches!(&out_b, IdempotencyOutcome::Conflict { status: 409, .. }),
            "乙应得 409 冲突：{out_b:?}"
        );
        assert!(!out_b.allows_write(), "冲突方不得写");

        // 既有记录仍是甲的（只有一条生效）
        let rec = store.get_idempotency("REQ-D-1:1").unwrap().unwrap();
        assert_eq!(rec.body_hash, body_hash(&body_a), "生效的是甲的 body");
        std::fs::remove_file(store.path()).ok();
    }

    #[test]
    fn key_format_and_hash_stability() {
        // 幂等键格式 {request_id}:{seq}
        assert_eq!(idempotency_key("REQ-1", 3), "REQ-1:3");
        // body hash 稳定（同 body 同 hash；序列化顺序一致则 hash 一致）
        let b1 = json!({"a": 1, "b": 2});
        let b2 = json!({"a": 1, "b": 2});
        assert_eq!(body_hash(&b1), body_hash(&b2));
        assert_ne!(body_hash(&b1), body_hash(&json!({"a": 2, "b": 1})));
    }
}