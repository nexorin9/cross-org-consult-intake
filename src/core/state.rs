//! 单据状态机类型骨架：状态枚举 + 迁移表声明 + 事件结构。
//!
//! **平台是状态权威源，本地只存影子状态**：写回成功后才推进影子状态；
//! 影子与平台不一致时以平台为准并记一条对账事件（任务 50 落地）。
//!
//! 本文件只声明类型与迁移表（任务 4）；迁移行为与非法迁移拒绝、
//! 审计事件写入在任务 50 落地。
//!
//! 状态链（spec.md §5 状态生命周期）：
//!
//! ```text
//! 待受理 ──→ 已受理 ──→ 已出应答 ──→ 已归档
//!   │          ↑            ↑
//!   ↓          │            │
//! 已退回补件 ──→ 待重投 ─────┘
//! ```

use serde::{Deserialize, Serialize};

/// 单据状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestState {
    /// 待受理（区域平台新申请到达后的初始影子状态）
    Pending,
    /// 已受理（写回 decisions 回执成功后推进）
    Accepted,
    /// 已退回补件（缺项确认后退回，基层补件）
    ReturnedForCompletion,
    /// 待重投（退回补件后等待基层重新投递）
    AwaitingResubmission,
    /// 已出应答（应答医生完成会诊并写回 response）
    Responded,
    /// 已归档（终态；回执运营岗周复盘后归档）
    Archived,
}

impl RequestState {
    /// 中文口径（界面与产物用）。
    pub fn as_zh(&self) -> &'static str {
        match self {
            RequestState::Pending => "待受理",
            RequestState::Accepted => "已受理",
            RequestState::ReturnedForCompletion => "已退回补件",
            RequestState::AwaitingResubmission => "待重投",
            RequestState::Responded => "已出应答",
            RequestState::Archived => "已归档",
        }
    }

    /// 是否终态（终态不得再迁出）。
    pub fn is_terminal(&self) -> bool {
        matches!(self, RequestState::Archived)
    }
}

/// 迁移触发者（谁/基于什么推动这次迁移）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionTrigger {
    /// 缺项逐条确认后受理
    ConfirmAccept,
    /// 缺项逐条确认后退回补件
    ConfirmReturn,
    /// 基层补齐材料后重投
    Resubmit,
    /// 催办重投（reminders）
    Reminder,
    /// 应答医生写回应答（response）
    Respond,
    /// 归档
    Archive,
    /// 与平台对账后纠偏（以平台为准）
    Reconcile,
}

impl TransitionTrigger {
    /// 中文口径。
    pub fn as_zh(&self) -> &'static str {
        match self {
            TransitionTrigger::ConfirmAccept => "缺项确认 · 受理",
            TransitionTrigger::ConfirmReturn => "缺项确认 · 退回补件",
            TransitionTrigger::Resubmit => "基层重投",
            TransitionTrigger::Reminder => "催办重投",
            TransitionTrigger::Respond => "应答写回",
            TransitionTrigger::Archive => "归档",
            TransitionTrigger::Reconcile => "平台对账纠偏",
        }
    }
}

/// 一条声明的合法迁移。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transition {
    /// 原状态
    pub from: RequestState,
    /// 目标状态
    pub to: RequestState,
    /// 允许的触发者
    pub trigger: TransitionTrigger,
}

/// 迁移表声明（任务 4 只声明；行为与非法迁移拒绝在任务 50 落地）。
///
/// 覆盖 spec.md §5 全部合法组合：
/// - 待受理 → 已受理 / 已退回补件
/// - 已退回补件 → 待重投
/// - 待重投 → 已受理 / 已退回补件
/// - 已受理 → 已出应答
/// - 已出应答 → 已归档
pub const TRANSITION_TABLE: &[Transition] = &[
    Transition { from: RequestState::Pending, to: RequestState::Accepted, trigger: TransitionTrigger::ConfirmAccept },
    Transition { from: RequestState::Pending, to: RequestState::ReturnedForCompletion, trigger: TransitionTrigger::ConfirmReturn },
    Transition { from: RequestState::ReturnedForCompletion, to: RequestState::AwaitingResubmission, trigger: TransitionTrigger::Resubmit },
    Transition { from: RequestState::AwaitingResubmission, to: RequestState::Accepted, trigger: TransitionTrigger::ConfirmAccept },
    Transition { from: RequestState::AwaitingResubmission, to: RequestState::ReturnedForCompletion, trigger: TransitionTrigger::ConfirmReturn },
    Transition { from: RequestState::Accepted, to: RequestState::Responded, trigger: TransitionTrigger::Respond },
    Transition { from: RequestState::Responded, to: RequestState::Archived, trigger: TransitionTrigger::Archive },
];

/// 表内查询：`from` 经 `trigger` 能否到 `to`（纯查表，无副作用；
/// 任务 50 的 `apply` 在此基础上加审计写入与拒绝语义）。
pub fn is_allowed(from: RequestState, to: RequestState, trigger: TransitionTrigger) -> bool {
    TRANSITION_TABLE
        .iter()
        .any(|t| t.from == from && t.to == to && t.trigger == trigger)
}

/// 迁移判定结果（纯函数；副作用——审计写入与影子状态推进——在 store 层，任务 50）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransitionDecision {
    /// 合法迁移（带触发者）
    Allowed {
        /// 触发的迁移条目
        trigger: TransitionTrigger,
    },
    /// 非法迁移拒绝（可读原因）
    Rejected {
        /// 拒绝原因（谁/何时/哪单/原状态→目标状态/拒绝原因 入事件表）
        reason: String,
    },
}

/// 迁移判定：`from` 经 `trigger` 到 `to` 是否合法（查 [`TRANSITION_TABLE`]）。
///
/// 非法迁移（含终态迁出、跳级、自环）→ [`TransitionDecision::Rejected`] 带可读原因；
/// 调用方（store 层 [`apply_transition`]）据此拒绝并记审计事件。
pub fn decide_transition(
    from: RequestState,
    to: RequestState,
    trigger: TransitionTrigger,
) -> TransitionDecision {
    if is_allowed(from, to, trigger) {
        TransitionDecision::Allowed { trigger }
    } else {
        TransitionDecision::Rejected {
            reason: format!(
                "非法迁移：{} → {}（触发：{}）不在迁移表内；终态不得迁出、跳级与自环一律拒绝",
                from.as_zh(),
                to.as_zh(),
                trigger.as_zh()
            ),
        }
    }
}

/// 状态审计事件（字段口径与任务 13 事件表一致：
/// 只落 id / 字段名 / 结论码，**不落患者可识别明细**）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateEvent {
    /// 事件 id（单调）
    pub event_id: i64,
    /// 单据（区域平台主键）
    pub request_id: String,
    /// epoch（旧一次取消/重投的迟到结果按 epoch 丢弃，任务 51）
    pub epoch: u64,
    /// 谁（协调员 / 应答医生 / 回执运营岗 / 系统对账）
    pub actor: String,
    /// 动作（迁移触发者 + 结果码）
    pub action: String,
    /// 原状态
    pub from_state: String,
    /// 目标状态（被拒绝时仍记录尝试的目标）
    pub to_state: String,
    /// 依据引用（规则 id 或依据文号，如 `R1` / `国卫医发〔2018〕25号`）
    pub basis_ref: String,
    /// 结果码（`allowed` / `rejected_illegal_transition` / `discarded_stale_result` …）
    pub result_code: String,
    /// 创建时间（ISO 8601，本地时区）
    pub created_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_covers_spec_lifecycle() {
        // spec.md §5：待受理 → 已受理 / 已退回补件 → 待重投 → 已受理/已退回 → 已出应答 → 已归档
        assert!(is_allowed(
            RequestState::Pending,
            RequestState::Accepted,
            TransitionTrigger::ConfirmAccept
        ));
        assert!(is_allowed(
            RequestState::Pending,
            RequestState::ReturnedForCompletion,
            TransitionTrigger::ConfirmReturn
        ));
        assert!(is_allowed(
            RequestState::ReturnedForCompletion,
            RequestState::AwaitingResubmission,
            TransitionTrigger::Resubmit
        ));
        assert!(is_allowed(
            RequestState::AwaitingResubmission,
            RequestState::Accepted,
            TransitionTrigger::ConfirmAccept
        ));
        assert!(is_allowed(
            RequestState::Accepted,
            RequestState::Responded,
            TransitionTrigger::Respond
        ));
        assert!(is_allowed(
            RequestState::Responded,
            RequestState::Archived,
            TransitionTrigger::Archive
        ));
    }

    #[test]
    fn illegal_transitions_are_not_in_table() {
        // 终态不得迁出；跳级迁移不在表内（任务 50 据此拒绝并记审计）
        assert!(!is_allowed(
            RequestState::Archived,
            RequestState::Accepted,
            TransitionTrigger::ConfirmAccept
        ));
        assert!(!is_allowed(
            RequestState::Pending,
            RequestState::Archived,
            TransitionTrigger::Archive
        ));
        assert!(!is_allowed(
            RequestState::ReturnedForCompletion,
            RequestState::Responded,
            TransitionTrigger::Respond
        ));
    }

    #[test]
    fn terminal_state_flag() {
        assert!(RequestState::Archived.is_terminal());
        assert!(!RequestState::Pending.is_terminal());
    }

    #[test]
    fn event_struct_roundtrips() {
        let ev = StateEvent {
            event_id: 1,
            request_id: "REQ-SAMPLE-0001".into(),
            epoch: 1,
            actor: "协调员甲".into(),
            action: "confirm_accept".into(),
            from_state: "pending".into(),
            to_state: "accepted".into(),
            basis_ref: "R1".into(),
            result_code: "allowed".into(),
            created_at: "2026-12-20T00:40:00+08:00".into(),
        };
        let json = serde_json::to_string(&ev).unwrap();
        let back: StateEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(back.event_id, ev.event_id);
        assert_eq!(back.result_code, "allowed");
    }
}
