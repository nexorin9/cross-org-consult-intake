//! 人工确认闸门：缺项逐条确认状态机（任务 53）。
//!
//! 每条缺项三态：**待确认 / 已确认 / 已忽略**；只有全部阻断项缺项被处理
//! （确认或显式忽略并留理由）才解锁写回。
//!
//! - **未解锁时写回请求数必须为 0**（服务端与前端两侧都要挡——写回客户端
//!   [`crate::platform::writeback`] 的闸门在请求发出前检查本状态，不只是按钮置灰）；
//! - **降级态（模型未参与）额外要求**：映射项逐条人工确认后才解锁，即使缺项
//!   已确认也不放行（写回客户端 `degraded` + `mapping_confirmed` 参数承接）；
//! - **忽略某条缺项必须留理由（必填）**，理由进写回 payload 与审计链。

use super::db::{Event, Store};

/// 缺项确认状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmationStatus {
    /// 待确认（初始态 / 无记录）
    Pending,
    /// 已确认
    Confirmed,
    /// 已忽略（必须留理由）
    Ignored,
}

impl ConfirmationStatus {
    /// 数据库串。
    pub fn as_str(&self) -> &'static str {
        match self {
            ConfirmationStatus::Pending => "pending",
            ConfirmationStatus::Confirmed => "confirmed",
            ConfirmationStatus::Ignored => "ignored",
        }
    }

    /// 从数据库串还原（未知串 → Pending 兜底并告警——不静默）。
    pub fn from_str(s: &str) -> Self {
        match s {
            "confirmed" => ConfirmationStatus::Confirmed,
            "ignored" => ConfirmationStatus::Ignored,
            "pending" => ConfirmationStatus::Pending,
            other => {
                tracing::warn!(status = other, "未知确认状态串，兜底 Pending（不静默）");
                ConfirmationStatus::Pending
            }
        }
    }

    /// 是否已处理（确认或忽略）——闸门解锁口径。
    pub fn is_processed(&self) -> bool {
        matches!(self, ConfirmationStatus::Confirmed | ConfirmationStatus::Ignored)
    }
}

/// 确认一条缺项（待确认 → 已确认）+ 审计事件。
pub fn confirm_missing(
    store: &Store,
    request_id: &str,
    rule_id: &str,
    field_path: &str,
    actor: &str,
) -> Result<(), String> {
    store.set_confirmation(request_id, rule_id, field_path, "confirmed", None, Some(actor))?;
    store.append_event(&Event {
        event_id: 0,
        request_id: request_id.to_string(),
        epoch: 0,
        actor: actor.to_string(),
        action: "missing_confirmed".to_string(),
        from_state: None,
        to_state: None,
        basis_ref: Some(format!("{rule_id}:{field_path}")),
        result_code: "ok".to_string(),
        created_at: chrono::Local::now().to_rfc3339(),
    })?;
    Ok(())
}

/// 忽略一条缺项（**理由必填**——空理由显式报错）+ 审计事件（理由入审计链）。
///
/// 理由同时进写回 payload（[`crate::platform::writeback` 的忽略理由回填]）。
pub fn ignore_missing(
    store: &Store,
    request_id: &str,
    rule_id: &str,
    field_path: &str,
    reason: &str,
    actor: &str,
) -> Result<(), String> {
    if reason.trim().is_empty() {
        return Err(format!(
            "忽略缺项 {rule_id}:{field_path} 必须留理由（必填）——不静默忽略"
        ));
    }
    store.set_confirmation(
        request_id,
        rule_id,
        field_path,
        "ignored",
        Some(reason),
        Some(actor),
    )?;
    // 理由进审计链（basis_ref = 忽略理由；可回放谁在何时基于什么理由忽略）
    store.append_event(&Event {
        event_id: 0,
        request_id: request_id.to_string(),
        epoch: 0,
        actor: actor.to_string(),
        action: "missing_ignored".to_string(),
        from_state: None,
        to_state: None,
        basis_ref: Some(reason.to_string()),
        result_code: "ignored_with_reason".to_string(),
        created_at: chrono::Local::now().to_rfc3339(),
    })?;
    Ok(())
}

/// 全部阻断项缺项是否已处理（确认或忽略）→ 写回闸门解锁口径。
///
/// `items`：阻断缺项的 (rule_id, field_path) 列表。任一未处理 → false（闸门关，
/// 写回请求数 = 0）。
pub fn all_blocking_processed(
    store: &Store,
    request_id: &str,
    items: &[(String, String)],
) -> Result<bool, String> {
    for (rule_id, field_path) in items {
        let status = store
            .confirmation_status(request_id, rule_id, field_path)?
            .map(|s| ConfirmationStatus::from_str(&s))
            .unwrap_or(ConfirmationStatus::Pending);
        if !status.is_processed() {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(tag: &str) -> Store {
        let path = std::env::temp_dir().join(format!(
            "consult-confirm-test-{tag}-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        Store::open(&path).expect("库应能打开")
    }

    fn items() -> Vec<(String, String)> {
        vec![
            ("R1".to_string(), "invitation.invited_physician.title".to_string()),
            ("R4".to_string(), "lab_items[0].org".to_string()),
        ]
    }

    #[test]
    fn unconfirmed_gate_closed() {
        // 未确认 → 全部阻断项未处理 → 闸门关（写回请求数 = 0 的前提）
        let store = temp_store("closed");
        let processed = all_blocking_processed(&store, "REQ-C-1", &items()).unwrap();
        assert!(!processed, "无确认记录 → 闸门关");
        // 部分确认 → 仍关
        confirm_missing(&store, "REQ-C-1", "R1", "invitation.invited_physician.title", "coord").unwrap();
        assert!(!all_blocking_processed(&store, "REQ-C-1", &items()).unwrap());
        std::fs::remove_file(store.path()).ok();
    }

    #[test]
    fn all_confirmed_unlocks() {
        // 全部确认 → 解锁
        let store = temp_store("open");
        confirm_missing(&store, "REQ-C-2", "R1", "invitation.invited_physician.title", "coord").unwrap();
        confirm_missing(&store, "REQ-C-2", "R4", "lab_items[0].org", "coord").unwrap();
        assert!(all_blocking_processed(&store, "REQ-C-2", &items()).unwrap());
        // 确认状态 + 事件
        let s = store
            .confirmation_status("REQ-C-2", "R1", "invitation.invited_physician.title")
            .unwrap();
        assert_eq!(s.as_deref(), Some("confirmed"));
        let events = store.events_for("REQ-C-2").unwrap();
        assert_eq!(events.iter().filter(|e| e.action == "missing_confirmed").count(), 2);
        std::fs::remove_file(store.path()).ok();
    }

    #[test]
    fn ignore_requires_reason() {
        // 忽略必须留理由（必填）——空理由显式报错不静默
        let store = temp_store("reason");
        let err = ignore_missing(&store, "REQ-C-3", "R1", "field", "  ", "coord")
            .expect_err("空理由应报错");
        assert!(err.contains("必须留理由"));
        // 有理由 → 成功 + 状态 ignored + 理由入审计链
        ignore_missing(
            &store,
            "REQ-C-3",
            "R1",
            "invitation.invited_physician.title",
            "机构名称以平台主索引为准，无需补件",
            "coord",
        )
        .unwrap();
        let s = store
            .confirmation_status("REQ-C-3", "R1", "invitation.invited_physician.title")
            .unwrap();
        assert_eq!(s.as_deref(), Some("ignored"));
        let events = store.events_for("REQ-C-3").unwrap();
        let ig = events
            .iter()
            .find(|e| e.action == "missing_ignored")
            .expect("忽略应记审计事件");
        assert_eq!(ig.result_code, "ignored_with_reason");
        assert!(ig.basis_ref.as_deref().unwrap().contains("平台主索引"), "理由入审计链");
        // 忽略也算已处理 → 解锁
        confirm_missing(&store, "REQ-C-3", "R4", "lab_items[0].org", "coord").unwrap();
        assert!(all_blocking_processed(&store, "REQ-C-3", &items()).unwrap());
        std::fs::remove_file(store.path()).ok();
    }

    #[test]
    fn confirmation_detail_carries_reason_for_payload() {
        // 忽略理由进写回 payload 的数据源（confirmation_detail 带理由）
        let store = temp_store("detail");
        ignore_missing(
            &store,
            "REQ-C-4",
            "R4",
            "lab_items[0].org",
            "理由：该项以重投材料为准",
            "coord",
        )
        .unwrap();
        let detail = store
            .confirmation_detail("REQ-C-4", "R4", "lab_items[0].org")
            .unwrap()
            .expect("应有记录");
        assert_eq!(detail.0, "ignored");
        assert_eq!(detail.1.as_deref(), Some("理由：该项以重投材料为准"));
        std::fs::remove_file(store.path()).ok();
    }

    #[test]
    fn status_roundtrip_and_fallback() {
        assert!(ConfirmationStatus::Confirmed.is_processed());
        assert!(ConfirmationStatus::Ignored.is_processed());
        assert!(!ConfirmationStatus::Pending.is_processed());
        assert_eq!(ConfirmationStatus::from_str("confirmed"), ConfirmationStatus::Confirmed);
        // 未知串兜底 Pending（不静默）
        assert_eq!(ConfirmationStatus::from_str("bogus"), ConfirmationStatus::Pending);
    }
}