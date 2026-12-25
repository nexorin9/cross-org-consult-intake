//! 结构化输出 schema 强制 + 问题清单（任务 42）。
//!
//! 用受理单同款 JSON Schema 校验器强制模型输出（`core::schema::validate_against`，
//! 校验语义对齐参考实现的 Ajv 配置：**coerceTypes=false / removeAdditional=false /
//! useDefaults=false**）：
//!
//! - 不合规时返回问题清单：每条带 **JSON Pointer 路径 + keyword + message**，
//!   可直接定位到字段；
//! - **schema hash 与 prompt hash 记入调用元数据**，保证同一版 schema 下判定
//!   可复现；
//! - 问题清单**原样回灌**给模型做纠正（[`build_correction_request`]）——业务层
//!   拿到的是结构化错误而非原始字符串；
//! - 类型不符 / 缺必填 / 多余字段三型反例各有测试断言。

use serde_json::Value;

use super::gateway::{MergeRequest, SchemaIssue};

/// 把 core 的 ValidationIssue 转成 model 层 SchemaIssue（同构字段直转）。
fn to_schema_issue(issues: Vec<crate::core::schema::ValidationIssue>) -> Vec<SchemaIssue> {
    issues
        .into_iter()
        .map(|i| SchemaIssue {
            path: i.path,
            keyword: i.keyword,
            message: i.message,
        })
        .collect()
}

/// 强制校验模型输出：合规 → 空清单；不合规 → 问题清单（JSON Pointer + keyword + message）。
///
/// Ajv 对齐语义：
/// - **coerceTypes=false**——`"96"`（字符串）不满足 `number` → type 问题（不强制转换）；
/// - **removeAdditional=false**——`additionalProperties: false` 下的多余字段 →
///   additionalProperties 问题（不静默移除，原样报出）；
/// - **useDefaults=false**——缺必填字段 → required 问题（不填默认值）。
pub fn validate_model_output(output: &Value, schema: &Value) -> Vec<SchemaIssue> {
    to_schema_issue(crate::core::schema::validate_against(output, schema))
}

/// schema hash（同一版 schema 判定可复现；sha256）。
pub fn schema_hash(schema: &Value) -> String {
    super::openai_compat::sha256_hex(&schema.to_string())
}

/// prompt hash（system + user 拼接；sha256）。
pub fn prompt_hash(system: &str, prompt: &str) -> String {
    super::openai_compat::sha256_hex(&format!("{system}\u{1}{prompt}"))
}

/// 构造纠正请求（任务 43 的纠正回灌）：问题清单**原样回灌** + 上一版原文，
/// 同一输入与同一问题清单 → 纠正请求体完全一致（温度 0 由
/// [`super::openai_compat::build_request_body`] 保证）。
///
/// 返回的 MergeRequest 保留原 schema 与期望字段（纠正的是输出格式，不是口径）。
pub fn build_correction_request(
    original: &MergeRequest,
    issues: &[SchemaIssue],
    last_output: &str,
) -> MergeRequest {
    // 问题清单原样回灌（JSON 序列化，业务层拿到结构化错误而非原始字符串）
    let issues_json = serde_json::to_string_pretty(issues).unwrap_or_else(|_| "[]".to_string());
    let system = format!(
        "{}\n\n你上一次输出不合 schema，问题清单如下（原样回灌，逐条纠正）：\n{issues_json}\n\n纪律：只纠正格式不合之处，不编造材料里没有的信息；输出仍须满足同一 schema。",
        original.system
    );
    let prompt = format!(
        "{}\n\n你上一次输出（原文）：\n{last_output}",
        original.prompt
    );
    MergeRequest {
        system,
        prompt,
        schema: original.schema.clone(),
        expected_fields: original.expected_fields.clone(),
    }
}

/// 归并输出的标准 schema（候选项目键 + 置信 + 依据；任务 46/48 的白名单口径）。
///
/// `additionalProperties: false`——越界字段被报出并计数（任务 48 剔除口径），
/// 不静默移除。
pub fn merge_output_schema() -> Value {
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
                    "required": ["key", "confidence", "basis"],
                    "properties": {
                        "key": { "type": "string", "minLength": 1 },
                        "confidence": { "type": "number", "minimum": 0, "maximum": 1 },
                        "basis": { "type": "string" },
                        "source_fragment": { "type": ["string", "null"] }
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        merge_output_schema()
    }

    // ---- 三型反例：类型不符 / 缺必填 / 多余字段 ----

    #[test]
    fn type_mismatch_produces_pathed_issue() {
        // coerceTypes=false："0.9"（字符串）不满足 number → type 问题（不强制转换）
        let output = json!({"candidates": [{"key": "LAB-CREA-01", "confidence": "0.9", "basis": "依据"}]});
        let issues = validate_model_output(&output, &schema());
        assert!(!issues.is_empty());
        let type_issue = issues
            .iter()
            .find(|i| i.keyword == "type")
            .expect("应有 type 问题");
        assert_eq!(type_issue.path, "/candidates/0/confidence", "路径直接定位到字段");
        assert!(type_issue.message.contains("number") || type_issue.message.contains("类型"));
    }

    #[test]
    fn missing_required_produces_pathed_issue() {
        // useDefaults=false：缺必填 key → required 问题（不填默认值）
        let output = json!({"candidates": [{"confidence": 0.9, "basis": "依据"}]});
        let issues = validate_model_output(&output, &schema());
        let req_issue = issues
            .iter()
            .find(|i| i.keyword == "required")
            .expect("应有 required 问题");
        assert_eq!(req_issue.path, "/candidates/0");
        assert!(req_issue.message.contains("key"));
    }

    #[test]
    fn additional_field_produces_pathed_issue() {
        // removeAdditional=false：多余字段 → additionalProperties 问题（不静默移除）
        let output = json!({"candidates": [{"key": "LAB-CREA-01", "confidence": 0.9, "basis": "依据", "extra": "越界"}]});
        let issues = validate_model_output(&output, &schema());
        let add_issue = issues
            .iter()
            .find(|i| i.keyword == "additionalProperties")
            .expect("应有 additionalProperties 问题");
        assert_eq!(add_issue.path, "/candidates/0");
        // 顶层越界字段同样报出
        let output2 = json!({"candidates": [], "unexpected": 1});
        let issues2 = validate_model_output(&output2, &schema());
        assert!(issues2
            .iter()
            .any(|i| i.keyword == "additionalProperties" && i.path == ""));
    }

    #[test]
    fn compliant_output_yields_no_issues() {
        let output = json!({"candidates": [{"key": "LAB-CREA-01", "confidence": 0.9, "basis": "依据", "source_fragment": null}]});
        let issues = validate_model_output(&output, &schema());
        assert!(issues.is_empty(), "合规输出应零问题：{issues:?}");
    }

    // ---- hash 可复现 ----

    #[test]
    fn hashes_are_stable_and_distinguishing() {
        let s = schema();
        assert_eq!(schema_hash(&s), schema_hash(&s), "同一版 schema 同 hash");
        let mut s2 = s.clone();
        s2["properties"]["candidates"]["items"]["required"] = json!(["key", "confidence"]);
        assert_ne!(schema_hash(&s), schema_hash(&s2), "不同 schema 不同 hash");

        assert_eq!(prompt_hash("sys", "usr"), prompt_hash("sys", "usr"));
        assert_ne!(prompt_hash("sys", "usr"), prompt_hash("sys", "usr2"));
    }

    // ---- 纠正回灌 ----

    #[test]
    fn correction_request_reinjects_issues_verbatim() {
        let original = MergeRequest {
            system: "归并提示".to_string(),
            prompt: "材料文本".to_string(),
            schema: schema(),
            expected_fields: vec!["candidates".to_string()],
        };
        let output = json!({"candidates": [{"key": "LAB-CREA-01", "confidence": "0.9", "basis": "依据"}]});
        let issues = validate_model_output(&output, &schema());
        let correction = build_correction_request(&original, &issues, &output.to_string());

        // 问题清单原样回灌（结构化 JSON 而非原始字符串）
        assert!(correction.system.contains("原样回灌"));
        assert!(correction.system.contains("/candidates/0/confidence"), "问题路径在纠正提示里");
        assert!(correction.system.contains("type"), "keyword 在纠正提示里");
        // 上一版原文带上
        assert!(correction.prompt.contains("材料文本"));
        assert!(correction.prompt.contains("confidence"), "原文在纠正提示里");
        // schema 与期望字段保留（纠正格式不纠正口径）
        assert_eq!(correction.schema, original.schema);
        assert_eq!(correction.expected_fields, original.expected_fields);

        // 确定性：同一输入与同一问题清单 → 纠正请求体完全一致
        let correction2 = build_correction_request(&original, &issues, &output.to_string());
        assert_eq!(correction, correction2, "纠正请求必须确定性（温度 0）");
    }

    #[test]
    fn merge_schema_rejects_empty_and_shape_errors() {
        // 缺 candidates → required 问题
        let issues = validate_model_output(&json!({}), &schema());
        assert!(issues.iter().any(|i| i.keyword == "required" && i.path == ""));
        // candidates 非数组 → type 问题
        let issues2 = validate_model_output(&json!({"candidates": "x"}), &schema());
        assert!(issues2.iter().any(|i| i.keyword == "type" && i.path == "/candidates"));
    }
}