//! 适应症与拟邀请科室目录语义比对（任务 33 · 目录外显式拒识）。
//!
//! 基层写的适应症常常和本院的科室目录对不上。**对不上就标「目录外 · 待人工
//! 确认」，不强行映射到最相近的科室**。
//!
//! - 语义比对经 [`ServiceMatchHook`]（任务 49 接 ModelGateway；网关不可达时
//!   降级为目录字面匹配——完全包含 / 前缀匹配，并标「字面匹配 · 语义未参与」）；
//! - 候选科室只允许从目录枚举里选，目录外名称剔除并标「目录外 · 待人工确认」；
//! - 比对结果与「拟邀请医师专业」字段交叉核对：不一致 → 产「科室与专业不一致」
//!   结论（供 R1 五要素判定引用），保留双方原值；
//! - 目录版本随配置加载（`CONSULT_DEPT_CATALOG`），条目带版本号，结论记录所用
//!   目录版本便于回溯。

use crate::core::model::IntakeForm;
use crate::model::gateway::{self, MergeRequest, ModelConfig, ModelGateway};
use crate::model::audit::{AuditConfig, AuditLogger};

/// 科室目录环境变量位。
pub const ENV_DEPT_CATALOG: &str = "CONSULT_DEPT_CATALOG";

/// 一条科室目录条目（带版本号）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeptEntry {
    /// 标准科室名
    pub name: String,
    /// 别名（基层写法）
    pub aliases: Vec<String>,
    /// 条目版本（随目录加载）
    pub entry_version: String,
}

/// 科室目录（带版本；随配置加载）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeptCatalog {
    /// 目录版本
    pub version: String,
    /// 是否内置替身
    pub builtin: bool,
    /// 条目
    pub entries: Vec<DeptEntry>,
}

impl DeptCatalog {
    /// 内置科室目录（脱敏替身：与样本工厂专业池同构）。
    pub fn builtin() -> Self {
        Self {
            version: "builtin-dept-2026.12".to_string(),
            builtin: true,
            entries: vec![
                dept("肾内科", &["肾脏内科", "肾病科", "肾内"]),
                dept("心血管内科", &["心内科", "心脏病科"]),
                dept("呼吸内科", &["肺内科", "呼吸科"]),
                dept("内分泌科", &["内分泌"]),
                dept("消化内科", &["胃肠内科", "消化科"]),
                dept("神经内科", &["神内科"]),
            ],
        }
    }

    /// 从配置加载；未配置 → 内置替身 + notices 留痕。
    pub fn load(path: Option<&str>) -> Result<(Self, Vec<String>), String> {
        let mut notices = Vec::new();
        match path.filter(|p| !p.trim().is_empty()) {
            Some(p) => {
                let text = std::fs::read_to_string(p)
                    .map_err(|e| format!("读取科室目录 {} 失败：{e}", p))?;
                #[derive(serde::Deserialize)]
                struct CatFile {
                    version: String,
                    entries: Vec<EntryFile>,
                }
                #[derive(serde::Deserialize)]
                struct EntryFile {
                    name: String,
                    #[serde(default)]
                    aliases: Vec<String>,
                    #[serde(default)]
                    entry_version: Option<String>,
                }
                let f: CatFile = serde_json::from_str(&text)
                    .map_err(|e| format!("科室目录 {} 不合契约：{e}", p))?;
                notices.push(format!("科室目录已加载：{p}（版本 {}）", f.version));
                let entries = f
                    .entries
                    .into_iter()
                    .map(|e| DeptEntry {
                        name: e.name,
                        aliases: e.aliases,
                        entry_version: e
                            .entry_version
                            .unwrap_or_else(|| f.version.clone()),
                    })
                    .collect();
                Ok((
                    Self {
                        version: f.version,
                        builtin: false,
                        entries,
                    },
                    notices,
                ))
            }
            None => {
                notices.push(format!(
                    "未配置 {ENV_DEPT_CATALOG}（本院科室目录）——使用内置替身目录（版本 {}）；目录外科室一律拒识不强行映射",
                    Self::builtin().version
                ));
                Ok((Self::builtin(), notices))
            }
        }
    }

    /// 目录内查科室（标准名或别名精确匹配）。
    pub fn find(&self, name: &str) -> Option<&DeptEntry> {
        let t = name.trim();
        self.entries
            .iter()
            .find(|e| e.name == t || e.aliases.iter().any(|a| a == t))
    }
}

fn dept(name: &str, aliases: &[&str]) -> DeptEntry {
    DeptEntry {
        name: name.to_string(),
        aliases: aliases.iter().map(|s| s.to_string()).collect(),
        entry_version: "builtin-dept-2026.12".to_string(),
    }
}

/// 语义比对候选（模型结构化输出：科室 + 置信 + 依据）。
#[derive(Debug, Clone, PartialEq)]
pub struct DeptCandidate {
    /// 候选科室名
    pub dept: String,
    /// 置信（0.0–1.0）
    pub confidence: f64,
    /// 依据（模型给出的比对理由）
    pub basis: String,
}

/// 比对钩子：`适应症文本 → 候选科室列表`（任务 49 接 ModelGateway）。
pub type ServiceMatchHook<'a> = &'a dyn Fn(&str) -> Vec<DeptCandidate>;

/// 相似度区间（置信分档）。
fn similarity_band(confidence: f64) -> &'static str {
    if confidence >= 0.85 {
        "0.85-1.00（高）"
    } else if confidence >= 0.6 {
        "0.60-0.85（中）"
    } else {
        "0.00-0.60（低 · 建议人工复核）"
    }
}

/// 比对结果。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServiceMatchResult {
    /// 匹配到的目录内科室（None = 目录外或无候选）
    pub matched_dept: Option<String>,
    /// 匹配依据（目录条目 + 相似度区间）
    pub basis: Option<String>,
    /// 是否经模型（false = 字面匹配降级，语义未参与）
    pub via_model: bool,
    /// 目录外拒识：模型候选不在目录内 → 剔除并标记（不强行映射到最相近科室）
    pub out_of_catalog: Vec<String>,
    /// 是否需人工确认
    pub needs_manual: bool,
    /// 标注文案
    pub note: Option<String>,
    /// 所用目录版本（回溯）
    pub catalog_version: String,
}

/// 适应症与科室目录语义比对。
///
/// - `hook` 有值 → 模型候选 → 目录核对（目录内取置信最高者；目录外剔除拒识）；
/// - `hook` None → 字面匹配降级（完全包含 / 前缀匹配，标「字面匹配 · 语义未参与」）；
/// - 目录外 / 无候选 → 「目录外 · 待人工确认」或「未匹配到科室」，不强行映射。
pub fn match_service(
    indication: &str,
    catalog: &DeptCatalog,
    hook: Option<ServiceMatchHook<'_>>,
) -> ServiceMatchResult {
    let mut out = ServiceMatchResult {
        catalog_version: catalog.version.clone(),
        ..Default::default()
    };
    let text = indication.trim();
    if text.is_empty() {
        out.needs_manual = true;
        out.note = Some("适应症为空 · 未匹配到科室 · 待人工确认".to_string());
        return out;
    }

    match hook {
        Some(h) => {
            let candidates = h(text);
            out.via_model = true;
            // 目录核对：候选只允许从目录枚举里选
            let in_catalog: Vec<&DeptCandidate> = candidates
                .iter()
                .filter(|c| catalog.find(&c.dept).is_some())
                .collect();
            out.out_of_catalog = candidates
                .iter()
                .filter(|c| catalog.find(&c.dept).is_none())
                .map(|c| c.dept.clone())
                .collect();
            if let Some(best) = in_catalog
                .into_iter()
                .max_by(|a, b| a.confidence.partial_cmp(&b.confidence).unwrap_or(std::cmp::Ordering::Equal))
            {
                let entry = catalog.find(&best.dept).expect("已核对在目录内");
                out.matched_dept = Some(entry.name.clone());
                out.basis = Some(format!(
                    "目录条目：{}（别名 {}；条目版本 {}）；相似度区间：{}；模型依据：{}",
                    entry.name,
                    if entry.aliases.is_empty() {
                        "（无）".to_string()
                    } else {
                        entry.aliases.join("、")
                    },
                    entry.entry_version,
                    similarity_band(best.confidence),
                    best.basis
                ));
                if best.confidence < 0.6 {
                    out.needs_manual = true;
                    out.note = Some("低置信匹配 · 待人工确认".to_string());
                }
            } else {
                // 全部目录外或无候选 → 拒识不强行映射
                out.needs_manual = true;
                out.note = Some(if out.out_of_catalog.is_empty() {
                    "未匹配到目录内科室 · 待人工确认".to_string()
                } else {
                    format!(
                        "目录外 · 待人工确认（模型候选 {} 不在本院科室目录内，已剔除；不强行映射到最相近科室）",
                        out.out_of_catalog.join("、")
                    )
                });
            }
        }
        None => {
            // 字面匹配降级：完全包含 / 前缀匹配（标「字面匹配 · 语义未参与」）
            let mut literal_hits: Vec<&DeptEntry> = Vec::new();
            for entry in &catalog.entries {
                let names = std::iter::once(&entry.name).chain(entry.aliases.iter());
                for n in names {
                    if text.contains(n) || (n.starts_with(text) && !text.is_empty()) {
                        literal_hits.push(entry);
                        break;
                    }
                }
            }
            out.via_model = false;
            if literal_hits.len() == 1 {
                let entry = literal_hits[0];
                out.matched_dept = Some(entry.name.clone());
                out.basis = Some(format!(
                    "目录条目：{}（条目版本 {}）；字面匹配 · 语义未参与 · 待人工确认",
                    entry.name, entry.entry_version
                ));
                out.needs_manual = true;
                out.note = Some("字面匹配 · 语义未参与 · 待人工确认".to_string());
            } else if literal_hits.is_empty() {
                out.needs_manual = true;
                out.note = Some(
                    "未匹配到目录内科室（字面匹配降级 · 语义未参与）· 待人工确认".to_string(),
                );
            } else {
                out.needs_manual = true;
                out.note = Some(format!(
                    "字面匹配多候选（{}）· 语义未参与 · 待人工确认",
                    literal_hits
                        .iter()
                        .map(|e| e.name.as_str())
                        .collect::<Vec<_>>()
                        .join("、")
                ));
            }
        }
    }
    out
}

/// 科室与专业不一致结论（保留双方原值，供 R1 五要素判定引用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecialtyMismatch {
    /// 比对匹配到的科室
    pub matched_dept: String,
    /// 拟邀请医师专业（原值）
    pub physician_specialty: String,
    /// 说明
    pub note: String,
}

/// 交叉核对：比对结果与「拟邀请医师专业」字段；不一致 → 产结论（保留双方原值）。
pub fn cross_check_specialty(
    match_result: &ServiceMatchResult,
    physician_specialty: Option<&str>,
) -> Option<SpecialtyMismatch> {
    let dept = match_result.matched_dept.as_deref()?;
    let specialty = physician_specialty?.trim();
    if specialty.is_empty() {
        return None; // 专业缺失由 R1 五要素判定承接，不在本层产不一致
    }
    if dept == specialty {
        return None;
    }
    Some(SpecialtyMismatch {
        matched_dept: dept.to_string(),
        physician_specialty: specialty.to_string(),
        note: format!(
            "科室与专业不一致：适应症比对匹配「{dept}」，拟邀请医师专业为「{specialty}」（双方原值保留，供 R1 判定引用）"
        ),
    })
}

/// 把比对应用到受理单：产人工确认提示与不一致结论（不直接改写专业字段——
/// 字段改写属确认闸门后的动作，任务 53）。
pub fn apply_service_match_to_form(
    form: &mut IntakeForm,
    catalog: &DeptCatalog,
    hook: Option<ServiceMatchHook<'_>>,
) -> (ServiceMatchResult, Option<SpecialtyMismatch>, Vec<String>) {
    // 适应症文本：病历摘要承载（任务 32 的 record_summary 为自由文本来源）
    let indication = form
        .invitation
        .record_summary
        .as_deref()
        .unwrap_or("");
    let result = match_service(indication, catalog, hook);
    let mismatch = cross_check_specialty(&result, form.invitation.invited_physician.specialty.as_deref());
    let mut notices = Vec::new();
    if let Some(note) = &result.note {
        notices.push(format!("适应症科室比对：{note}（目录版本 {}）", result.catalog_version));
    }
    if let Some(mm) = &mismatch {
        notices.push(mm.note.clone());
    }
    (result, mismatch, notices)
}

// ---------------------------------------------------------------- 网关语义比对（任务 49）

/// 科室语义比对的确定性 system prompt（温度 0 由 build_request_body 保证）。
pub const DEPT_MATCH_SYSTEM_PROMPT: &str = "你是跨机构会诊受理系统的科室比对协办器。任务：把适应症文本语义比对到本院科室目录，输出结构化候选科室 + 置信 + 依据。纪律：候选科室只允许从给定目录枚举里选；目录外名称不要输出；不产出诊疗意见；不推进任何状态。输出 JSON：{\"candidates\": [{\"dept\": \"...\", \"confidence\": 0.0, \"basis\": \"...\"}]}。";

/// 科室候选结构化输出 schema（候选只允许从目录枚举里选——schema 约束 dept 为字符串，
/// 目录核对在 match_service 内做：目录外剔除并标「目录外 · 待人工确认」）。
pub fn dept_candidate_schema() -> serde_json::Value {
    use serde_json::json;
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["candidates"],
        "properties": {
            "candidates": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["dept", "confidence", "basis"],
                    "properties": {
                        "dept": { "type": "string", "minLength": 1 },
                        "confidence": { "type": "number" },
                        "basis": { "type": "string" }
                    }
                }
            }
        }
    })
}

/// 解析模型输出的候选科室（结构化候选 + 置信 + 依据）。
fn parse_dept_candidates(data: &serde_json::Value) -> Vec<DeptCandidate> {
    data.get("candidates")
        .and_then(|c| c.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let dept = item.get("dept")?.as_str()?.to_string();
                    let confidence = item.get("confidence")?.as_f64().unwrap_or(0.0);
                    let basis = item
                        .get("basis")
                        .and_then(|b| b.as_str())
                        .unwrap_or("")
                        .to_string();
                    Some(DeptCandidate {
                        dept,
                        confidence,
                        basis,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 科室目录语义比对走 ModelGateway（任务 49）：温度 0 + 结构化候选科室 + 依据。
///
/// - 网关正常 → 模型候选 → 目录核对（目录内取置信最高；**目录外剔除并标
///   「目录外 · 待人工确认」**，不强行映射）；
/// - **网关不可用 → 降级为目录字面匹配**（完全包含 / 前缀匹配），标注
///   「字面匹配 · 语义未参与」（界面与缺项条目可见，联动任务 46 紫标）；
/// - 每次语义比对的调用元数据进审计表（目录版本 + 模型结果可回放，任务 45）。
pub async fn match_service_via_gateway(
    gateway: &dyn ModelGateway,
    indication: &str,
    catalog: &DeptCatalog,
    config: &ModelConfig,
    request_id: &str,
) -> ServiceMatchResult {
    let req = MergeRequest {
        system: DEPT_MATCH_SYSTEM_PROMPT.to_string(),
        prompt: indication.to_string(),
        schema: dept_candidate_schema(),
        expected_fields: vec!["candidates".to_string()],
    };
    match gateway::call_with_correction(gateway, &req, request_id, config).await {
        Ok(resp) => {
            // 审计：调用元数据进审计表（目录版本 + 模型结果可回放）
            audit_call(catalog, indication, &resp, request_id);
            let candidates = parse_dept_candidates(&resp.data);
            // 模型候选 → 目录核对（目录内/外拒识在 match_service 内）
            let cands = candidates.clone();
            let hook = |_: &str| cands.clone();
            match_service(indication, catalog, Some(&hook))
        }
        Err(e) => {
            // 网关不可用 → 字面匹配降级 + 标注「字面匹配 · 语义未参与」
            let mut result = match_service(indication, catalog, None);
            let note = format!(
                "{}（网关不可用降级：{}；紫标见任务 46）",
                result.note.take().unwrap_or_else(|| "字面匹配 · 语义未参与".to_string()),
                e.summary()
            );
            result.note = Some(note);
            result
        }
    }
}

/// 审计落盘：元数据 + 目录版本（提示摘录）+ 模型结果（响应摘录），脱敏后入表。
fn audit_call(
    catalog: &DeptCatalog,
    indication: &str,
    resp: &gateway::MergeResponse,
    request_id: &str,
) {
    let cfg = AuditConfig::from_env();
    let logger = AuditLogger::new(cfg);
    // 提示摘录带目录版本（回放是哪一版目录）；响应摘录为模型结果（哪一次模型结果）
    let prompt_with_version = format!(
        "[目录版本 {}] 适应症：{}",
        catalog.version, indication
    );
    let _ = logger.log_call(
        &resp.metadata,
        &prompt_with_version,
        &resp.data.to_string(),
    );
    let _ = request_id; // metadata 已带 request_id
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> DeptCatalog {
        DeptCatalog::builtin()
    }

    // ---- 用例组 1：目录内匹配 ----

    #[test]
    fn in_catalog_match_with_basis_and_version() {
        let c = catalog();
        let hook = |_t: &str| {
            vec![
                DeptCandidate {
                    dept: "肾内科".to_string(),
                    confidence: 0.9,
                    basis: "适应症为肾脏疾病评估".to_string(),
                },
                DeptCandidate {
                    dept: "心血管内科".to_string(),
                    confidence: 0.3,
                    basis: "合并高血压".to_string(),
                },
            ]
        };
        let r = match_service("患者慢性肾脏病，需肾内科评估透析通路。", &c, Some(&hook));
        assert!(r.via_model);
        assert_eq!(r.matched_dept.as_deref(), Some("肾内科"), "取置信最高者");
        let basis = r.basis.expect("应有匹配依据");
        assert!(basis.contains("目录条目：肾内科"), "依据带目录条目：{basis}");
        assert!(basis.contains("相似度区间：0.85-1.00（高）"), "依据带相似度区间：{basis}");
        assert!(basis.contains(&c.version), "结论记录目录版本");
        assert!(!r.needs_manual);
        assert!(r.out_of_catalog.is_empty());
    }

    // ---- 用例组 2：目录外拒识（不强行映射）----

    #[test]
    fn out_of_catalog_is_rejected_not_forced() {
        let c = catalog();
        let hook = |_t: &str| {
            vec![DeptCandidate {
                dept: "实验医学科".to_string(), // 目录外
                confidence: 0.88,
                basis: "疑似".to_string(),
            }]
        };
        let r = match_service("患者需实验医学科协助。", &c, Some(&hook));
        assert!(r.matched_dept.is_none(), "目录外不得映射");
        assert_eq!(r.out_of_catalog, vec!["实验医学科"]);
        assert!(r.needs_manual);
        let note = r.note.expect("应有标注");
        assert!(note.contains("目录外"));
        assert!(note.contains("待人工确认"));
        assert!(note.contains("不强行映射"), "拒识口径要写明：{note}");
    }

    // ---- 用例组 3：科室与专业不一致 ----

    #[test]
    fn specialty_cross_check_reports_mismatch_with_both_values() {
        let c = catalog();
        let hook = |_t: &str| {
            vec![DeptCandidate {
                dept: "肾内科".to_string(),
                confidence: 0.9,
                basis: "肾脏病评估".to_string(),
            }]
        };
        let r = match_service("患者慢性肾脏病。", &c, Some(&hook));
        // 拟邀请医师专业 = 心血管内科 → 不一致
        let mm = cross_check_specialty(&r, Some("心血管内科")).expect("应产出不一致结论");
        assert_eq!(mm.matched_dept, "肾内科");
        assert_eq!(mm.physician_specialty, "心血管内科", "双方原值保留");
        assert!(mm.note.contains("科室与专业不一致"));
        // 一致 → 无结论
        assert!(cross_check_specialty(&r, Some("肾内科")).is_none());
        // 专业缺失 → 不在本层产不一致（R1 承接）
        assert!(cross_check_specialty(&r, None).is_none());
    }

    // ---- 字面匹配降级（网关不可达 / 未接入）----

    #[test]
    fn literal_fallback_without_model_is_marked() {
        let c = catalog();
        // hook None → 字面匹配：文本含「心内科」别名 → 命中心血管内科
        let r = match_service("患者心悸需心内科会诊。", &c, None);
        assert!(!r.via_model);
        assert_eq!(r.matched_dept.as_deref(), Some("心血管内科"));
        assert!(r.needs_manual, "字面匹配必须标待人工确认");
        assert!(r.note.as_deref().unwrap().contains("语义未参与"));
        // 无命中 → 未匹配 + 待人工确认
        let r2 = match_service("完全无关的适应症描述。", &c, None);
        assert!(r2.matched_dept.is_none());
        assert!(r2.needs_manual);
    }

    // ---- 应用到受理单 ----

    #[test]
    fn apply_to_form_surfaces_notices() {
        let c = catalog();
        let mut form = IntakeForm {
            request_id: "REQ-SM-0001".to_string(),
            source_format: "xlsx".to_string(),
            invitation: crate::core::model::Invitation {
                record_summary: Some("患者慢性肾脏病，需上级医院专科意见。".to_string()),
                invited_physician: crate::core::model::InvitedPhysician {
                    specialty: Some("肾内科".to_string()),
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        };
        let hook = |_t: &str| {
            vec![DeptCandidate {
                dept: "肾内科".to_string(),
                confidence: 0.9,
                basis: "肾脏病".to_string(),
            }]
        };
        let (result, mismatch, _notices) = apply_service_match_to_form(&mut form, &c, Some(&hook));
        assert_eq!(result.matched_dept.as_deref(), Some("肾内科"));
        assert!(mismatch.is_none(), "专业一致不产结论");
        // 不一致场景
        form.invitation.invited_physician.specialty = Some("神经内科".to_string());
        let (_, mismatch2, notices2) = apply_service_match_to_form(&mut form, &c, Some(&hook));
        assert!(mismatch2.is_some());
        assert!(notices2.iter().any(|n| n.contains("科室与专业不一致")));
    }

    // ---- 配置加载 ----

    #[test]
    fn catalog_load_fallback() {
        let (c, notices) = DeptCatalog::load(None).unwrap();
        assert!(c.builtin);
        assert!(notices.iter().any(|n| n.contains("内置替身")));
        assert!(DeptCatalog::load(Some("/nonexistent/dept.json")).is_err());
        // 条目带版本号
        assert!(!c.entries[0].entry_version.is_empty());
    }

    // ---- 任务 49：网关语义比对 + 降级 + 审计 ----

    use crate::model::gateway::{CallMetadata, MergeResponse};

    /// 罐头响应网关：正常返回候选科室，或返回错误（降级用例）。
    struct CannedGateway {
        result: std::sync::Mutex<Option<Result<MergeResponse, crate::model::gateway::ModelError>>>,
        calls: std::sync::atomic::AtomicUsize,
    }

    impl CannedGateway {
        fn ok(data: serde_json::Value) -> Self {
            Self {
                result: std::sync::Mutex::new(Some(Ok(MergeResponse {
                    data,
                    metadata: CallMetadata {
                        request_id: "REQ-SM-GW".to_string(),
                        model: "test-model".to_string(),
                        prompt_hash: "ph".to_string(),
                        schema_hash: "sh".to_string(),
                        attempts: 1,
                        latency_ms: 5,
                        token_in: 10,
                        token_out: 5,
                        validation_issues: 0,
                        result: "ok".to_string(),
                    },
                }))),
                calls: std::sync::atomic::AtomicUsize::new(0),
            }
        }
        fn err() -> Self {
            Self {
                result: std::sync::Mutex::new(Some(Err(
                    crate::model::gateway::ModelError::Server {
                        status: 503,
                        endpoint: "http://x/v1".to_string(),
                        model: "test-model".to_string(),
                        attempts: 1,
                        summary: "unavailable".to_string(),
                    },
                ))),
                calls: std::sync::atomic::AtomicUsize::new(0),
            }
        }
    }

    impl crate::model::gateway::ModelGateway for CannedGateway {
        fn name(&self) -> &'static str {
            "canned-test"
        }
        fn call<'a>(
            &'a self,
            _req: &'a MergeRequest,
            request_id: &'a str,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<MergeResponse, crate::model::gateway::ModelError>> + Send + 'a>,
        > {
            Box::pin(async move {
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut resp = self.result.lock().unwrap().take().unwrap_or_else(|| Err(
                    crate::model::gateway::ModelError::Server {
                        status: 503,
                        endpoint: "http://x/v1".to_string(),
                        model: "m".to_string(),
                        attempts: 1,
                        summary: "exhausted".to_string(),
                    },
                ));
                // 模拟真实网关：元数据 request_id 由调用方传入（审计回放可关联）
                if let Ok(r) = &mut resp {
                    r.metadata.request_id = request_id.to_string();
                }
                resp
            })
        }
    }

    fn gw_config() -> crate::model::gateway::ModelConfig {
        crate::model::gateway::ModelConfig {
            base_url: "http://127.0.0.1:9/v1".to_string(),
            api_key: None,
            model: "test-model".to_string(),
            timeout_secs: 60,
            connect_timeout_secs: 10,
            max_correction_retries: 0, // 加速：单次调用
        }
    }

    #[tokio::test]
    async fn gateway_normal_matches_with_basis() {
        // 网关正常：模型候选（目录内）→ 匹配 + 依据（目录条目 + 相似度区间）+ 经模型
        let c = DeptCatalog::builtin();
        let gw = CannedGateway::ok(serde_json::json!({
            "candidates": [
                {"dept": "肾内科", "confidence": 0.9, "basis": "适应症为肾脏疾病评估"},
                {"dept": "心血管内科", "confidence": 0.3, "basis": "合并高血压"}
            ]
        }));
        let r = match_service_via_gateway(
            &gw,
            "患者慢性肾脏病，需肾内科评估透析通路。",
            &c,
            &gw_config(),
            "REQ-SM-GW-1",
        )
        .await;
        assert!(r.via_model);
        assert_eq!(r.matched_dept.as_deref(), Some("肾内科"), "取置信最高者");
        let basis = r.basis.expect("应有依据");
        assert!(basis.contains("目录条目：肾内科"));
        assert!(basis.contains("相似度区间"));
        assert!(!r.needs_manual);
    }

    #[tokio::test]
    async fn gateway_unreachable_falls_back_to_literal() {
        // 网关不可达 → 字面匹配降级 + 标注「字面匹配 · 语义未参与」（界面与缺项条目可见）
        let c = DeptCatalog::builtin();
        let gw = CannedGateway::err();
        let r = match_service_via_gateway(
            &gw,
            "患者心悸需心内科会诊。",
            &c,
            &gw_config(),
            "REQ-SM-GW-2",
        )
        .await;
        assert!(!r.via_model, "降级态非模型产出");
        assert_eq!(r.matched_dept.as_deref(), Some("心血管内科"), "字面匹配仍可用");
        let note = r.note.expect("应有降级标注");
        assert!(note.contains("字面匹配"), "{note}");
        assert!(note.contains("语义未参与"), "{note}");
        assert!(note.contains("网关不可用降级"), "{note}");
    }

    #[tokio::test]
    async fn gateway_out_of_catalog_name_rejected() {
        // 模型返回目录外名称 → 剔除并标「目录外 · 待人工确认」（不强行映射）
        let c = DeptCatalog::builtin();
        let gw = CannedGateway::ok(serde_json::json!({
            "candidates": [{"dept": "实验医学科", "confidence": 0.88, "basis": "疑似"}]
        }));
        let r = match_service_via_gateway(
            &gw,
            "患者需实验医学科协助。",
            &c,
            &gw_config(),
            "REQ-SM-GW-3",
        )
        .await;
        assert!(r.matched_dept.is_none(), "目录外不得映射");
        assert_eq!(r.out_of_catalog, vec!["实验医学科"]);
        assert!(r.needs_manual);
        let note = r.note.expect("应有标注");
        assert!(note.contains("目录外"), "{note}");
        assert!(note.contains("待人工确认"), "{note}");
        assert!(note.contains("不强行映射"), "{note}");
    }

    #[tokio::test]
    async fn gateway_call_audited_with_catalog_version() {
        // 调用元数据进审计表：目录版本 + 模型结果可回放（任务 45 脱敏入表）
        let dir = std::env::temp_dir().join(format!("consult-sm-audit-{}", std::process::id()));
        std::env::set_var("CONSULT_AUDIT_DIR", dir.join("audit"));
        std::env::set_var("CONSULT_AUDIT_DB", dir.join("audit.db"));
        // 注：不动 MAX_SHARDS / SQLITE_KEEP（避免与 audit.rs 配置测试竞态；
        // 本测试断言与分片数/保留窗口无关）

        let c = DeptCatalog::builtin();
        let gw = CannedGateway::ok(serde_json::json!({
            "candidates": [{"dept": "肾内科", "confidence": 0.9, "basis": "肾脏病"}]
        }));
        let _r = match_service_via_gateway(
            &gw,
            "患者慢性肾脏病。",
            &c,
            &gw_config(),
            "REQ-SM-GW-4",
        )
        .await;

        // 审计分片存在且带目录版本 + 模型结果
        let shard = dir.join("audit").join("audit-000001.jsonl");
        assert!(shard.exists(), "审计分片应落盘");
        let line = std::fs::read_to_string(&shard).expect("读分片");
        assert!(line.contains(&c.version), "目录版本可回放：{line}");
        assert!(line.contains("肾内科"), "模型结果可回放：{line}");
        assert!(line.contains("REQ-SM-GW-4"), "request_id 入审计");
        // SQLite 审计表亦有记录
        let logger = AuditLogger::new(AuditConfig::from_env());
        assert!(logger.sqlite_count().expect("查询") >= 1);

        // 清理
        std::fs::remove_dir_all(&dir).ok();
        std::env::remove_var("CONSULT_AUDIT_DIR");
        std::env::remove_var("CONSULT_AUDIT_DB");
    }
}
