//! 区域平台 REST 客户端（读侧四端点 + 错误语义分级）。
//!
//! 写侧（decisions / reminders / response）在任务 52 / 54 落地；
//! 契约（含幂等语义 `Idempotency-Key: {request_id}:{seq}`）见 `docs/api-contract.md`。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::core::model::{Decision, IntakeForm, InvitedPhysician, Invitation, LabItem};

use super::errors::{self, FinalError, PendingQueue, RetryPolicy, SharedPendingQueue};

/// 配置缺失时的显式错误（凭据位全部来自环境变量）。
pub const ENV_BASE_URL: &str = "REGIONAL_CONSULT_BASE_URL";
pub const ENV_TOKEN: &str = "REGIONAL_CONSULT_TOKEN";
pub const ENV_TIMEOUT_SECS: &str = "REGIONAL_CONSULT_TIMEOUT_SECS";

/// 平台对接配置（凭据位：一律环境变量，无硬编码）。
#[derive(Debug, Clone)]
pub struct RegionalConsultConfig {
    /// 平台基址（如 https://regional.example-hospital.gov.cn）
    pub base_url: String,
    /// Bearer 凭据
    pub token: String,
    /// 单请求超时（秒），默认 30
    pub timeout_secs: u64,
}

impl RegionalConsultConfig {
    /// 从环境变量读配置；缺失 → 显式 [`PlatformError::ConfigMissing`]。
    pub fn from_env() -> Result<Self, PlatformError> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// 以查找函数读配置（测试可注入假查找，不动进程环境变量）。
    pub fn from_lookup<F: Fn(&str) -> Option<String>>(lookup: F) -> Result<Self, PlatformError> {
        let base_url = lookup(ENV_BASE_URL).filter(|s| !s.trim().is_empty()).ok_or_else(|| {
            PlatformError::ConfigMissing(format!(
                "环境变量 {ENV_BASE_URL} 未配置（区域平台基址；样例见 .env.example）"
            ))
        })?;
        let token = lookup(ENV_TOKEN).filter(|s| !s.trim().is_empty()).ok_or_else(|| {
            PlatformError::ConfigMissing(format!(
                "环境变量 {ENV_TOKEN} 未配置（区域平台 Bearer 凭据；只从环境变量读，不落盘不硬编码）"
            ))
        })?;
        let timeout_secs = lookup(ENV_TIMEOUT_SECS)
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|s| *s > 0)
            .unwrap_or(30);
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            token,
            timeout_secs,
        })
    }
}

/// 平台错误分类（与 `docs/api-contract.md` 错误码语义一一对应）。
#[derive(Debug, Clone, thiserror::Error)]
pub enum PlatformError {
    /// 配置缺失（环境变量没配）——不重试
    #[error("平台配置缺失：{0}")]
    ConfigMissing(String),
    /// 401 / 403 凭据失效——提示重配凭据，**不重试**
    #[error("平台凭据失效（{status}）：请重配 REGIONAL_CONSULT_TOKEN 后重试；本错误不自动重试")]
    Unauthorized {
        /// HTTP 状态码
        status: u16,
    },
    /// 404 不存在——**指名缺失的 request_id / att_id**
    ///
    /// 404 语义细分（任务 21）：申请不存在 / 附件不存在 错误码与文案不同；
    /// 既往为空是合法结果（空列表），**不是错误**——读失败与读不到必须区分。
    #[error("平台资源不存在（{kind}：{id}）")]
    NotFound {
        /// 资源种类（申请 / 附件）
        kind: NotFoundKind,
        /// 缺失的具体 id
        id: String,
    },
    /// 409 幂等冲突（同 key 不同 body）——不覆盖既有记录
    #[error("平台幂等冲突（409）：同 Idempotency-Key 不同请求体，既有回执未被覆盖——{0}")]
    Conflict(String),
    /// 422 / 返回体不合契约——格式不合
    #[error("平台返回不合契约（{status}）：{summary}")]
    InvalidResponse {
        /// HTTP 状态码
        status: u16,
        /// 响应摘要（截断 200 字符，不含患者可识别明细）
        summary: String,
    },
    /// 超时 / 5xx——可退避重试（任务 21：≤3 次后显式挂起，不改状态）
    #[error("平台不可达（{reason}）：可退避重试，仍败则显式挂起")]
    Unreachable {
        /// 原因描述
        reason: String,
    },
}

impl PlatformError {
    /// 是否可重试（429/5xx/超时可退避；401/403/404/409/422/配置缺失不重试）。
    pub fn retryable(&self) -> bool {
        matches!(self, PlatformError::Unreachable { .. })
    }

    /// 机器可判码。
    pub fn code(&self) -> &'static str {
        match self {
            PlatformError::ConfigMissing(_) => "E_CONFIG_MISSING",
            PlatformError::Unauthorized { .. } => "E_UNAUTHORIZED",
            PlatformError::NotFound {
                kind: NotFoundKind::Request,
                ..
            } => "E_NOT_FOUND_REQUEST",
            PlatformError::NotFound {
                kind: NotFoundKind::Attachment,
                ..
            } => "E_NOT_FOUND_ATTACHMENT",
            PlatformError::Conflict(_) => "E_CONFLICT",
            PlatformError::InvalidResponse { .. } => "E_INVALID_RESPONSE",
            PlatformError::Unreachable { .. } => "E_UNREACHABLE",
        }
    }
}

/// 404 资源种类（申请不存在 / 附件不存在：错误码与文案不同）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotFoundKind {
    /// 申请（consult request）不存在
    Request,
    /// 附件（attachment）不存在
    Attachment,
}

impl std::fmt::Display for NotFoundKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotFoundKind::Request => write!(f, "申请"),
            NotFoundKind::Attachment => write!(f, "附件"),
        }
    }
}

// ---------------------------------------------------------------- 响应 DTO（契约见 docs/api-contract.md）

/// 待受理列表 / 既往召回的条目摘要。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ConsultRequestSummary {
    /// 区域平台主键
    pub request_id: String,
    /// 区域患者主索引
    #[serde(default)]
    pub region_patient_ref: Option<String>,
    /// 来源机构
    #[serde(default)]
    pub source_org: Option<String>,
    /// 平台收到时间
    #[serde(default)]
    pub received_at: Option<String>,
}

/// 单件详情（含五要素 / 检验 / 诊断 / 准入 / 附件元数据）。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ConsultRequestDetail {
    pub request_id: String,
    #[serde(default)]
    pub region_patient_ref: Option<String>,
    #[serde(default)]
    pub source_org: Option<String>,
    #[serde(default)]
    pub received_at: Option<String>,
    #[serde(default)]
    pub invitation: Option<InvitationDto>,
    #[serde(default)]
    pub decision: Option<String>,
    #[serde(default)]
    pub return_reason: Option<String>,
    #[serde(default)]
    pub response: Option<ResponseDto>,
    #[serde(default)]
    pub lab_items: Vec<LabItemDto>,
    #[serde(default)]
    pub diagnosis: Option<DiagnosisDto>,
    #[serde(default)]
    pub admission: Option<AdmissionDto>,
    /// 附件元数据（任务 36 的附件结构进入 IntakeForm 后在此对齐）
    #[serde(default)]
    pub attachments: Vec<AttachmentMeta>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct InvitationDto {
    #[serde(default)]
    pub invitation_reason: Option<String>,
    #[serde(default)]
    pub purpose: Option<String>,
    #[serde(default)]
    pub schedule: Option<String>,
    #[serde(default)]
    pub record_summary: Option<String>,
    #[serde(default)]
    pub invited_physician: Option<PhysicianDto>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct PhysicianDto {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub specialty: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ResponseDto {
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub author_role: Option<String>,
    #[serde(default)]
    pub signature_present: Option<bool>,
    #[serde(default)]
    pub report_attached: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct LabItemDto {
    #[serde(default)]
    pub item_name: Option<String>,
    #[serde(default)]
    pub item_code: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub ref_range: Option<String>,
    #[serde(default)]
    pub org: Option<String>,
    #[serde(default)]
    pub performed_at: Option<String>,
    #[serde(default)]
    pub report_no: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct DiagnosisDto {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct AdmissionDto {
    #[serde(default)]
    pub agreement_present: Option<bool>,
    #[serde(default)]
    pub realname_verified: Option<bool>,
    #[serde(default)]
    pub informed_consent: Option<bool>,
}

/// 附件元数据。
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct AttachmentMeta {
    /// 附件 id（404 时指名此 id）
    pub att_id: String,
    /// 种类（agreement / realname / consent / lab_report / other）
    #[serde(default)]
    pub kind: Option<String>,
    /// 来源机构
    #[serde(default)]
    pub source_org: Option<String>,
    /// 收到时间
    #[serde(default)]
    pub received_at: Option<String>,
    /// 字节数
    #[serde(default)]
    pub size_bytes: Option<u64>,
    /// 内容（base64；读列表与摘要接口不携带）
    #[serde(default)]
    pub content_base64: Option<String>,
}

/// 列表响应包络。
#[derive(Debug, Clone, Deserialize)]
pub struct ListEnvelope {
    #[serde(default)]
    pub requests: Vec<ConsultRequestSummary>,
}

/// 错误响应包络（契约：所有非 2xx 带此结构）。
#[derive(Debug, Clone, Deserialize)]
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ErrorBody {
    pub code: String,
    #[serde(default)]
    pub message: Option<String>,
    /// 404 时平台回指的具体 id（客户端同时以请求参数指名）
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub att_id: Option<String>,
}

impl ConsultRequestDetail {
    /// DTO → 统一内部结构 `IntakeForm`（四路取数产出同一结构）。
    ///
    /// 来源标记：`source_format = "regional-rest"`；
    /// `alias_resolution` / `unit_conversion_applied` 留空（归并层任务 10–33 落地后填充）；
    /// 附件元数据随任务 36 的附件结构进入 IntakeForm（当前保留在 DTO 上）。
    pub fn to_intake_form(&self) -> IntakeForm {
        let inv = self.invitation.clone().unwrap_or_default();
        let phys = inv.invited_physician.unwrap_or_default();
        let resp = self.response.clone().unwrap_or_default();
        let diag = self.diagnosis.clone().unwrap_or_default();
        let adm = self.admission.clone().unwrap_or_default();
        IntakeForm {
            request_id: self.request_id.clone(),
            region_patient_ref: self.region_patient_ref.clone(),
            source_org: self.source_org.clone(),
            received_at: self.received_at.clone(),
            invitation: Invitation {
                invitation_reason: inv.invitation_reason,
                purpose: inv.purpose,
                schedule: inv.schedule,
                record_summary: inv.record_summary,
                invited_physician: InvitedPhysician {
                    name: phys.name,
                    specialty: phys.specialty,
                    title: phys.title,
                },
            },
            decision: self.decision.as_deref().and_then(|d| match d {
                "accept" => Some(Decision::Accept),
                "return_for_completion" => Some(Decision::ReturnForCompletion),
                _ => None, // 越界决定值不静默改写（schema 层会报出）
            }),
            return_reason: self.return_reason.clone(),
            response_author: resp.author,
            author_role: resp.author_role,
            signature_present: resp.signature_present,
            report_attached: resp.report_attached,
            lab_items: self
                .lab_items
                .iter()
                .map(|l| LabItem {
                    item_name: l.item_name.clone(),
                    item_code: l.item_code.clone(),
                    value: l.value.clone(),
                    unit: l.unit.clone(),
                    ref_range: l.ref_range.clone(),
                    org: l.org.clone(),
                    performed_at: l.performed_at.clone(),
                    report_no: l.report_no.clone(),
                    unit_split_applied: None, // 平台侧字段已分列，无同格拆分
                })
                .collect(),
            diagnosis_name: diag.name,
            diagnosis_code: diag.code,
            agreement_present: adm.agreement_present,
            realname_verified: adm.realname_verified,
            informed_consent: adm.informed_consent,
            source_format: "regional-rest".to_string(),
            alias_resolution: vec![],
            unit_conversion_applied: vec![],
        }
    }
}

// ---------------------------------------------------------------- 客户端

/// 区域平台客户端（读侧四端点）。
pub struct RegionalConsultClient {
    cfg: RegionalConsultConfig,
    http: reqwest::Client,
}

impl RegionalConsultClient {
    /// 以给定配置构造（测试注入替身基址用）。
    pub fn new(cfg: RegionalConsultConfig) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(cfg.timeout_secs))
            .build()
            .expect("reqwest client 构造（rustls 内置根证书）");
        Self { cfg, http }
    }

    /// 从环境变量构造。
    pub fn from_env() -> Result<Self, PlatformError> {
        Ok(Self::new(RegionalConsultConfig::from_env()?))
    }

    /// 平台基址（写回 / 催办拼 URL 用；测试注入替身基址）。
    pub fn base_url(&self) -> &str {
        &self.cfg.base_url
    }

    /// GET /api/v1/consult-requests?status=pending —— 待受理列表。
    pub async fn list_pending(&self) -> Result<Vec<ConsultRequestSummary>, PlatformError> {
        let url = format!("{}/api/v1/consult-requests", self.cfg.base_url);
        let resp = self
            .get_authenticated(&url, &[("status", "pending")])
            .await?;
        let envelope: ListEnvelope = self.parse_json(resp).await?;
        Ok(envelope.requests)
    }

    /// GET /api/v1/consult-requests/{request_id} —— 单件详情。
    pub async fn get_request(&self, request_id: &str) -> Result<ConsultRequestDetail, PlatformError> {
        let url = format!(
            "{}/api/v1/consult-requests/{}",
            self.cfg.base_url,
            urlencode(request_id)
        );
        let resp = self.get_authenticated(&url, &[]).await?;
        self.parse_json(resp).await
    }

    /// GET /api/v1/consult-requests/{request_id}/attachments/{att_id} —— 附件。
    pub async fn get_attachment(
        &self,
        request_id: &str,
        att_id: &str,
    ) -> Result<AttachmentMeta, PlatformError> {
        let url = format!(
            "{}/api/v1/consult-requests/{}/attachments/{}",
            self.cfg.base_url,
            urlencode(request_id),
            urlencode(att_id)
        );
        let resp = self.get_authenticated(&url, &[]).await?;
        self.parse_json(resp).await
    }

    /// GET /api/v1/consult-requests?patient_ref={ref} —— 既往机构外会诊召回。
    ///
    /// 既往为空是**合法结果**（空列表，不是错误）；读失败与读不到必须区分。
    pub async fn recall_by_patient_ref(
        &self,
        patient_ref: &str,
    ) -> Result<Vec<ConsultRequestSummary>, PlatformError> {
        let url = format!("{}/api/v1/consult-requests", self.cfg.base_url);
        let resp = self
            .get_authenticated(&url, &[("patient_ref", patient_ref)])
            .await?;
        let envelope: ListEnvelope = self.parse_json(resp).await?;
        Ok(envelope.requests)
    }

    /// 带凭据 POST JSON（任务 52 写回 decisions / 任务 54 催办 reminders 用）。
    ///
    /// `idempotency_key` 有值时附 `Idempotency-Key` 头；非 2xx 按契约错误语义
    /// 分级（复用 [`classify_error`]：401/403 不可重试、429/5xx 可退避）。
    pub async fn post_json_authenticated(
        &self,
        url: &str,
        body: &serde_json::Value,
        idempotency_key: Option<&str>,
    ) -> Result<reqwest::Response, PlatformError> {
        let mut req = self.http.post(url).bearer_auth(&self.cfg.token).json(body);
        if let Some(key) = idempotency_key.filter(|k| !k.trim().is_empty()) {
            req = req.header("Idempotency-Key", key);
        }
        let resp = req.send().await.map_err(|e| {
            let reason = e.to_string();
            PlatformError::Unreachable {
                reason: summarize(&reason, 200),
            }
        })?;
        let status = resp.status().as_u16();
        if (200..=299).contains(&status) {
            return Ok(resp);
        }
        let req_path = resp.url().path().to_string();
        let text = resp.text().await.unwrap_or_default();
        Err(classify_error(status, &req_path, &text))
    }

    // ---- 内部：带凭据 GET + 错误语义分级 ----

    async fn get_authenticated(
        &self,
        url: &str,
        query: &[(&str, &str)],
    ) -> Result<reqwest::Response, PlatformError> {
        let mut req = self.http.get(url).bearer_auth(&self.cfg.token);
        if !query.is_empty() {
            req = req.query(query);
        }
        let resp = req.send().await.map_err(|e| {
            // 超时 / DNS / 连接 / TLS → 可退避重试类
            let reason = e.to_string();
            PlatformError::Unreachable {
                reason: summarize(&reason, 200),
            }
        })?;
        let status = resp.status().as_u16();
        if (200..=299).contains(&status) {
            return Ok(resp);
        }
        // 非 2xx：读一次响应体，按契约错误语义分级（不静默兜底）
        let req_path = resp.url().path().to_string();
        let text = resp.text().await.unwrap_or_default();
        Err(classify_error(status, &req_path, &text))
    }

    async fn parse_json<T: serde::de::DeserializeOwned>(
        &self,
        resp: reqwest::Response,
    ) -> Result<T, PlatformError> {
        let status = resp.status().as_u16();
        let text = resp.text().await.map_err(|e| PlatformError::InvalidResponse {
            status,
            summary: summarize(&format!("响应体读取失败：{e}"), 200),
        })?;
        serde_json::from_str::<T>(&text).map_err(|e| PlatformError::InvalidResponse {
            status,
            summary: summarize(&format!("响应体解析失败：{e}"), 200),
        })
    }
}

/// 非 2xx 响应 → 平台错误分类（`docs/api-contract.md` 错误码语义）。
fn classify_error(status: u16, path: &str, text: &str) -> PlatformError {
    let envelope: Option<ErrorEnvelope> = serde_json::from_str(text).ok();
    match status {
        401 | 403 => PlatformError::Unauthorized { status },
        // 404：优先用错误体里的 id，其次用请求路径里的 id（客户端指名缺失资源）
        404 => {
            let body_id = envelope.as_ref().and_then(|e| {
                e.error
                    .att_id
                    .clone()
                    .or_else(|| e.error.request_id.clone())
            });
            let path_id = path.rsplit('/').next().unwrap_or("").to_string();
            let id = body_id.filter(|s| !s.is_empty()).unwrap_or(path_id);
            let kind = if path.contains("/attachments/") {
                NotFoundKind::Attachment
            } else {
                NotFoundKind::Request
            };
            PlatformError::NotFound { kind, id }
        }
        409 => {
            let msg = envelope
                .map(|e| e.error.message.unwrap_or_default())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| summarize(text, 200));
            PlatformError::Conflict(msg)
        }
        400 | 422 => PlatformError::InvalidResponse {
            status,
            summary: summarize(text, 200),
        },
        429 | 500..=599 => PlatformError::Unreachable {
            reason: format!("HTTP {status}：{}", summarize(text, 160)),
        },
        other => PlatformError::InvalidResponse {
            status: other,
            summary: summarize(text, 200),
        },
    }
}

/// 截断摘要（错误信息不带患者可识别明细：只留状态与结构信息）。
fn summarize(s: &str, max: usize) -> String {
    let one_line = s.replace('\n', " ").replace('\r', " ");
    if one_line.chars().count() <= max {
        one_line
    } else {
        let cut: String = one_line.chars().take(max).collect();
        format!("{cut}…")
    }
}

/// 路径段 URL 编码（保守：非 ASCII 字母数字与 -._~ 一律百分号编码）。
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// ---------------------------------------------------------------- 平台网关（任务 21：退避重试 + 显式挂起）

/// 带退避重试与显式挂起的平台网关。
///
/// 业务层经此访问平台（不直接碰裸客户端）：不可重试错误立即返回结构化
/// [`FinalError`]；可重试错误指数退避 ≤3 次，第 4 次仍失败 → **显式挂起**
/// （写挂起队列保留原始请求与 payload，单据留在待受理，不静默改状态）。
pub struct PlatformGateway {
    client: RegionalConsultClient,
    policy: RetryPolicy,
    pending: SharedPendingQueue,
}

impl PlatformGateway {
    /// 以给定策略与挂起队列路径构造（测试注入快速策略用）。
    pub fn new(
        client: RegionalConsultClient,
        policy: RetryPolicy,
        pending_path: Option<std::path::PathBuf>,
    ) -> Self {
        Self {
            client,
            policy,
            pending: Arc::new(Mutex::new(PendingQueue::open(pending_path))),
        }
    }

    /// 从环境变量构造（默认退避策略 + `data/pending_queue.json` 挂起队列；
    /// 挂起队列路径可用 `CONSULT_PENDING_QUEUE` 覆盖）。
    pub fn from_env() -> Result<Self, PlatformError> {
        let client = RegionalConsultClient::from_env()?;
        let pending_path = std::env::var("CONSULT_PENDING_QUEUE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("data/pending_queue.json"));
        Ok(Self::new(client, RetryPolicy::default(), Some(pending_path)))
    }

    /// 挂起队列句柄（任务 54 的重试动作与导出按此进行）。
    pub fn pending_queue(&self) -> SharedPendingQueue {
        Arc::clone(&self.pending)
    }

    /// 当前退避策略（只读，供核对）。
    pub fn policy(&self) -> &RetryPolicy {
        &self.policy
    }

    /// 待受理列表（带退避重试）。
    pub async fn list_pending(&self) -> Result<Vec<ConsultRequestSummary>, FinalError> {
        let endpoint = "GET /api/v1/consult-requests?status=pending".to_string();
        let payload = serde_json::json!({"query": {"status": "pending"}});
        errors::run_with_retry(
            &self.policy,
            &endpoint,
            "GET",
            None,
            payload,
            &self.pending,
            |_| self.client.list_pending(),
        )
        .await
    }

    /// 单件详情（带退避重试）。
    pub async fn get_request(&self, request_id: &str) -> Result<ConsultRequestDetail, FinalError> {
        let endpoint = format!("GET /api/v1/consult-requests/{request_id}");
        let payload = serde_json::json!({"path": {"request_id": request_id}});
        errors::run_with_retry(
            &self.policy,
            &endpoint,
            "GET",
            Some(request_id),
            payload,
            &self.pending,
            |_| self.client.get_request(request_id),
        )
        .await
    }

    /// 附件（带退避重试；404 指名具体 att_id）。
    pub async fn get_attachment(
        &self,
        request_id: &str,
        att_id: &str,
    ) -> Result<AttachmentMeta, FinalError> {
        let endpoint = format!("GET /api/v1/consult-requests/{request_id}/attachments/{att_id}");
        let payload =
            serde_json::json!({"path": {"request_id": request_id, "att_id": att_id}});
        errors::run_with_retry(
            &self.policy,
            &endpoint,
            "GET",
            Some(request_id),
            payload,
            &self.pending,
            |_| self.client.get_attachment(request_id, att_id),
        )
        .await
    }

    /// 既往召回（带退避重试；**既往为空是合法结果**，空列表直接成功）。
    pub async fn recall_by_patient_ref(
        &self,
        patient_ref: &str,
    ) -> Result<Vec<ConsultRequestSummary>, FinalError> {
        let endpoint = format!("GET /api/v1/consult-requests?patient_ref={patient_ref}");
        let payload = serde_json::json!({"query": {"patient_ref": patient_ref}});
        errors::run_with_retry(
            &self.policy,
            &endpoint,
            "GET",
            None,
            payload,
            &self.pending,
            |_| self.client.recall_by_patient_ref(patient_ref),
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_missing_is_explicit_error() {
        // 凭据位缺失 → 显式配置错误，不静默兜底
        let err = RegionalConsultConfig::from_lookup(|_| None).unwrap_err();
        assert!(matches!(err, PlatformError::ConfigMissing(_)));
        assert_eq!(err.code(), "E_CONFIG_MISSING");
        assert!(err.to_string().contains(ENV_BASE_URL));

        // 只配了 base_url 缺 token → 同样显式报错
        let err = RegionalConsultConfig::from_lookup(|k| {
            if k == ENV_BASE_URL {
                Some("https://example.invalid".to_string())
            } else {
                None
            }
        })
        .unwrap_err();
        assert!(err.to_string().contains(ENV_TOKEN));
    }

    #[test]
    fn config_reads_env_with_defaults() {
        let cfg = RegionalConsultConfig::from_lookup(|k| match k {
            ENV_BASE_URL => Some("https://example.invalid/".to_string()),
            ENV_TOKEN => Some("tok".to_string()),
            _ => None,
        })
        .unwrap();
        assert_eq!(cfg.base_url, "https://example.invalid", "尾斜杠应被去掉");
        assert_eq!(cfg.timeout_secs, 30, "超时默认 30s");

        let cfg = RegionalConsultConfig::from_lookup(|k| match k {
            ENV_BASE_URL => Some("https://example.invalid".to_string()),
            ENV_TOKEN => Some("tok".to_string()),
            ENV_TIMEOUT_SECS => Some("15".to_string()),
            _ => None,
        })
        .unwrap();
        assert_eq!(cfg.timeout_secs, 15);
    }

    #[test]
    fn error_retryability_follows_policy() {
        // 401/403/404/409/422/配置缺失不重试；超时/5xx/传输可退避（任务 21 接入退避层）
        assert!(!PlatformError::Unauthorized { status: 401 }.retryable());
        assert!(
            !PlatformError::NotFound {
                kind: NotFoundKind::Request,
                id: "R1".into()
            }
            .retryable()
        );
        assert!(!PlatformError::Conflict("x".into()).retryable());
        assert!(
            !PlatformError::InvalidResponse {
                status: 422,
                summary: "x".into()
            }
            .retryable()
        );
        assert!(!PlatformError::ConfigMissing("x".into()).retryable());
        assert!(PlatformError::Unreachable {
            reason: "timeout".into()
        }
        .retryable());
    }

    #[test]
    fn not_found_carries_specific_id() {
        let e = PlatformError::NotFound {
            kind: NotFoundKind::Attachment,
            id: "ATT-404".to_string(),
        };
        let msg = e.to_string();
        assert!(msg.contains("ATT-404"), "404 必须指名缺失的 id：{msg}");
        assert!(msg.contains("附件"), "附件不存在的文案要区别于申请：{msg}");
        assert_eq!(e.code(), "E_NOT_FOUND_ATTACHMENT");
        let e2 = PlatformError::NotFound {
            kind: NotFoundKind::Request,
            id: "REQ-404".to_string(),
        };
        assert!(e2.to_string().contains("申请"));
        assert_eq!(e2.code(), "E_NOT_FOUND_REQUEST");
    }

    #[test]
    fn urlencode_preserves_safe_chars() {
        assert_eq!(urlencode("REQ-0001"), "REQ-0001");
        assert_eq!(urlencode("a b"), "a%20b");
        assert_eq!(urlencode("中文"), "%E4%B8%AD%E6%96%87");
    }

    #[test]
    fn summarize_truncates_and_collapses_newlines() {
        let s = summarize(&"a\nb".repeat(200), 50);
        assert!(s.chars().count() <= 51);
        assert!(!s.contains('\n'));
    }

    #[test]
    fn dto_to_intake_form_maps_all_fields() {
        let detail: ConsultRequestDetail = serde_json::from_str(
            r#"{
            "request_id": "REQ-1",
            "region_patient_ref": "RP-1",
            "source_org": "示例镇卫生院",
            "received_at": "2026-03-12 08:00",
            "invitation": {
                "invitation_reason": "事由", "purpose": "目的", "schedule": "时间",
                "record_summary": "摘要",
                "invited_physician": {"name": "甲", "specialty": "肾内科", "title": "副主任医师"}
            },
            "decision": "accept",
            "lab_items": [{"item_name": "血清肌酐", "value": "96", "unit": "umol/L",
                           "org": "示例镇卫生院", "performed_at": "2026-03-11", "report_no": "RPT-1"}],
            "diagnosis": {"name": "慢性肾脏病", "code": "N18.9"},
            "admission": {"agreement_present": true, "realname_verified": true, "informed_consent": true}
        }"#,
        )
        .unwrap();
        let form = detail.to_intake_form();
        assert_eq!(form.request_id, "REQ-1");
        assert_eq!(form.decision, Some(Decision::Accept));
        assert_eq!(form.lab_items.len(), 1);
        assert_eq!(form.lab_items[0].item_name.as_deref(), Some("血清肌酐"));
        assert_eq!(form.diagnosis_code.as_deref(), Some("N18.9"));
        assert_eq!(form.agreement_present, Some(true));
        assert_eq!(form.source_format, "regional-rest");
        // 越界决定值不静默改写
        let bad: ConsultRequestDetail = serde_json::from_str(
            r#"{"request_id": "REQ-2", "decision": "maybe"}"#,
        )
        .unwrap();
        assert_eq!(bad.to_intake_form().decision, None);
    }

    #[test]
    fn error_envelope_parses_contract_shape() {
        let e: ErrorEnvelope = serde_json::from_str(
            r#"{"error": {"code": "NOT_FOUND", "message": "申请不存在", "request_id": "REQ-X"}}"#,
        )
        .unwrap();
        assert_eq!(e.error.code, "NOT_FOUND");
        assert_eq!(e.error.request_id.as_deref(), Some("REQ-X"));
    }
}
