//! ModelGateway 降级：模型不可达 → 规则版抽取 + 紫标 + 禁写回（任务 46）。
//!
//! - **降级路径**：模型不可达 / 超时 / 连续不过 schema → 退回规则版字段抽取
//!   （正则 + 字典规则，[`super::super::normalize::stability::run_merge`]）与
//!   规则版缺项清单；
//! - **紫标**：降级态在界面与产物上标紫条「模型未参与 · 映射项需人工确认」，
//!   **映射栏留空**，不用规则结果冒充模型结果；
//! - **禁写回**：降级态禁止一键写回——写回闸门保持禁用，须逐条人工确认映射后
//!   才解锁（联动任务 53 确认闸门）；
//! - **不推进状态**：降级不推进单据状态——流程照常走到人工确认，状态推进必须
//!   经确认动作（任务 50/53）。

use std::collections::BTreeSet;

use super::gateway::{MergeResponse, ModelError};
use crate::normalize::stability;
use crate::core::model::IntakeForm;

/// 紫条文案（界面与产物统一口径）。
pub const PURPLE_BANNER: &str = "模型未参与 · 映射项需人工确认";

/// 降级原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DegradeReason {
    /// 模型未配置（MODEL_BASE_URL / MODEL_NAME 缺失）
    Unconfigured,
    /// 模型不可达（鉴权失败 / 限流耗尽 / 服务端耗尽 / 协议错误——模型不可用）
    Unreachable,
    /// 超时（连接 / 总超时）
    Timeout,
    /// 连续不过 schema（纠正重试耗尽）
    SchemaExhausted,
}

impl DegradeReason {
    /// 中文口径。
    pub fn zh(&self) -> &'static str {
        match self {
            DegradeReason::Unconfigured => "模型未配置",
            DegradeReason::Unreachable => "模型不可达",
            DegradeReason::Timeout => "模型超时",
            DegradeReason::SchemaExhausted => "模型输出连续不合 schema",
        }
    }
}

/// 降级标记（界面与产物渲染用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DegradeMarker {
    /// 降级原因
    pub reason: DegradeReason,
    /// 紫条文案（「模型未参与 · 映射项需人工确认」）
    pub purple_banner: String,
    /// 模型映射栏——**降级态留空**（不用规则结果冒充模型结果）
    pub mapping_fields: Vec<String>,
    /// 写回是否允许——降级态 **false**（禁止一键写回）
    pub writeback_allowed: bool,
    /// 状态推进是否允许——降级态 **false**（须经验确认动作）
    pub state_advance_allowed: bool,
    /// 可读说明（原因 + 错误摘要）
    pub detail: String,
}

/// 由模型错误生成降级标记。
pub fn degrade_from_error(err: &ModelError) -> DegradeMarker {
    let reason = match err {
        ModelError::Config(_) => DegradeReason::Unconfigured,
        ModelError::Timeout { .. } => DegradeReason::Timeout,
        ModelError::SchemaViolation { .. } | ModelError::Exhausted { .. } => {
            DegradeReason::SchemaExhausted
        }
        // Auth / RateLimited / Server / Protocol → 模型不可用 → 不可达
        ModelError::Auth { .. }
        | ModelError::RateLimited { .. }
        | ModelError::Server { .. }
        | ModelError::Protocol { .. } => DegradeReason::Unreachable,
    };
    DegradeMarker {
        reason,
        purple_banner: PURPLE_BANNER.to_string(),
        mapping_fields: Vec::new(), // 映射栏留空
        writeback_allowed: false,   // 禁一键写回
        state_advance_allowed: false, // 不推进状态
        detail: format!("{}：{}", reason.zh(), err.summary()),
    }
}

/// 写回闸门（联动任务 53 确认闸门）：
/// - 非降级态 → 按确认闸门判定（`confirmed` 覆盖全部必填映射字段才解锁）；
/// - **降级态 → 禁止一键写回**：须逐条人工确认映射后才解锁（任务 53 流程）。
pub fn writeback_unlocked(
    marker: Option<&DegradeMarker>,
    confirmed: &BTreeSet<String>,
    required_fields: &[String],
) -> bool {
    match marker {
        // 非降级：确认闸门（全部必填字段已确认才解锁；任务 53 落地确认动作）
        None => {
            !required_fields.is_empty()
                && required_fields.iter().all(|f| confirmed.contains(f))
        }
        // 降级：禁一键写回——一键路径恒禁用，解锁只经任务 53 的逐条确认流程
        Some(_) => false,
    }
}

/// 降级编排结果。
#[derive(Debug)]
pub struct DegradeOutcome {
    /// 模型响应（降级态为 None）
    pub model: Option<MergeResponse>,
    /// 降级标记（非降级态为 None）
    pub marker: Option<DegradeMarker>,
    /// 规则版抽取（降级态退回正则 + 字典规则；标「规则兜底 · 需人工确认」）
    pub rule_fallback: Option<stability::MergeOutcome>,
}

/// 编排：模型调用成功 → 直接用；失败 → 降级标记 + 规则版抽取兜底。
///
/// 规则版结果**不进模型映射栏**（mapping_fields 留空），只进人工确认通道——
/// 不用规则结果冒充模型结果。
pub fn orchestrate(
    gateway_result: Result<MergeResponse, ModelError>,
    form: &mut IntakeForm,
) -> DegradeOutcome {
    match gateway_result {
        Ok(resp) => DegradeOutcome {
            model: Some(resp),
            marker: None,
            rule_fallback: None,
        },
        Err(e) => {
            let marker = degrade_from_error(&e);
            // 规则版字段抽取（正则 + 字典规则）——内置替身字典兜底
            let rule_fallback = stability::MergeContext::builtin().ok().map(|ctx| {
                let mut f = form.clone();
                stability::run_merge(&mut f, &ctx)
            });
            DegradeOutcome {
                model: None,
                marker: Some(marker),
                rule_fallback,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_form() -> IntakeForm {
        IntakeForm {
            request_id: "REQ-D-0001".to_string(),
            source_format: "xlsx".to_string(),
            invitation: crate::core::model::Invitation {
                record_summary: Some("患者男 62 岁，慢性肾脏病，需肾内科评估。".to_string()),
                ..Default::default()
            },
            lab_items: vec![crate::core::model::LabItem {
                item_name: Some("血清肌酐(酶法)".to_string()),
                value: Some("1.5".to_string()),
                unit: Some("UMOL/L".to_string()),
                org: Some("县二院".to_string()),
                performed_at: Some("20260311".to_string()),
                report_no: Some("RPT-1".to_string()),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn ok_response() -> MergeResponse {
        MergeResponse {
            data: json!({"candidates": []}),
            metadata: super::super::gateway::CallMetadata {
                request_id: "REQ-D-0001".to_string(),
                model: "m".to_string(),
                prompt_hash: "ph".to_string(),
                schema_hash: "sh".to_string(),
                attempts: 1,
                latency_ms: 5,
                token_in: 10,
                token_out: 5,
                validation_issues: 0,
                result: "ok".to_string(),
            },
        }
    }

    // ---- 断网 / 超时注入：降级标记出现 + 映射栏空 + 写回 0 ----

    #[test]
    fn unreachable_injection_degrades_with_purple_banner() {
        // 断网注入（鉴权失败 → 模型不可用）
        let err = ModelError::Auth {
            status: 401,
            endpoint: "http://x/v1".to_string(),
            model: "m".to_string(),
            attempts: 1,
            summary: "unauthorized".to_string(),
        };
        let mut form = sample_form();
        let outcome = orchestrate(Err(err), &mut form);

        // 降级标记出现 + 紫条
        let marker = outcome.marker.expect("应有降级标记");
        assert_eq!(marker.reason, DegradeReason::Unreachable);
        assert_eq!(marker.purple_banner, PURPLE_BANNER);
        assert!(marker.purple_banner.contains("模型未参与"));
        assert!(marker.purple_banner.contains("需人工确认"));
        // 映射栏留空（不用规则结果冒充模型结果）
        assert!(marker.mapping_fields.is_empty());
        // 禁写回 + 不推进状态
        assert!(!marker.writeback_allowed);
        assert!(!marker.state_advance_allowed);
        // 规则版抽取兜底（正则 + 字典规则）
        assert!(outcome.rule_fallback.is_some());
        assert!(outcome.model.is_none());

        // 写回请求数 = 0（写回闸门禁用 → 编排不触发写回）
        let writeback_requests = std::cell::Cell::new(0);
        if writeback_unlocked(Some(&marker), &BTreeSet::new(), &["candidates".to_string()]) {
            writeback_requests.set(1);
        }
        assert_eq!(writeback_requests.get(), 0, "降级态写回请求数 = 0");
    }

    #[test]
    fn timeout_injection_degrades() {
        let err = ModelError::Timeout {
            phase: "total",
            endpoint: "http://x/v1".to_string(),
            model: "m".to_string(),
        };
        let mut form = sample_form();
        let outcome = orchestrate(Err(err), &mut form);
        let marker = outcome.marker.expect("应有降级标记");
        assert_eq!(marker.reason, DegradeReason::Timeout);
        assert!(marker.detail.contains("超时"));
        assert!(outcome.rule_fallback.is_some());
        // 写回仍禁用
        assert!(!writeback_unlocked(
            Some(&marker),
            &BTreeSet::new(),
            &["f".to_string()]
        ));
    }

    #[test]
    fn schema_exhausted_degrades_to_rule_fallback() {
        // 连续不过 schema（纠正重试耗尽）→ 降级
        let err = ModelError::SchemaViolation {
            issues: vec![super::super::gateway::SchemaIssue {
                path: "/candidates/0/confidence".to_string(),
                keyword: "type".to_string(),
                message: "类型不符".to_string(),
            }],
            endpoint: "http://x/v1".to_string(),
            model: "m".to_string(),
            attempts: 3,
        };
        let mut form = sample_form();
        let outcome = orchestrate(Err(err), &mut form);
        let marker = outcome.marker.expect("应有降级标记");
        assert_eq!(marker.reason, DegradeReason::SchemaExhausted);
        assert!(marker.purple_banner == PURPLE_BANNER);
        // 规则版兜底可用（归并证据非空——血清肌酐别名命中）
        let fb = outcome.rule_fallback.expect("规则版兜底");
        assert!(!fb.alias_resolutions.is_empty());
    }

    #[test]
    fn success_path_no_marker() {
        let mut form = sample_form();
        let outcome = orchestrate(Ok(ok_response()), &mut form);
        assert!(outcome.marker.is_none());
        assert!(outcome.model.is_some());
        assert!(outcome.rule_fallback.is_none());
        // 非降级 + 未确认 → 写回仍禁用（确认闸门，任务 53）
        assert!(!writeback_unlocked(None, &BTreeSet::new(), &["candidates".to_string()]));
        // 非降级 + 全部确认 → 解锁
        let mut confirmed = BTreeSet::new();
        confirmed.insert("candidates".to_string());
        assert!(writeback_unlocked(None, &confirmed, &["candidates".to_string()]));
    }

    #[test]
    fn degraded_writeback_stays_locked_even_when_confirmed() {
        // 降级态：即使映射字段「已确认」，一键写回也禁用（须走任务 53 逐条确认流程）
        let err = ModelError::Config("未配置".to_string());
        let marker = degrade_from_error(&err);
        assert_eq!(marker.reason, DegradeReason::Unconfigured);
        let mut confirmed = BTreeSet::new();
        confirmed.insert("candidates".to_string());
        assert!(
            !writeback_unlocked(Some(&marker), &confirmed, &["candidates".to_string()]),
            "降级态一键写回禁用"
        );
    }
}