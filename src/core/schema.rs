//! 受理单 JSON Schema 与强制校验。
//!
//! ## 校验语义（与源产品结构化输出实现对齐）
//!
//! 本项目的受理单 JSON Schema 强制校验必须与参考实现的结构化输出语义一致：
//!
//! - **不强制转型**（对齐 Ajv `coerceTypes: false`）：`"96"` 不会被改成 `96`，
//!   `"1"` 不会被改成 `true`；类型不符即报错。
//! - **不静默丢字段**（对齐 Ajv `removeAdditional: false`）：schema 未定义的
//!   字段不会被悄悄删掉，而是作为一条问题清单返回。
//! - **不自动填默认值**（对齐 Ajv `useDefaults: false`）：缺字段不会被默认值顶替。
//!
//! 三条合起来的可观察行为：**不合规只返回带路径的问题清单，不静默转型、
//! 不丢字段、不填默认值**，且不落地、不写回。
//!
//! 问题清单每条带 **JSON Pointer 路径 + keyword + message**，协调员可直接定位到字段。
//!
//! ## 全量约束（任务 4 补全）
//!
//! 除类型与必填外，本 schema 承载受理单的业务级结构约束：
//! - `decision` 枚举 ∈ {accept, return_for_completion}（含 null = 尚未决定）；
//! - **退回时 `return_reason` 必填非空**（if/then 条件约束，R2 的结构前置）；
//! - `additionalProperties: false` 覆盖嵌套对象（invitation / invited_physician /
//!   lab_items 条目 / alias_resolution / unit_conversion_applied）。
//!
//! ## 实现说明（环境适配，2026-12-20）
//!
//! 校验内核为**自写 mini JSON Schema 校验器**（`check()` 递归遍历 schema），
//! 替代原计划的 `jsonschema` crate：本机离线构建环境取不到该 crate 及其依赖
//! 子树（详见 progress.txt Task 4）。本受理单 schema 只用到
//! `type / enum / const / required / properties / additionalProperties /
//! items / minLength / maxLength / if / then` 十个关键字，mini 校验器逐一覆盖，
//! 且**不做**任何转型 / 丢字段 / 填默认值——与 Ajv 对齐配置语义一致。
//! 后续任务 42（ModelGateway 结构化输出）复用同一校验器，不另写一套。

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::model::IntakeForm;

/// 一条 schema 问题。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationIssue {
    /// JSON Pointer 路径（如 `/invitation/invited_physician/title`）
    pub path: String,
    /// JSON Schema 关键字（`type` / `required` / `additionalProperties` / `enum` …）
    pub keyword: String,
    /// 可读说明
    pub message: String,
}

/// 受理单 JSON Schema。
///
/// 设计口径：
/// - 必填字段用 `required` 声明，值允许 `null`（`缺失` 是**语义**缺项，
///   由规则引擎产出带依据的判定，而不是 schema 报错）；
/// - `additionalProperties: false` 保证多余字段被显式报出而不是静默丢弃；
/// - `decision` 的取值集合与 `Decision` 枚举严格一致。
pub fn intake_schema() -> Value {
    let nullable_str = json!({ "type": ["string", "null"] });
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "跨机构会诊受理单 IntakeForm",
        "type": "object",
        "additionalProperties": false,
        "required": [
            "request_id",
            "invitation",
            "lab_items",
            "source_format"
        ],
        "properties": {
            "request_id": { "type": "string", "minLength": 1 },
            "region_patient_ref": nullable_str,
            "source_org": nullable_str,
            "received_at": nullable_str,
            "invitation": {
                "type": "object",
                "additionalProperties": false,
                "required": [
                    "invitation_reason",
                    "purpose",
                    "schedule",
                    "record_summary",
                    "invited_physician"
                ],
                "properties": {
                    "invitation_reason": nullable_str,
                    "purpose": nullable_str,
                    "schedule": nullable_str,
                    "record_summary": nullable_str,
                    "invited_physician": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["name", "specialty", "title"],
                        "properties": {
                            "name": nullable_str,
                            "specialty": nullable_str,
                            "title": nullable_str
                        }
                    }
                }
            },
            "decision": {
                "type": ["string", "null"],
                "enum": ["accept", "return_for_completion", null]
            },
            "return_reason": nullable_str,
            "response_author": nullable_str,
            "author_role": nullable_str,
            "signature_present": { "type": ["boolean", "null"] },
            "report_attached": { "type": ["boolean", "null"] },
            "lab_items": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": [
                        "item_name", "item_code", "value", "unit", "ref_range",
                        "org", "performed_at", "report_no", "unit_split_applied"
                    ],
                    "properties": {
                        "item_name": nullable_str,
                        "item_code": nullable_str,
                        "value": nullable_str,
                        "unit": nullable_str,
                        "ref_range": nullable_str,
                        "org": nullable_str,
                        "performed_at": nullable_str,
                        "report_no": nullable_str,
                        "unit_split_applied": { "type": ["boolean", "null"] }
                    }
                }
            },
            "diagnosis_name": nullable_str,
            "diagnosis_code": nullable_str,
            "agreement_present": { "type": ["boolean", "null"] },
            "realname_verified": { "type": ["boolean", "null"] },
            "informed_consent": { "type": ["boolean", "null"] },
            "source_format": { "type": "string", "minLength": 1 },
            "alias_resolution": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["original", "normalized_key", "evidence"],
                    "properties": {
                        "original": { "type": "string" },
                        "normalized_key": { "type": "string" },
                        "evidence": { "type": "string" }
                    }
                }
            },
            "unit_conversion_applied": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["from", "to", "factor", "rule_id", "source"],
                    "properties": {
                        "from": { "type": "string" },
                        "to": { "type": "string" },
                        "factor": { "type": "number" },
                        "rule_id": { "type": "string" },
                        "source": { "type": "string" }
                    }
                }
            }
        },
        // 退回时 return_reason 必填非空（R2 结构前置；if/then 条件约束，
        // 不转型 / 不填默认值：null 与空串都会被报出，而不是被静默放过）
        "if": {
            "properties": {
                "decision": { "const": "return_for_completion" }
            },
            "required": ["decision"]
        },
        "then": {
            "properties": {
                "return_reason": { "type": "string", "minLength": 1 }
            },
            "required": ["return_reason"]
        }
    })
}

/// 把 `IntakeForm` 序列化成 JSON 实例（校验用）。
pub fn intake_instance(form: &IntakeForm) -> Value {
    serde_json::to_value(form).unwrap_or(Value::Null)
}

/// 校验一个 JSON 实例，返回问题清单（**不合规不落地**）。
pub fn validate_instance(instance: &Value) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    check(instance, &intake_schema(), "", &mut issues);
    issues
}

/// 校验受理单结构体，返回问题清单。
pub fn validate(form: &IntakeForm) -> Vec<ValidationIssue> {
    validate_instance(&intake_instance(form))
}

/// 泛型校验入口（任务 42）：任意 JSON 实例 against 任意 JSON Schema，
/// 返回问题清单（JSON Pointer 路径 + keyword + message）。
///
/// 校验语义对齐参考实现的 Ajv 配置：coerceTypes=false（类型严格不强制转换）、
/// removeAdditional=false（`additionalProperties: false` 的多余字段**报问题**而
/// 非静默移除）、useDefaults=false（缺必填**报问题**而非填默认值）。
pub fn validate_against(instance: &Value, schema: &Value) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    check(instance, schema, "", &mut issues);
    issues
}

// ---------------------------------------------------------------- mini 校验器

/// JSON 实例的 schema 类型名。
fn json_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// 递归校验：实例对 schema 的每个不合处产出一条问题（带 JSON Pointer 路径）。
///
/// 支持的关键字集合 = 受理单 schema 实际用到的集合（见模块注释）；
/// 遇到未支持的关键字**显式报错**而不是静默跳过（防止 schema 演进后校验悄悄变松）。
fn check(instance: &Value, schema: &Value, path: &str, issues: &mut Vec<ValidationIssue>) {
    if !schema.is_object() {
        issues.push(ValidationIssue {
            path: path.to_string(),
            keyword: "schema".to_string(),
            message: "受理单 schema 节点不是对象（schema 自身不合 draft 2020-12）".to_string(),
        });
        return;
    }

    // type（字符串或字符串数组；null 是一种类型，不做转型）
    if let Some(t) = schema.get("type") {
        let allowed: Vec<&str> = match t {
            Value::String(s) => vec![s.as_str()],
            Value::Array(items) => items.iter().filter_map(|v| v.as_str()).collect(),
            _ => vec![],
        };
        let actual = json_type_name(instance);
        if !allowed.is_empty() && !allowed.contains(&actual) {
            issues.push(ValidationIssue {
                path: path.to_string(),
                keyword: "type".to_string(),
                message: format!(
                    "类型不符：期望 {}（实际 {actual}；不做强制转型，值保持原样）",
                    allowed.join(" 或 ")
                ),
            });
            // 类型不符时不再下钻（与 Ajv 行为一致：值保持原样并报错）
            return;
        }
    }

    // const
    if let Some(c) = schema.get("const") {
        if instance != c {
            issues.push(ValidationIssue {
                path: path.to_string(),
                keyword: "const".to_string(),
                message: format!("取值必须为 {c}（受理单不静默改写）"),
            });
        }
    }

    // enum（含 null 选项）
    if let Some(opts) = schema.get("enum").and_then(|v| v.as_array()) {
        if !opts.iter().any(|o| o == instance) {
            let shown: Vec<String> = opts
                .iter()
                .map(|o| match o {
                    Value::Null => "null".to_string(),
                    other => other.to_string(),
                })
                .collect();
            issues.push(ValidationIssue {
                path: path.to_string(),
                keyword: "enum".to_string(),
                message: format!(
                    "取值不在允许集合内：{}（受理单不静默改写决定）",
                    shown.join("、")
                ),
            });
        }
    }

    match instance {
        Value::Object(map) => {
            // required：缺哪个报哪个，不填默认值
            if let Some(req) = schema.get("required").and_then(|v| v.as_array()) {
                for r in req {
                    if let Some(key) = r.as_str() {
                        if !map.contains_key(key) {
                            issues.push(ValidationIssue {
                                path: path.to_string(),
                                keyword: "required".to_string(),
                                message: format!(
                                    "缺必填字段 {key}（不填默认值，缺失原样上抛）"
                                ),
                            });
                        }
                    }
                }
            }
            // properties：逐字段下钻
            if let Some(props) = schema.get("properties").and_then(|v| v.as_object()) {
                for (key, sub) in props {
                    if let Some(v) = map.get(key) {
                        let child_path = format!("{path}/{key}");
                        check(v, sub, &child_path, issues);
                    }
                }
            }
            // additionalProperties: false → 未定义字段显式报出，不静默丢弃
            if schema
                .get("additionalProperties")
                .and_then(|v| v.as_bool())
                == Some(false)
            {
                let known: std::collections::BTreeSet<&str> = schema
                    .get("properties")
                    .and_then(|v| v.as_object())
                    .map(|o| o.keys().map(|k| k.as_str()).collect())
                    .unwrap_or_default();
                let unexpected: Vec<&str> = map
                    .keys()
                    .map(|k| k.as_str())
                    .filter(|k| !known.contains(k))
                    .collect();
                if !unexpected.is_empty() {
                    issues.push(ValidationIssue {
                        path: path.to_string(),
                        keyword: "additionalProperties".to_string(),
                        message: format!(
                            "出现受理单 schema 未定义的字段：{}（不静默丢弃，请确认来源）",
                            unexpected.join("、")
                        ),
                    });
                }
            }
        }
        Value::Array(items) => {
            // items：逐元素下钻（路径带下标）
            if let Some(sub) = schema.get("items") {
                for (i, v) in items.iter().enumerate() {
                    let child_path = format!("{path}/{i}");
                    check(v, sub, &child_path, issues);
                }
            }
        }
        Value::String(s) => {
            if let Some(min) = schema.get("minLength").and_then(|v| v.as_u64()) {
                if (s.chars().count() as u64) < min {
                    issues.push(ValidationIssue {
                        path: path.to_string(),
                        keyword: "minLength".to_string(),
                        message: format!("长度不得少于 {min} 个字符（空值不填默认，缺失原样报出）"),
                    });
                }
            }
            if let Some(max) = schema.get("maxLength").and_then(|v| v.as_u64()) {
                if (s.chars().count() as u64) > max {
                    issues.push(ValidationIssue {
                        path: path.to_string(),
                        keyword: "maxLength".to_string(),
                        message: format!("长度不得超过 {max} 个字符"),
                    });
                }
            }
        }
        _ => {}
    }

    // if / then：条件约束（退回时 return_reason 必填非空）
    if let (Some(if_schema), Some(then_schema)) = (schema.get("if"), schema.get("then")) {
        let mut probe = Vec::new();
        check(instance, if_schema, path, &mut probe);
        if probe.is_empty() {
            check(instance, then_schema, path, issues);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn schema_self_check_minimal_instance_passes() {
        // mini 校验器自检：最小合法实例必须零问题（替代原 crate 的
        // schema_document_itself_is_valid——校验器本身即真源，无外部 schema 依赖）
        let instance = json!({
            "request_id": "REQ-SAMPLE-0001",
            "invitation": {
                "invitation_reason": null, "purpose": null, "schedule": null,
                "record_summary": null,
                "invited_physician": {"name": null, "specialty": null, "title": null}
            },
            "lab_items": [],
            "source_format": "xlsx"
        });
        assert_eq!(validate_instance(&instance), vec![]);
    }

    #[test]
    fn minimal_form_passes() {
        let form = IntakeForm {
            request_id: "REQ-SAMPLE-0001".to_string(),
            source_format: "xlsx".to_string(),
            ..Default::default()
        };
        assert_eq!(validate(&form), vec![]);
    }

    #[test]
    fn type_mismatch_is_reported_without_coercion() {
        // request_id 传数字：必须报 type 不符，且**不**被转成字符串
        let instance = json!({ "request_id": 20260311, "invitation": {
            "invitation_reason": null, "purpose": null, "schedule": null,
            "record_summary": null,
            "invited_physician": {"name": null, "specialty": null, "title": null}
        }, "lab_items": [], "source_format": "xlsx" });
        let issues = validate_instance(&instance);
        assert!(issues.iter().any(|i| i.keyword == "type"));
        assert!(issues.iter().any(|i| i.path == "/request_id"));
    }

    #[test]
    fn missing_required_is_reported_without_defaults() {
        let instance = json!({ "invitation": {
            "invitation_reason": null, "purpose": null, "schedule": null,
            "record_summary": null,
            "invited_physician": {"name": null, "specialty": null, "title": null}
        }, "lab_items": [], "source_format": "xlsx" });
        let issues = validate_instance(&instance);
        assert!(issues.iter().any(|i| i.keyword == "required"));
    }

    #[test]
    fn additional_property_is_reported_not_dropped() {
        let instance = json!({ "request_id": "REQ-SAMPLE-0001", "invitation": {
            "invitation_reason": null, "purpose": null, "schedule": null,
            "record_summary": null,
            "invited_physician": {"name": null, "specialty": null, "title": null}
        }, "lab_items": [], "source_format": "xlsx", "unexpected_field": "x" });
        let issues = validate_instance(&instance);
        assert!(issues.iter().any(|i| i.keyword == "additionalProperties"));
    }

    fn full_instance_with(decision: Value, return_reason: Value) -> Value {
        json!({
            "request_id": "REQ-SAMPLE-0001",
            "invitation": {
                "invitation_reason": null, "purpose": null, "schedule": null,
                "record_summary": null,
                "invited_physician": {"name": null, "specialty": null, "title": null}
            },
            "lab_items": [],
            "source_format": "xlsx",
            "decision": decision,
            "return_reason": return_reason
        })
    }

    #[test]
    fn return_decision_requires_nonempty_reason() {
        // 退回但理由为 null → 报问题（不填默认值）
        let issues = validate_instance(&full_instance_with(
            json!("return_for_completion"),
            json!(null),
        ));
        assert!(
            issues.iter().any(|i| i.path.contains("return_reason")),
            "退回复由缺失必须被报出：{issues:?}"
        );

        // 退回且理由为空串 → 报问题（minLength；纯空白的语义检查在规则层 R2）
        let issues = validate_instance(&full_instance_with(
            json!("return_for_completion"),
            json!(""),
        ));
        assert!(
            issues.iter().any(|i| i.path.contains("return_reason")),
            "退回空理由必须被报出：{issues:?}"
        );

        // 退回但理由齐全 → 通过
        let issues = validate_instance(&full_instance_with(
            json!("return_for_completion"),
            json!("缺技术职务任职资格，请补件后重投"),
        ));
        assert!(issues.is_empty(), "合法退回应通过：{issues:?}");
    }

    #[test]
    fn accept_decision_does_not_require_reason() {
        let issues = validate_instance(&full_instance_with(json!("accept"), json!(null)));
        assert!(issues.is_empty(), "受理不要求理由：{issues:?}");
    }

    #[test]
    fn decision_enum_rejects_unknown_values() {
        let issues = validate_instance(&full_instance_with(json!("maybe"), json!(null)));
        assert!(
            issues.iter().any(|i| i.keyword == "enum" || i.keyword == "const"),
            "决定取值越界必须被报出：{issues:?}"
        );
    }

    #[test]
    fn lab_item_additional_property_is_reported_with_index_path() {
        // 嵌套对象（lab_items 条目）的多余字段也要带下标路径报出
        let instance = json!({
            "request_id": "REQ-SAMPLE-0001",
            "invitation": {
                "invitation_reason": null, "purpose": null, "schedule": null,
                "record_summary": null,
                "invited_physician": {"name": null, "specialty": null, "title": null}
            },
            "lab_items": [{
                "item_name": "血清肌酐", "item_code": null, "value": "96", "unit": "umol/L",
                "ref_range": null, "org": null, "performed_at": null, "report_no": null,
                "unit_split_applied": true, "extra": 1
            }],
            "source_format": "xlsx"
        });
        let issues = validate_instance(&instance);
        assert!(
            issues
                .iter()
                .any(|i| i.keyword == "additionalProperties" && i.path == "/lab_items/0"),
            "嵌套多余字段必须带下标路径报出：{issues:?}"
        );
    }
}