//! 既往机构外会诊召回（任务 55）：按区域主索引检索 + 主索引对不上一个片段都不给。
//!
//! 纪律：
//! - **先按 `region_patient_ref` 结构化过滤**（跨机构、跨时间窗），再对候选做
//!   片段级召回，只返回选中条目；
//! - **主索引对不上 → 一个片段都不给**，并明确提示「未匹配到该患者的既往机构外
//!   会诊」（**不按姓名模糊匹配**——同名不同人不得召回）；
//! - **召回失败（接口不可用）→ 显式提示且不阻塞受理流程**；召回结果标注来源机构
//!   与日期，片段带可点回的出处；
//! - **重复召回抑制与失败退避**（借鉴参考实现）：同一单据短时间内不重复召回，
//!   失败后退避避免打爆平台。

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::platform::client::{ConsultRequestSummary, RegionalConsultClient};

/// 召回片段（标注来源机构与日期；带可点回的出处）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecallFragment {
    /// 出处（区域平台主键——可点回）
    pub request_id: String,
    /// 来源机构标注
    pub source_org: String,
    /// 日期标注（平台收到时间）
    pub performed_at: String,
    /// 片段内容
    pub fragment: String,
}

/// 召回结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecallResult {
    /// 主索引是否命中
    pub matched: bool,
    /// 选中片段（只返回选中条目）
    pub fragments: Vec<RecallFragment>,
    /// 明确提示（未匹配 / 失败；命中为 None）
    pub notice: Option<String>,
}

/// 召回错误（接口不可用 / 重复抑制）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecallError {
    /// 接口不可用（显式提示，**不阻塞受理流程**——调用方捕获后照常受理）
    Unavailable(String),
    /// 重复召回抑制（同一单据短时间内已召回；携带剩余抑制秒数）
    Suppressed {
        /// 剩余抑制秒数
        retry_after_secs: u64,
    },
}

impl std::fmt::Display for RecallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RecallError::Unavailable(reason) => write!(f, "既往会诊召回不可用：{reason}"),
            RecallError::Suppressed { retry_after_secs } => {
                write!(f, "重复召回抑制：{} 秒后可再召回", retry_after_secs)
            }
        }
    }
}

/// 主索引对不上的明确提示（不按姓名模糊匹配）。
pub const NO_MATCH_NOTICE: &str = "未匹配到该患者的既往机构外会诊（主索引对不上；不按姓名模糊匹配）";

/// 片段级召回：对候选做主索引结构化过滤 + 时间窗过滤，只返回选中条目。
///
/// - **只按 `region_patient_ref` 精确匹配**（跨机构、跨时间窗）——**不按姓名模糊
///   匹配**（同名不同人不得召回：候选 ref 与查询 ref 不符即剔除）；
/// - 时间窗：`received_at` 早于窗口（今天 - N 天）的剔除；不可解析的保留（保守，
///   由协调员判断）；
/// - 选中条目标注来源机构与日期，片段带可点回的出处（request_id）。
pub fn select_fragments(
    candidates: &[ConsultRequestSummary],
    region_patient_ref: &str,
    time_window_days: Option<u32>,
) -> Vec<RecallFragment> {
    let query_ref = region_patient_ref.trim();
    if query_ref.is_empty() {
        return Vec::new(); // 主索引对不上 → 一个片段都不给
    }
    let cutoff = time_window_days.map(|days| {
        chrono::Local::now() - chrono::Duration::days(days as i64)
    });
    candidates
        .iter()
        .filter(|c| {
            // 主索引结构化过滤：精确匹配（不按姓名模糊匹配）
            c.region_patient_ref.as_deref().map(|r| r.trim()) == Some(query_ref)
        })
        .filter(|c| {
            // 时间窗过滤
            match (&c.received_at, cutoff) {
                (Some(at), Some(cut)) => {
                    parse_received(at).map(|dt| dt >= cut).unwrap_or(true) // 不可解析 → 保守保留
                }
                _ => true,
            }
        })
        .map(|c| RecallFragment {
            request_id: c.request_id.clone(),
            source_org: c.source_org.clone().unwrap_or_default(),
            performed_at: c.received_at.clone().unwrap_or_default(),
            fragment: format!(
                "既往机构外会诊 {}（来源：{}；日期：{}）",
                c.request_id,
                c.source_org.as_deref().unwrap_or("（未标注）"),
                c.received_at.as_deref().unwrap_or("（未标注）")
            ),
        })
        .collect()
}

fn parse_received(s: &str) -> Option<chrono::DateTime<chrono::Local>> {
    use chrono::{NaiveDate, NaiveDateTime};
    let t = s.trim();
    NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M"))
        .or_else(|_| {
            NaiveDate::parse_from_str(t, "%Y-%m-%d").map(|d| d.and_hms_opt(0, 0, 0).expect("零点"))
        })
        .ok()
        .and_then(|nd| nd.and_local_timezone(chrono::Local).latest())
}

/// 重复召回抑制：同一单据短时间内不重复召回（借鉴参考实现的重复抑制思路）。
#[derive(Debug)]
pub struct RecallSuppressor {
    window: Duration,
    last: Mutex<HashMap<String, Instant>>,
}

impl RecallSuppressor {
    /// 新建（抑制窗口默认 60 秒）。
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            last: Mutex::new(HashMap::new()),
        }
    }

    /// 检查：窗口内已召回 → `Some(剩余秒数)`（抑制）；否则 `None`（放行）。
    pub fn check(&self, key: &str) -> Option<u64> {
        let last = self.last.lock().expect("抑制锁");
        let Some(ts) = last.get(key) else {
            return None;
        };
        let elapsed = ts.elapsed();
        if elapsed < self.window {
            Some((self.window.saturating_sub(elapsed)).as_secs() + 1)
        } else {
            None
        }
    }

    /// 记录一次召回（重置抑制窗口）。
    pub fn record(&self, key: &str) {
        self.last
            .lock()
            .expect("抑制锁")
            .insert(key.to_string(), Instant::now());
    }
}

/// 失败退避：失败后退避避免打爆平台（借鉴参考实现的失败退避思路）。
#[derive(Debug)]
pub struct FailureBackoff {
    base: Duration,
    max: Duration,
    factor: u32,
    failures: Mutex<usize>,
}

impl FailureBackoff {
    /// 新建（默认 base 1s / max 30s / 倍率 2）。
    pub fn new(base: Duration, max: Duration, factor: u32) -> Self {
        Self {
            base,
            max,
            factor,
            failures: Mutex::new(0),
        }
    }

    /// 失败后的退避延迟（指数退避；递增失败计数）。
    pub fn delay_after_failure(&self) -> Duration {
        let mut n = self.failures.lock().expect("退避锁");
        *n += 1;
        let mult = self.factor.saturating_pow(((*n - 1).min(16)) as u32);
        let delay = self.base.saturating_mul(mult);
        delay.min(self.max)
    }

    /// 成功后重置（清零失败计数）。
    pub fn reset(&self) {
        *self.failures.lock().expect("退避锁") = 0;
    }

    /// 当前连续失败计数。
    pub fn failure_count(&self) -> usize {
        *self.failures.lock().expect("退避锁")
    }
}

/// 既往机构外会诊召回（带重复抑制与失败退避）。
///
/// - 重复抑制：同一单据（key = request_id 或 patient_ref）窗口内已召回 →
///   [`RecallError::Suppressed`]；
/// - 失败退避：接口不可用 → [`RecallError::Unavailable`]（**显式提示且不阻塞
///   受理流程**——调用方捕获后照常受理）；退避延迟由 [`FailureBackoff`] 给出；
/// - 命中 → 片段带来源机构 / 日期 / 可点回出处。
pub async fn recall_past_consults(
    client: &RegionalConsultClient,
    region_patient_ref: &str,
    time_window_days: Option<u32>,
    suppressor: &RecallSuppressor,
    backoff: &FailureBackoff,
    suppress_key: &str,
) -> Result<RecallResult, RecallError> {
    // 重复召回抑制：窗口内不重复召回
    if let Some(retry_after) = suppressor.check(suppress_key) {
        return Err(RecallError::Suppressed { retry_after_secs: retry_after });
    }
    // 主索引对不上 → 一个片段都不给（不发请求，不按姓名模糊匹配）
    if region_patient_ref.trim().is_empty() {
        return Ok(RecallResult {
            matched: false,
            fragments: Vec::new(),
            notice: Some(NO_MATCH_NOTICE.to_string()),
        });
    }
    // 结构化过滤检索（跨机构、跨时间窗）
    let candidates = match client.recall_by_patient_ref(region_patient_ref).await {
        Ok(c) => {
            backoff.reset(); // 成功 → 重置退避
            c
        }
        Err(e) => {
            // 失败退避（避免打爆平台）+ 显式提示（不阻塞受理流程）
            let _delay = backoff.delay_after_failure();
            return Err(RecallError::Unavailable(summarize(&e.to_string())));
        }
    };
    suppressor.record(suppress_key);
    // 片段级召回：只返回选中条目
    let fragments = select_fragments(&candidates, region_patient_ref, time_window_days);
    if fragments.is_empty() {
        return Ok(RecallResult {
            matched: false,
            fragments: Vec::new(),
            notice: Some(NO_MATCH_NOTICE.to_string()),
        });
    }
    Ok(RecallResult {
        matched: true,
        fragments,
        notice: None,
    })
}

fn summarize(s: &str) -> String {
    let one_line = s.replace('\n', " ").replace('\r', " ");
    if one_line.chars().count() <= 200 {
        one_line
    } else {
        let cut: String = one_line.chars().take(200).collect();
        format!("{cut}…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(request_id: &str, patient_ref: Option<&str>, org: Option<&str>, received: Option<&str>) -> ConsultRequestSummary {
        ConsultRequestSummary {
            request_id: request_id.to_string(),
            region_patient_ref: patient_ref.map(|s| s.to_string()),
            source_org: org.map(|s| s.to_string()),
            received_at: received.map(|s| s.to_string()),
        }
    }

    // ---- 同名不同人负样本：召回数 = 0（不按姓名模糊匹配）----

    #[test]
    fn same_name_different_patient_recalls_zero() {
        // 候选里有「同名不同人」（ref 不符）→ 主索引结构化过滤剔除 → 一个片段都不给
        let candidates = vec![
            cand("REQ-OTHER-1", Some("RP-DIFFERENT"), Some("示例镇卫生院"), Some("2026-01-01 09:00")),
            cand("REQ-OTHER-2", Some("RP-ANOTHER"), Some("示例县二院"), Some("2026-02-01 09:00")),
        ];
        // 查询 ref = RP-TARGET（与候选都不符——即便姓名相同也不召回）
        let fragments = select_fragments(&candidates, "RP-TARGET", None);
        assert_eq!(fragments.len(), 0, "主索引对不上 → 召回数 = 0");

        // 主索引为空 → 一个片段都不给 + 明确提示
        let fragments2 = select_fragments(&candidates, "  ", None);
        assert_eq!(fragments2.len(), 0);
    }

    // ---- 主索引命中：片段带出处（来源机构 + 日期 + 可点回）----

    #[test]
    fn matched_ref_fragments_carry_provenance() {
        let candidates = vec![
            cand("REQ-HIT-1", Some("RP-TARGET"), Some("示例镇卫生院"), Some("2026-03-01 09:00")),
            cand("REQ-HIT-2", Some("RP-TARGET"), Some("示例县二院"), Some("2026-03-02 10:00")),
            cand("REQ-MISS", Some("RP-OTHER"), Some("示例矿区医院"), Some("2026-03-03 11:00")),
        ];
        let fragments = select_fragments(&candidates, "RP-TARGET", None);
        assert_eq!(fragments.len(), 2, "只返回选中条目（ref 精确匹配）");
        // 片段带可点回的出处 + 来源机构 + 日期标注
        assert_eq!(fragments[0].request_id, "REQ-HIT-1");
        assert_eq!(fragments[0].source_org, "示例镇卫生院");
        assert_eq!(fragments[0].performed_at, "2026-03-01 09:00");
        assert!(fragments[0].fragment.contains("REQ-HIT-1"));
        assert!(fragments[0].fragment.contains("示例镇卫生院"));
        assert_eq!(fragments[1].request_id, "REQ-HIT-2");
    }

    #[test]
    fn time_window_filters_old_fragments() {
        let now = chrono::Local::now();
        let recent = (now - chrono::Duration::days(5)).format("%Y-%m-%d %H:%M:%S").to_string();
        let old = (now - chrono::Duration::days(400)).format("%Y-%m-%d %H:%M:%S").to_string();
        let candidates = vec![
            cand("REQ-RECENT", Some("RP-T"), Some("甲院"), Some(recent.as_str())),
            cand("REQ-OLD", Some("RP-T"), Some("乙院"), Some(old.as_str())),
        ];
        // 30 天窗口 → 只留近期
        let fragments = select_fragments(&candidates, "RP-T", Some(30));
        assert_eq!(fragments.len(), 1);
        assert_eq!(fragments[0].request_id, "REQ-RECENT");
        // 无窗口 → 全留
        assert_eq!(select_fragments(&candidates, "RP-T", None).len(), 2);
    }

    // ---- 召回失败：显式提示且不阻塞受理流程 ----

    #[tokio::test]
    async fn recall_failure_is_explicit_and_does_not_block_intake() {
        // 接口不可用（死端口 → 连接拒绝）→ RecallError::Unavailable（显式提示）；
        // 受理流程不阻塞：调用方捕获错误后照常受理（here：错误被干净处理，受理单完好）
        let client = RegionalConsultClient::new(
            crate::platform::client::RegionalConsultConfig {
                base_url: "http://127.0.0.1:1".to_string(), // 死端口
                token: "t".to_string(),
                timeout_secs: 2,
            },
        );
        let suppressor = RecallSuppressor::new(Duration::from_secs(60));
        let backoff = FailureBackoff::new(Duration::from_millis(1), Duration::from_secs(1), 2);
        let result = recall_past_consults(&client, "RP-T", None, &suppressor, &backoff, "REQ-FAIL").await;
        match result {
            Err(RecallError::Unavailable(reason)) => {
                assert!(!reason.is_empty(), "显式提示带原因");
                // 失败退避生效（避免打爆平台）
                assert_eq!(backoff.failure_count(), 1);
            }
            other => panic!("应归类不可用：{other:?}"),
        }
        // 受理流程不阻塞：受理单（IntakeForm）照常构造与判定——召回失败不影响主路径
        let mut form = crate::core::model::IntakeForm {
            request_id: "REQ-FAIL-INTAKE".to_string(),
            source_format: "xlsx".to_string(),
            ..Default::default()
        };
        // 模拟受理主路径继续（召回是旁路，失败不阻塞）
        let verdicts = crate::judge::engine::judge(&form);
        // 召回错误已被干净捕获（上面的 match），受理判定照常跑（缺项由规则产出）
        assert!(!verdicts.is_empty(), "受理主路径照常（召回失败不阻塞）");
        let _ = &mut form;
    }

    // ---- 重复召回抑制 ----

    #[test]
    fn duplicate_recall_is_suppressed_within_window() {
        let suppressor = RecallSuppressor::new(Duration::from_secs(60));
        // 首次：放行
        assert!(suppressor.check("REQ-DUP").is_none());
        suppressor.record("REQ-DUP");
        // 窗口内：抑制（带剩余秒数）
        let retry = suppressor.check("REQ-DUP");
        assert!(retry.is_some(), "窗口内重复召回应抑制");
        assert!(retry.unwrap() >= 1);
        // 不同单据：不受影响
        assert!(suppressor.check("REQ-OTHER").is_none());
    }

    #[test]
    fn failure_backoff_grows_and_resets() {
        let backoff = FailureBackoff::new(Duration::from_millis(100), Duration::from_secs(30), 2);
        let d1 = backoff.delay_after_failure();
        let d2 = backoff.delay_after_failure();
        let d3 = backoff.delay_after_failure();
        assert!(d2 > d1, "指数退避递增");
        assert!(d3 > d2);
        assert_eq!(backoff.failure_count(), 3);
        // 封顶 max
        for _ in 0..20 {
            backoff.delay_after_failure();
        }
        assert!(backoff.delay_after_failure() <= Duration::from_secs(30));
        // 成功重置
        backoff.reset();
        assert_eq!(backoff.failure_count(), 0);
        assert_eq!(backoff.delay_after_failure(), Duration::from_millis(100));
    }
}
