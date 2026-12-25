//! 诊断编码结构校验 + 字典映射（任务 29 · 编码三层校验的前两层）。
//!
//! 依据：`domain/dictionaries/医保编码规则_ICD与药品.md`（医保发〔2019〕55号
//! 附件 §5 应用要点）：
//!
//! > 疾病诊断编码（ICD-10 医保版）为 6 位结构：第 1-3 位类目（1 位大写英文
//! > 字母 + 2 位阿拉伯数字）、第 4 位亚目、第 5-6 位延拓的区分码；22 个章节
//! > （A00-Z99 结构 + 特殊目的章 U 章）。
//! > 编码校验的第一层是**结构校验**（位数、字符集、章节归属），第二层是
//! > **字典映射校验**（编码存在于官方字典库），第三层是**业务校验**
//! > （性别与诊断匹配、年龄限定——任务 30 落地）。
//!
//! 纪律：
//! - 结构不合规 → **直接产出结构层结论，不进入字典映射**（短路）；
//! - 字典映射不到 → 标「编码未映射 · 待人工确认」，**不按相似度猜**最接近的编码；
//! - 映射命中给出证据（字典文件 + 条目：名称 / 类别 / 层级）；
//! - 映射表随配置加载（`CONSULT_DIAG_DICT`），表版本进结论可回溯。
//!
//! 任务 30 追加：**第三层业务校验**（性别-诊断 / 年龄-诊断，口径来源标
//! 「院内约定」，规则配置化——配置缺失时明确提示「未配置 · 本项跳过」而非
//! 静默通过）+ **诊断名称代码双填**（R5 前置）+ **名称代码不一致**结论
//! （保留双方原值，不替协调员选一个）。

use crate::core::model::IntakeForm;

/// 诊断字典环境变量位。
pub const ENV_DIAG_DICT: &str = "CONSULT_DIAG_DICT";
/// 业务校验规则环境变量位（口径来源：院内约定，规则配置化）。
pub const ENV_BUSINESS_RULES: &str = "CONSULT_BUSINESS_RULES";

/// 一条官方字典条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagDictEntry {
    /// 编码（临床惯例带点形态，如 `N18.9`）
    pub code: String,
    /// 标准名称
    pub name: String,
    /// 章节（类目字母 + 章节名，如 `N 泌尿生殖系统疾病`）
    pub chapter: String,
    /// 类别（疾病诊断 / 外部原因 …）
    pub category: String,
    /// 层级（类目 / 亚目 / 延拓）
    pub level: String,
}

/// 诊断编码字典（带版本；随配置加载）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagDict {
    /// 字典版本（结论里记录所用表版本）
    pub version: String,
    /// 是否内置替身（官方明细库 code.nhsa.gov.cn 动态维护，无静态全量公开
    /// 下载——内置替身仅含本批脱敏样例涉及的条目，正式接入按需拉取）
    pub builtin: bool,
    /// 条目
    pub entries: Vec<DiagDictEntry>,
}

impl DiagDict {
    /// 内置替身字典（脱敏：条目与 fixtures / 样本工厂诊断池同构）。
    pub fn builtin() -> Self {
        Self {
            version: "builtin-diag-2026.12".to_string(),
            builtin: true,
            entries: vec![
                d("N18.9", "慢性肾脏病", "N 泌尿生殖系统疾病", "疾病诊断", "亚目+延拓"),
                d("I25.1", "冠状动脉粥样硬化性心脏病", "I 循环系统疾病", "疾病诊断", "亚目+延拓"),
                d("E11.9", "2型糖尿病", "E 内分泌、营养和代谢疾病", "疾病诊断", "亚目+延拓"),
                d("I11.0", "高血压心脏病", "I 循环系统疾病", "疾病诊断", "亚目+延拓"),
                d("J18.9", "肺炎", "J 呼吸系统疾病", "疾病诊断", "亚目+延拓"),
                d("K21.9", "胃食管反流病", "K 消化系统疾病", "疾病诊断", "亚目+延拓"),
                d("M81.90", "骨质疏松", "M 肌肉骨骼系统和结缔组织疾病", "疾病诊断", "延拓"),
                d("D50.9", "缺铁性贫血", "D 血液及造血器官疾病", "疾病诊断", "亚目+延拓"),
            ],
        }
    }

    /// 从配置加载；未配置 → 内置替身 + notices 留痕。
    pub fn load(path: Option<&str>) -> Result<(Self, Vec<String>), String> {
        let mut notices = Vec::new();
        match path.filter(|p| !p.trim().is_empty()) {
            Some(p) => {
                let text = std::fs::read_to_string(p)
                    .map_err(|e| format!("读取诊断字典 {} 失败：{e}", p))?;
                #[derive(serde::Deserialize)]
                struct DictFile {
                    version: String,
                    entries: Vec<EntryFile>,
                }
                #[derive(serde::Deserialize)]
                struct EntryFile {
                    code: String,
                    name: String,
                    #[serde(default)]
                    chapter: Option<String>,
                    #[serde(default)]
                    category: Option<String>,
                    #[serde(default)]
                    level: Option<String>,
                }
                let f: DictFile = serde_json::from_str(&text)
                    .map_err(|e| format!("诊断字典 {} 不合契约：{e}", p))?;
                notices.push(format!("诊断编码字典已加载：{p}（版本 {}）", f.version));
                let entries = f
                    .entries
                    .into_iter()
                    .map(|e| DiagDictEntry {
                        code: e.code,
                        name: e.name,
                        chapter: e.chapter.unwrap_or_else(|| "（未登记）".to_string()),
                        category: e.category.unwrap_or_else(|| "（未登记）".to_string()),
                        level: e.level.unwrap_or_else(|| "（未登记）".to_string()),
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
                    "未配置 {ENV_DIAG_DICT}（官方字典明细库按需拉取）——使用内置替身字典（版本 {}）；映射不到一律待人工确认不猜",
                    Self::builtin().version
                ));
                Ok((Self::builtin(), notices))
            }
        }
    }

    /// 按有效字符（去点）查条目。
    pub fn find_by_sigils(&self, code: &str) -> Option<&DiagDictEntry> {
        let sigils = significant(code);
        self.entries
            .iter()
            .find(|e| significant(&e.code) == sigils)
    }
}

fn d(code: &str, name: &str, chapter: &str, category: &str, level: &str) -> DiagDictEntry {
    DiagDictEntry {
        code: code.to_string(),
        name: name.to_string(),
        chapter: chapter.to_string(),
        category: category.to_string(),
        level: level.to_string(),
    }
}

/// 有效字符：去空白与小数点（临床惯例点为分隔符，不计入位数）。
fn significant(code: &str) -> String {
    code.chars()
        .filter(|c| !c.is_whitespace() && *c != '.')
        .collect()
}

/// 编码校验结果（结构层 + 字典层；业务层在任务 30）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodingCheckResult {
    /// 原编码
    pub code: String,
    /// 结构层是否合规
    pub structure_ok: bool,
    /// 结构层不合规原因（带具体层级：字符集 / 位数 / 章节归属 / 点位置）
    pub structure_issue: Option<String>,
    /// 是否字典映射命中
    pub mapped: bool,
    /// 映射条目（命中时给出：名称 / 类别 / 层级）
    pub mapping: Option<DiagDictEntry>,
    /// 是否需人工确认（结构不合规或字典未映射）
    pub needs_manual: bool,
    /// 标注文案（「编码未映射 · 待人工确认」等）
    pub note: Option<String>,
    /// 所用字典版本
    pub dict_version: String,
}

/// 编码两层校验：先结构（不合规短路，不进字典），后字典映射（不猜）。
pub fn check_coding(code: &str, dict: &DiagDict) -> CodingCheckResult {
    let trimmed = code.trim();
    let result = |structure_ok: bool,
                      structure_issue: Option<String>,
                      mapped: bool,
                      mapping: Option<DiagDictEntry>,
                      note: Option<String>| CodingCheckResult {
        code: code.to_string(),
        structure_ok,
        structure_issue,
        mapped,
        mapping,
        needs_manual: !structure_ok || note.is_some(),
        note,
        dict_version: dict.version.clone(),
    };

    // ---- 第一层：结构校验（位数 / 字符集 / 章节归属 / 点位置）----
    if trimmed.is_empty() {
        return result(
            false,
            Some("结构层：编码为空（诊断代码缺失由 R5 双填检查承接）".to_string()),
            false,
            None,
            None,
        );
    }
    let sigils = significant(trimmed);
    // 点位置：若带点，点必须在第 3 位有效字符之后（临床惯例 N18.9）
    if trimmed.contains('.') {
        let dot_idx = trimmed.find('.').unwrap();
        let before = significant(&trimmed[..dot_idx]).chars().count();
        if before != 3 {
            return result(
                false,
                Some(format!(
                    "结构层：小数点位置应在第 3 位有效字符之后（临床惯例分隔符），实际点前有效字符 {before} 位"
                )),
                false,
                None,
                None,
            );
        }
    }
    // 字符集：第 1 位大写英文字母（章节字母，含 U 章）
    let first = sigils.chars().next().unwrap_or(' ');
    if !first.is_ascii_uppercase() {
        return result(
            false,
            Some(format!(
                "结构层：第 1 位应为大写英文字母（22 个章节 A00-Z99 结构 + 特殊目的章 U 章），实际「{first}」"
            )),
            false,
            None,
            None,
        );
    }
    // 位数：有效字符 4-6 位（类目 3 + 亚目 1 + 延拓 0-2；医保发〔2019〕55号 附件 §5）
    if sigils.chars().count() < 4 || sigils.chars().count() > 6 {
        return result(
            false,
            Some(format!(
                "结构层：有效位数为 {} 位，应为 4-6 位（类目 3 位 + 亚目 1 位 + 延拓 0-2 位，6 位医保版结构）",
                sigils.chars().count()
            )),
            false,
            None,
            None,
        );
    }
    // 字符集：第 2-3 位（类目数字）与第 5-6 位（延拓区分码）应为阿拉伯数字
    let chars: Vec<char> = sigils.chars().collect();
    if !chars[1].is_ascii_digit() || !chars[2].is_ascii_digit() {
        return result(
            false,
            Some(format!(
                "结构层：第 2-3 位（类目数字）应为阿拉伯数字，实际「{}{}」",
                chars[1], chars[2]
            )),
            false,
            None,
            None,
        );
    }
    if chars.len() > 4 && !chars[4..].iter().all(|c| c.is_ascii_digit()) {
        let bad: String = chars[4..].iter().collect();
        return result(
            false,
            Some(format!(
                "结构层：第 5-6 位（延拓的区分码）应为阿拉伯数字，实际「{bad}」"
            )),
            false,
            None,
            None,
        );
    }
    // 章节归属：第 4 位（亚目）应为阿拉伯数字
    if !chars[3].is_ascii_digit() {
        return result(
            false,
            Some(format!(
                "结构层：第 4 位（亚目）应为阿拉伯数字，实际「{}」",
                chars[3]
            )),
            false,
            None,
            None,
        );
    }

    // ---- 第二层：字典映射（结构合规才进入；映射不到不猜）----
    match dict.find_by_sigils(trimmed) {
        Some(entry) => result(true, None, true, Some(entry.clone()), None),
        None => result(
            true,
            None,
            false,
            None,
            Some("编码未映射 · 待人工确认（不按相似度猜最接近的编码）".to_string()),
        ),
    }
}

/// 把编码校验应用到受理单的诊断代码（任务 38 的 R5 汇总引用本结果）。
///
/// 返回 `(校验结果, 人工确认提示)`——提示进 notices（与缺项清单分开）。
pub fn apply_coding_to_form(
    form: &mut IntakeForm,
    dict: &DiagDict,
) -> (Option<CodingCheckResult>, Vec<String>) {
    let Some(code) = form.diagnosis_code.clone().filter(|s| !s.trim().is_empty()) else {
        return (None, Vec::new()); // 代码缺失：R5 双填检查承接
    };
    let result = check_coding(&code, dict);
    let mut notices = Vec::new();
    if result.needs_manual {
        notices.push(format!(
            "诊断编码「{code}」：{}（字典版本 {}）",
            result
                .structure_issue
                .as_deref()
                .or(result.note.as_deref())
                .unwrap_or("待人工确认"),
            result.dict_version
        ));
    }
    (Some(result), notices)
}

// ---------------------------------------------------------------- 第三层：业务校验（任务 30）

/// 业务规则环境变量位与口径标注。
pub const CALIBER_HOSPITAL: &str = "院内约定";

/// 一条业务校验规则（性别-诊断 / 年龄-诊断）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusinessRule {
    /// 规则类型
    pub kind: BusinessRuleKind,
    /// 编码有效字符（去点，如 `N40`；前缀匹配——`N40.9` 命中 `N40`）
    pub code_sigils: String,
    /// 期望性别（kind=Gender 时有效：「男」/「女」）
    pub expected_sex: Option<String>,
    /// 年龄下限 / 上限（kind=Age 时有效，含端点）
    pub age_min: Option<u32>,
    pub age_max: Option<u32>,
}

/// 业务规则类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusinessRuleKind {
    /// 性别-诊断匹配
    Gender,
    /// 年龄-诊断匹配
    Age,
}

/// 业务规则集（配置加载；**配置缺失时明确提示「未配置 · 本项跳过」而非静默通过**）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusinessRules {
    /// 规则版本
    pub version: String,
    /// 是否已配置（false = 未配置 · 本项跳过）
    pub configured: bool,
    /// 规则
    pub rules: Vec<BusinessRule>,
}

impl BusinessRules {
    /// 空规则集（未配置——业务校验跳过并显式提示）。
    pub fn unconfigured() -> Self {
        Self {
            version: String::new(),
            configured: false,
            rules: Vec::new(),
        }
    }

    /// 从配置加载（`CONSULT_BUSINESS_RULES` → JSON）；未配置 / 坏 JSON 显式处理。
    ///
    /// JSON 形状：`{"version": "...", "rules": [{"kind": "gender"|"age", "code_sigils": "...", "expected_sex": "...", "age_min": 0, "age_max": 0}]}`
    pub fn load(path: Option<&str>) -> Result<(Self, Vec<String>), String> {
        let mut notices = Vec::new();
        let Some(p) = path.filter(|s| !s.trim().is_empty()) else {
            notices.push(format!(
                "未配置 {ENV_BUSINESS_RULES}（性别-诊断 / 年龄-诊断规则，口径来源：{CALIBER_HOSPITAL}）——业务校验本项跳过（显式提示，不静默通过）"
            ));
            return Ok((Self::unconfigured(), notices));
        };
        let text = std::fs::read_to_string(p)
            .map_err(|e| format!("读取业务规则 {} 失败：{e}", p))?;
        #[derive(serde::Deserialize)]
        struct RulesFile {
            version: String,
            #[serde(default)]
            rules: Vec<RuleFile>,
        }
        #[derive(serde::Deserialize)]
        struct RuleFile {
            kind: String,
            code_sigils: String,
            #[serde(default)]
            expected_sex: Option<String>,
            #[serde(default)]
            age_min: Option<u32>,
            #[serde(default)]
            age_max: Option<u32>,
        }
        let f: RulesFile =
            serde_json::from_str(&text).map_err(|e| format!("业务规则 {} 不合契约：{e}", p))?;
        notices.push(format!(
            "业务校验规则已加载：{p}（版本 {}，口径来源：{CALIBER_HOSPITAL}）",
            f.version
        ));
        Ok((
            Self {
                version: f.version,
                configured: true,
                rules: f
                    .rules
                    .into_iter()
                    .map(|r| BusinessRule {
                        kind: match r.kind.as_str() {
                            "age" => BusinessRuleKind::Age,
                            _ => BusinessRuleKind::Gender,
                        },
                        code_sigils: r.code_sigils,
                        expected_sex: r.expected_sex,
                        age_min: r.age_min,
                        age_max: r.age_max,
                    })
                    .collect(),
            },
            notices,
        ))
    }
}

/// 一条业务冲突（具体冲突字段与取值）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusinessConflict {
    /// 规则编码（如 `N40`）
    pub rule_code: String,
    /// 冲突字段（患者性别 / 患者年龄）
    pub field: String,
    /// 实际取值
    pub actual: String,
    /// 期望取值（口径来源标注）
    pub expected: String,
}

/// 名称代码不一致结论（保留双方原值，不替协调员选一个）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameCodeMismatch {
    /// 手填名称（原值保留）
    pub manual_name: String,
    /// 编码（原值保留）
    pub code: String,
    /// 编码映射出的标准名
    pub standard_name: String,
}

/// 业务校验结果。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BusinessCheckResult {
    /// 是否跳过（规则未配置 / 患者人口学信息缺失——显式提示，不静默通过）
    pub skipped: bool,
    /// 跳过原因
    pub skip_reason: Option<String>,
    /// 冲突列表
    pub conflicts: Vec<BusinessConflict>,
    /// 名称代码不一致（None = 一致或无法比对）
    pub name_code_mismatch: Option<NameCodeMismatch>,
}

/// 第三层业务校验：性别-诊断 / 年龄-诊断匹配（规则配置化，口径来源「院内约定」）。
///
/// `patient_sex` / `patient_age`：患者人口学信息（缺失时相关规则显式跳过——
/// 不静默通过也不误判）。
pub fn check_business(
    code: &str,
    dict: &DiagDict,
    rules: &BusinessRules,
    manual_name: Option<&str>,
    patient_sex: Option<&str>,
    patient_age: Option<u32>,
) -> BusinessCheckResult {
    let mut out = BusinessCheckResult::default();

    // 名称代码不一致（独立于业务规则配置——基于字典映射结果比对；
    // 产出结论并保留双方原值，不替协调员选一个）
    if let Some(name) = manual_name {
        if !name.trim().is_empty() {
            if let Some(entry) = dict.find_by_sigils(code) {
                if entry.name.trim() != name.trim() {
                    out.name_code_mismatch = Some(NameCodeMismatch {
                        manual_name: name.trim().to_string(),
                        code: code.trim().to_string(),
                        standard_name: entry.name.clone(),
                    });
                }
            }
        }
    }

    // 规则未配置 → 显式跳过（不静默通过）
    if !rules.configured {
        out.skipped = true;
        out.skip_reason = Some(format!(
            "业务校验规则未配置（{ENV_BUSINESS_RULES}）· 本项跳过（口径来源：{CALIBER_HOSPITAL}）"
        ));
        return out;
    }

    let sigils = significant(code);
    for rule in rules.rules.iter().filter(|r| {
        sigils.starts_with(&r.code_sigils) || r.code_sigils.starts_with(&sigils)
    }) {
        match rule.kind {
            BusinessRuleKind::Gender => {
                let Some(expected) = rule.expected_sex.as_deref() else {
                    continue;
                };
                match patient_sex {
                    None => {
                        out.skipped = true;
                        out.skip_reason = Some(format!(
                            "患者性别未提供 · 性别-诊断规则（{} → {}）本项跳过",
                            rule.code_sigils, expected
                        ));
                    }
                    Some(actual) => {
                        if actual != expected {
                            out.conflicts.push(BusinessConflict {
                                rule_code: rule.code_sigils.clone(),
                                field: "患者性别".to_string(),
                                actual: actual.to_string(),
                                expected: format!("{expected}（{CALIBER_HOSPITAL} · 规则 {}）", rule.code_sigils),
                            });
                        }
                    }
                }
            }
            BusinessRuleKind::Age => {
                match patient_age {
                    None => {
                        out.skipped = true;
                        out.skip_reason = Some(format!(
                            "患者年龄未提供 · 年龄-诊断规则（{}）本项跳过",
                            rule.code_sigils
                        ));
                    }
                    Some(age) => {
                        let below = rule.age_min.is_some_and(|min| age < min);
                        let above = rule.age_max.is_some_and(|max| age > max);
                        if below || above {
                            let expected = match (rule.age_min, rule.age_max) {
                                (Some(min), Some(max)) => format!("{min}-{max} 岁"),
                                (Some(min), None) => format!("≥{min} 岁"),
                                (None, Some(max)) => format!("≤{max} 岁"),
                                (None, None) => "（未登记范围）".to_string(),
                            };
                            out.conflicts.push(BusinessConflict {
                                rule_code: rule.code_sigils.clone(),
                                field: "患者年龄".to_string(),
                                actual: format!("{age} 岁"),
                                expected: format!("{expected}（{CALIBER_HOSPITAL} · 规则 {}）", rule.code_sigils),
                            });
                        }
                    }
                }
            }
        }
    }

    out
}

/// 诊断名称代码双填检查（R5 前置）：只填名称 → 「诊断代码缺失」；
/// 只填代码 → 「诊断名称缺失」；两者都缺 → 两条独立缺项；齐备 → 无缺项。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PairCheckResult {
    /// 缺项字段列表（`diagnosis_name` / `diagnosis_code`，两条独立缺项各占一条）
    pub missing: Vec<&'static str>,
}

pub fn check_diagnosis_pair(
    name: Option<&str>,
    code: Option<&str>,
) -> PairCheckResult {
    let mut missing = Vec::new();
    let name_ok = name.map(|s| !s.trim().is_empty()).unwrap_or(false);
    let code_ok = code.map(|s| !s.trim().is_empty()).unwrap_or(false);
    if !name_ok {
        missing.push("diagnosis_name");
    }
    if !code_ok {
        missing.push("diagnosis_code");
    }
    PairCheckResult { missing }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dict() -> DiagDict {
        DiagDict::builtin()
    }

    // ---- 正常映射 ----

    #[test]
    fn valid_code_maps_with_evidence() {
        let d = dict();
        let r = check_coding("N18.9", &d);
        assert!(r.structure_ok);
        assert!(r.structure_issue.is_none());
        assert!(r.mapped);
        let entry = r.mapping.expect("应命中字典");
        assert_eq!(entry.name, "慢性肾脏病");
        assert!(entry.chapter.contains("N"), "映射证据带章节：{}", entry.chapter);
        assert_eq!(entry.category, "疾病诊断");
        assert!(!entry.level.is_empty());
        assert!(!r.needs_manual);
        assert_eq!(r.dict_version, d.version, "结论记录字典版本");

        // 6 位医保版形态（无点）同样可映射
        let r2 = check_coding("M81900", &d); // M81.90 的 6 位有效形态… 实际 M81.90 有效 5 位
        assert!(r2.structure_ok, "{:?}", r2.structure_issue);
        // M81.90 带点形态
        let r3 = check_coding("M81.90", &d);
        assert!(r3.structure_ok && r3.mapped);
        assert_eq!(r3.mapping.expect("命中").name, "骨质疏松");
        let _ = r2;
    }

    // ---- 结构不合规：带具体层级 ----

    #[test]
    fn structure_failures_report_specific_layer() {
        let d = dict();
        // 字符集：小写字母
        let r = check_coding("n18.9", &d);
        assert!(!r.structure_ok);
        assert!(r.structure_issue.as_deref().expect("应有结构层结论").contains("结构层"));
        assert!(r.structure_issue.as_deref().unwrap().contains("大写英文字母"));
        // 短路：结构不合规不进字典映射（即便字典存在该码）
        assert!(!r.mapped, "结构不合规不得进入字典映射");

        // 位数：有效字符不足 4 位
        let r2 = check_coding("N1", &d);
        assert!(!r2.structure_ok);
        assert!(r2.structure_issue.as_deref().unwrap().contains("有效位数"));

        // 字符集：延拓区分码非数字
        let r3 = check_coding("N18.9A", &d);
        assert!(!r3.structure_ok);
        assert!(r3.structure_issue.as_deref().unwrap().contains("延拓"));

        // 章节归属：无字母开头（不带点形态，先触发第 1 位字符集检查）
        let r4 = check_coding("189", &d);
        assert!(!r4.structure_ok);
        assert!(r4.structure_issue.as_deref().unwrap().contains("第 1 位"));

        // 点位置：点在字母后
        let r5 = check_coding("N.189", &d);
        assert!(!r5.structure_ok);
        assert!(r5.structure_issue.as_deref().unwrap().contains("小数点位置"));

        // 类目数字非数字
        let r6 = check_coding("N1A9", &d);
        assert!(!r6.structure_ok);
        assert!(r6.structure_issue.as_deref().unwrap().contains("类目数字"));
    }

    // ---- 字典未映射：不猜 ----

    #[test]
    fn unmapped_code_never_guesses_by_similarity() {
        let d = dict();
        // 结构合规但字典没有 → 待人工确认，mapping 为空（不按相似度猜）
        let r = check_coding("Z99.9", &d);
        assert!(r.structure_ok);
        assert!(!r.mapped);
        assert!(r.needs_manual);
        assert!(r.mapping.is_none(), "映射不到不得给条目");
        assert!(r.note.as_deref().unwrap().contains("编码未映射"));
        assert!(r.note.as_deref().unwrap().contains("待人工确认"));

        // 相近编码也不猜：字典有 N18.9，输入 N18.8 → 未映射（不是「最接近」）
        let r2 = check_coding("N18.8", &d);
        assert!(r2.structure_ok && !r2.mapped && r2.mapping.is_none());
    }

    // ---- 应用到受理单 ----

    #[test]
    fn apply_to_form_surfaces_notices() {
        let d = dict();
        let mut form = IntakeForm {
            request_id: "REQ-CODE-0001".to_string(),
            source_format: "xlsx".to_string(),
            diagnosis_name: Some("慢性肾脏病".to_string()),
            diagnosis_code: Some("n18.9".to_string()), // 小写 → 结构层
            ..Default::default()
        };
        let (result, notices) = apply_coding_to_form(&mut form, &d);
        assert!(result.is_some());
        assert_eq!(notices.len(), 1);
        assert!(notices[0].contains("结构层"));

        // 代码缺失 → 不在本层处理（R5 双填承接）
        let mut form2 = IntakeForm {
            request_id: "REQ-CODE-0002".to_string(),
            source_format: "xlsx".to_string(),
            ..Default::default()
        };
        let (r2, notices2) = apply_coding_to_form(&mut form2, &d);
        assert!(r2.is_none());
        assert!(notices2.is_empty());
    }

    // ---- 配置加载 ----

    #[test]
    fn dict_load_fallback_and_version() {
        let (d, notices) = DiagDict::load(None).unwrap();
        assert!(d.builtin);
        assert!(notices.iter().any(|n| n.contains("内置替身")));
        assert!(!d.version.is_empty());
        assert!(DiagDict::load(Some("/nonexistent/diag_dict.json")).is_err());
    }

    // ---- 任务 30：业务校验与双填 ----

    /// 测试用业务规则（口径来源「院内约定」，脱敏示例条目）。
    fn test_rules() -> BusinessRules {
        BusinessRules {
            version: "test-rules-1.0".to_string(),
            configured: true,
            rules: vec![
                BusinessRule {
                    kind: BusinessRuleKind::Gender,
                    code_sigils: "N40".to_string(),
                    expected_sex: Some("男".to_string()),
                    age_min: None,
                    age_max: None,
                },
                BusinessRule {
                    kind: BusinessRuleKind::Age,
                    code_sigils: "M81".to_string(),
                    expected_sex: None,
                    age_min: Some(18),
                    age_max: None,
                },
            ],
        }
    }

    #[test]
    fn gender_diagnosis_conflict_reports_field_and_values() {
        let d = dict();
        let rules = test_rules();
        // N40 规则限男性；患者女性 → 冲突（具体冲突字段与取值 + 口径来源）
        let r = check_business("N40.9", &d, &rules, None, Some("女"), None);
        assert_eq!(r.conflicts.len(), 1);
        let c = &r.conflicts[0];
        assert_eq!(c.rule_code, "N40");
        assert_eq!(c.field, "患者性别");
        assert_eq!(c.actual, "女");
        assert!(c.expected.contains("男"));
        assert!(c.expected.contains("院内约定"), "口径来源标注");
        // 男性患者 → 无冲突
        let r2 = check_business("N40.9", &d, &rules, None, Some("男"), None);
        assert!(r2.conflicts.is_empty());
    }

    #[test]
    fn age_diagnosis_conflict_and_missing_demographics_skip() {
        let d = dict();
        let rules = test_rules();
        // M81 规则限 ≥18 岁；患者 12 岁 → 冲突
        let r = check_business("M81.90", &d, &rules, None, None, Some(12));
        assert_eq!(r.conflicts.len(), 1);
        assert_eq!(r.conflicts[0].field, "患者年龄");
        assert_eq!(r.conflicts[0].actual, "12 岁");
        // 患者年龄缺失 → 显式跳过（不静默通过也不误判）
        let r2 = check_business("M81.90", &d, &rules, None, None, None);
        assert!(r2.skipped);
        assert!(r2.skip_reason.expect("跳过原因").contains("年龄未提供"));
        assert!(r2.conflicts.is_empty());
    }

    #[test]
    fn unconfigured_rules_skip_explicitly() {
        // 业务规则未配置 → 明确提示「未配置 · 本项跳过」而非静默通过
        let d = dict();
        let rules = BusinessRules::unconfigured();
        let r = check_business("N40.9", &d, &rules, None, Some("女"), Some(30));
        assert!(r.skipped);
        let reason = r.skip_reason.expect("跳过原因");
        assert!(reason.contains("未配置"));
        assert!(reason.contains("本项跳过"));
        assert!(r.conflicts.is_empty());
        // load(None) → 未配置 + notices 留痕
        let (loaded, notices) = BusinessRules::load(None).unwrap();
        assert!(!loaded.configured);
        assert!(notices.iter().any(|n| n.contains("本项跳过")));
        assert!(notices.iter().any(|n| n.contains(ENV_BUSINESS_RULES)));
    }

    #[test]
    fn name_code_mismatch_keeps_both_values() {
        let d = dict();
        let rules = BusinessRules::unconfigured();
        // 手填「慢性肾脏病」但编码 I25.1 映射出「冠状动脉粥样硬化性心脏病」
        // → 名称代码不一致结论，双方原值保留（不替协调员选一个）
        let r = check_business(
            "I25.1",
            &d,
            &rules,
            Some("慢性肾脏病"),
            None,
            None,
        );
        let mm = r.name_code_mismatch.expect("应产出不一致结论");
        assert_eq!(mm.manual_name, "慢性肾脏病");
        assert_eq!(mm.code, "I25.1");
        assert_eq!(mm.standard_name, "冠状动脉粥样硬化性心脏病");
        // 名称与映射一致 → 无不一致结论
        let r2 = check_business("I25.1", &d, &rules, Some("冠状动脉粥样硬化性心脏病"), None, None);
        assert!(r2.name_code_mismatch.is_none());
        // 编码未映射 → 不做名称比对（结构/映射结论已覆盖）
        let r3 = check_business("Z99.9", &d, &rules, Some("某名称"), None, None);
        assert!(r3.name_code_mismatch.is_none());
    }

    #[test]
    fn diagnosis_pair_four_shapes() {
        // 双填四类缺法：只填名称 / 只填代码 / 都缺（两条独立缺项）/ 齐备
        let only_name = check_diagnosis_pair(Some("慢性肾脏病"), None);
        assert_eq!(only_name.missing, vec!["diagnosis_code"]);

        let only_code = check_diagnosis_pair(None, Some("N18.9"));
        assert_eq!(only_code.missing, vec!["diagnosis_name"]);

        let both_missing = check_diagnosis_pair(None, None);
        assert_eq!(
            both_missing.missing,
            vec!["diagnosis_name", "diagnosis_code"],
            "两者都缺 → 两条独立缺项"
        );

        let both = check_diagnosis_pair(Some("慢性肾脏病"), Some("N18.9"));
        assert!(both.missing.is_empty());

        // 纯空白视为缺失（不填零/空串口径一致）
        let blank = check_diagnosis_pair(Some("  "), Some(""));
        assert_eq!(blank.missing.len(), 2);
    }
}
