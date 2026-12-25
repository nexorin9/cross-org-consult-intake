//! 规则表 DSL：算子注册表 + 规则表解释器（任务 11）。
//!
//! 把判定语义从散落函数迁移成**算子 + 规则表数据**：解释器只认规则表数据，
//! **不认具体规则**——新增一条规则只改数据（`core::rules` 的 registry 条目）
//! 不改代码。判定顺序按规则 id 稳定排序，同一输入判定顺序可复现
//! （任务 34 的一致率门禁依赖这一点）。
//!
//! ## 内置算子（任务要求的六个 + 两个有据可依的扩展）
//!
//! | 算子 | 语义 |
//! |---|---|
//! | `existence` | 字段存在性：缺哪项报哪项（标量 / `lab_items` 集合 / `lab_items[].x` 逐项） |
//! | `enum_belongs` | 枚举归属：`decision` ∈ {accept, return_for_completion, null}（null = 尚未决定，合法） |
//! | `numeric_range` | 数值阈值：配置缺失时跳过并显式提示「阈值未配置」（任务 40 细化口径标注） |
//! | `regex` | 模式匹配：`regex:<模式>:<字段>` 路径约定，不匹配产缺项 |
//! | `set_contains` | 集合归属：`set:<集合名>:<字段>`（如注册医师职务目录） |
//! | `composite` | 复合：`composite:a+b` 依次执行子算子（各自作用于 rule.fields） |
//! | `schema_enforce` | 受理单 JSON Schema 强制（R6；复用同一校验器，不过则产格式缺项并列 JSON Pointer） |
//! | `manual_review` | 按口径不产规则缺项（R9/R10 院内字典 · 经验推断——人工确认标记由归并层承接） |
//!
//! **未注册的算子 → 显式报错并跳过该规则（计数上报），不静默当成通过。**
//!
//! ## 字段路径约定（数据驱动，解释器通用解析）
//!
//! - `invitation.purpose` 等：标量字段直取；
//! - `lab_items`：集合存在性（空集合 = 缺项，不按空集合通过）；
//! - `lab_items[].org`：逐项检查（缺哪项报哪项，消息带项目名）；
//! - `optional:<字段>`：`None` 合法（本来源未携带），`Some(false)`/空 = 缺项；
//! - `when:<条件字段>=<取值>:<依赖字段>`：条件存在性（如退回时理由必填）；
//! - `set:<集合名>:<字段>` / `regex:<模式>:<字段>`：算子自带路径前缀。

use std::collections::BTreeMap;

use crate::core::model::IntakeForm;
use crate::core::rules::RuleDefinition;
use crate::core::schema;

use super::super::normalize::coding;

use super::engine::Verdict;

/// 算子函数签名。
pub type OperatorFn = fn(&IntakeForm, &RuleDefinition, &mut Vec<Verdict>);

/// 算子注册表（名称 → 实现）。
pub fn builtin_operators() -> BTreeMap<&'static str, OperatorFn> {
    let mut ops: BTreeMap<&'static str, OperatorFn> = BTreeMap::new();
    ops.insert("existence", op_existence);
    ops.insert("enum_belongs", op_enum_belongs);
    ops.insert("numeric_range", op_numeric_range);
    ops.insert("regex", op_regex);
    ops.insert("set_contains", op_set_contains);
    ops.insert("composite", op_composite);
    ops.insert("schema_enforce", op_schema_enforce);
    ops.insert("manual_review", op_manual_review);
    ops.insert("coding_layers", op_coding_layers);
    ops
}

/// DSL 执行统计（未注册算子显式计数上报，不静默当成通过）。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DslStats {
    /// 实际执行的算子次数
    pub executed: usize,
    /// 按口径跳过的规则条数（manual_review：R9/R10 人工层职责）
    pub skipped_by_caliber: usize,
    /// 未注册算子（规则 id:算子名，逐个上报）
    pub unregistered: Vec<String>,
    /// 配置缺失跳过的规则条数（numeric_range 阈值未配置）
    pub skipped_no_config: usize,
}

/// 规则表解释器：只认规则表数据，不认具体规则。
///
/// 判定顺序 = 规则 id 稳定排序；同一输入判定顺序可复现。
pub fn interpret(
    form: &IntakeForm,
    rules: &[RuleDefinition],
) -> (Vec<Verdict>, DslStats) {
    let ops = builtin_operators();
    let mut sorted: Vec<&RuleDefinition> = rules.iter().collect();
    sorted.sort_by(|a, b| a.id.cmp(b.id));

    let mut verdicts: Vec<Verdict> = Vec::new();
    let mut stats = DslStats::default();

    for rule in sorted {
        let op_expr = rule.operator.trim();
        if op_expr.is_empty() || op_expr == "manual_review" {
            // 按口径不产规则缺项（人工确认标记由归并层承接）——显式计数，不静默
            stats.skipped_by_caliber += 1;
            continue;
        }
        // 算子表达式：`+` 分隔的算子名序列（composite:a+b 形态由 op_composite 承接）
        for op_name in op_expr.split('+').map(|s| s.trim()) {
            if op_name.is_empty() {
                continue;
            }
            // composite 前缀展开（composite:a+b → 执行 a、b）
            let effective = op_name.strip_prefix("composite:").unwrap_or(op_name);
            match ops.get(effective) {
                Some(op) => {
                    op(form, rule, &mut verdicts);
                    stats.executed += 1;
                }
                None => {
                    // 未注册算子：显式报错并跳过该算子（计数上报），不静默当成通过
                    stats.unregistered.push(format!("{}:{}", rule.id, op_name));
                    tracing::warn!(
                        rule = rule.id,
                        operator = op_name,
                        "规则表算子未注册，已跳过并计数（不静默当成通过）"
                    );
                }
            }
        }
    }
    (verdicts, stats)
}

// ---------------------------------------------------------------- 判定构造

fn verdict_from(rule: &RuleDefinition, field_path: &str, message: String) -> Verdict {
    Verdict {
        rule_id: rule.id.to_string(),
        field_path: field_path.to_string(),
        severity: rule.severity,
        basis_doc: rule.basis.doc.to_string(),
        basis_clause: rule.basis.clause.to_string(),
        basis_quote: rule.basis.quote.to_string(),
        message,
    }
}

fn push_missing(rule: &RuleDefinition, field_path: &str, label: &str, out: &mut Vec<Verdict>) {
    out.push(verdict_from(
        rule,
        field_path,
        format!(
            "缺「{label}」——依据 {} {}：{}",
            rule.basis.doc, rule.basis.clause, rule.basis.quote
        ),
    ));
}

// ---------------------------------------------------------------- 字段解析

/// 标量字段取值（None = 缺失口径；布尔字段返回 Some(bool)）。
fn resolve_scalar(form: &IntakeForm, path: &str) -> Option<String> {
    let inv = &form.invitation;
    let phys = &inv.invited_physician;
    Some(match path {
        "request_id" if !form.request_id.trim().is_empty() => form.request_id.clone(),
        "region_patient_ref" => form.region_patient_ref.clone()?,
        "source_org" => form.source_org.clone()?,
        "received_at" => form.received_at.clone()?,
        "invitation.invitation_reason" => inv.invitation_reason.clone()?,
        "invitation.purpose" => inv.purpose.clone()?,
        "invitation.schedule" => inv.schedule.clone()?,
        "invitation.record_summary" => inv.record_summary.clone()?,
        "invitation.invited_physician.name" => phys.name.clone()?,
        "invitation.invited_physician.specialty" => phys.specialty.clone()?,
        "invitation.invited_physician.title" => phys.title.clone()?,
        "decision" => form.decision.map(|d| match d {
            crate::core::model::Decision::Accept => "accept".to_string(),
            crate::core::model::Decision::ReturnForCompletion => "return_for_completion".to_string(),
        })?,
        "return_reason" => form.return_reason.clone()?,
        "response_author" => form.response_author.clone()?,
        "author_role" => form.author_role.clone()?,
        "signature_present" => form.signature_present.map(|b| b.to_string())?,
        "report_attached" => form.report_attached.map(|b| b.to_string())?,
        "diagnosis_name" => form.diagnosis_name.clone()?,
        "diagnosis_code" => form.diagnosis_code.clone()?,
        "agreement_present" => form.agreement_present.map(|b| b.to_string())?,
        "realname_verified" => form.realname_verified.map(|b| b.to_string())?,
        "informed_consent" => form.informed_consent.map(|b| b.to_string())?,
        _ => return None,
    })
}

/// 布尔字段的「缺失/缺陷」判定：`None` 或 `Some(false)` 都算缺（bare 路径语义）。
fn resolve_bool_strict(form: &IntakeForm, path: &str) -> Option<bool> {
    match path {
        "signature_present" => form.signature_present,
        "report_attached" => form.report_attached,
        "agreement_present" => form.agreement_present,
        "realname_verified" => form.realname_verified,
        "informed_consent" => form.informed_consent,
        _ => None,
    }
}

/// 内置集合（set_contains / catalog 语义）。
fn builtin_set(name: &str) -> Option<Vec<String>> {
    match name {
        "physician_titles" => Some(
            ["主任医师", "副主任医师", "主治医师", "医师"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        ),
        _ => None,
    }
}

// ---------------------------------------------------------------- 算子实现

/// existence：字段存在性（缺哪项报哪项）。
fn op_existence(form: &IntakeForm, rule: &RuleDefinition, out: &mut Vec<Verdict>) {
    for field in rule.fields {
        let field = field.trim();
        // when:<条件字段>=<取值>:<依赖字段> —— 条件存在性
        if let Some(rest) = field.strip_prefix("when:") {
            let Some((cond, dependent)) = rest.split_once(':') else {
                continue;
            };
            let Some((cond_field, cond_value)) = cond.split_once('=') else {
                continue;
            };
            let current = resolve_scalar(form, cond_field.trim()).unwrap_or_default();
            if current == cond_value.trim() {
                // 条件成立 → 依赖字段必须存在
                let dep = dependent.trim();
                let label = field_label(dep);
                match resolve_bool_strict(form, dep) {
                    Some(b) => {
                        if !b {
                            push_missing(rule, dep, &label, out);
                        }
                    }
                    None => {
                        if resolve_scalar(form, dep).is_none() {
                            push_missing(rule, dep, &label, out);
                        }
                    }
                }
            }
            continue;
        }
        // optional:<字段> —— None 合法（本来源未携带），Some(false)/空 = 缺项
        if let Some(dep) = field.strip_prefix("optional:") {
            let dep = dep.trim();
            let label = field_label(dep);
            match resolve_bool_strict(form, dep) {
                Some(b) => {
                    if !b {
                        push_missing(rule, dep, &label, out);
                    }
                }
                // None：来源未携带 → 合法跳过（不产缺项；v1 口径，任务 39 结合附件结构收紧）
                None => {}
            }
            continue;
        }
        // lab_items —— 集合存在性（空集合 = 缺项，不按空集合通过）
        if field == "lab_items" {
            if form.lab_items.is_empty() {
                out.push(verdict_from(
                    rule,
                    "lab_items",
                    format!(
                        "本件无任何检查检验资料——依据 {} {}：{}",
                        rule.basis.doc, rule.basis.clause, rule.basis.quote
                    ),
                ));
            }
            continue;
        }
        // lab_items[].<字段> —— 逐项检查
        if let Some(item_field) = field.strip_prefix("lab_items[].") {
            let item_field = item_field.trim();
            for (idx, item) in form.lab_items.iter().enumerate() {
                let value = lab_item_field(item, item_field);
                let missing = value.as_deref().map(|s| s.trim().is_empty()).unwrap_or(true);
                if missing {
                    let label = item
                        .item_name
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| format!("第 {} 项", idx + 1));
                    out.push(verdict_from(
                        rule,
                        &format!("lab_items[{idx}].{item_field}"),
                        format!(
                            "检验项「{label}」缺「{}」——依据 {} {}：{}",
                            field_label(item_field),
                            rule.basis.doc,
                            rule.basis.clause,
                            rule.basis.quote
                        ),
                    ));
                }
            }
            continue;
        }
        // set:<集合名>:<字段> —— 集合归属（字段有值且不在集合 → 缺项；None 放行）
        if let Some(rest) = field.strip_prefix("set:") {
            let Some((set_name, dep)) = rest.split_once(':') else {
                continue;
            };
            let Some(members) = builtin_set(set_name.trim()) else {
                tracing::warn!(set = set_name, "set_contains 集合未注册，跳过该字段");
                continue;
            };
            if let Some(value) = resolve_scalar(form, dep.trim()) {
                if !value.trim().is_empty() && !members.contains(&value.trim().to_string()) {
                    out.push(verdict_from(
                        rule,
                        dep.trim(),
                        format!(
                            "「{value}」不在注册目录内（{set_name}）· 待人工确认——依据 {} {}：{}",
                            rule.basis.doc, rule.basis.clause, rule.basis.quote
                        ),
                    ));
                }
            }
            continue;
        }
        // regex:<模式>:<字段> —— 模式匹配
        if let Some(rest) = field.strip_prefix("regex:") {
            // 由 op_regex 承接（此处跳过，避免重复判定）
            let _ = rest;
            continue;
        }
        // 裸标量字段：缺失 = 缺项
        let label = field_label(field);
        if is_boolean_field(field) {
            match resolve_bool_strict(form, field) {
                Some(b) => {
                    if !b {
                        push_missing(rule, field, &label, out);
                    }
                }
                None => push_missing(rule, field, &label, out),
            }
        } else if resolve_scalar(form, field).is_none() {
            push_missing(rule, field, &label, out);
        }
    }
}

/// enum_belongs：decision 枚举归属（null = 尚未决定，合法；越界值 = 缺项）。
///
/// 受理单的 `Decision` 类型本身保证取值合法，schema 层另拦越界值；本算子
/// 供规则表对任意枚举字段做归属检查（合成规则与未来规则可用）。
fn op_enum_belongs(form: &IntakeForm, rule: &RuleDefinition, out: &mut Vec<Verdict>) {
    for field in rule.fields {
        let field = field.trim();
        if field != "decision" {
            continue;
        }
        match resolve_scalar(form, "decision") {
            None => {} // 尚未决定：受理侧合法状态
            Some(v) if v == "accept" || v == "return_for_completion" => {}
            Some(v) => {
                out.push(verdict_from(
                    rule,
                    "decision",
                    format!(
                        "决定取值「{v}」越界（允许：accept / return_for_completion / 尚未决定）——依据 {} {}：{}",
                        rule.basis.doc, rule.basis.clause, rule.basis.quote
                    ),
                ));
            }
        }
    }
}

/// numeric_range：数值阈值（配置缺失 → 显式跳过并提示，不按默认值硬判）。
fn op_numeric_range(form: &IntakeForm, rule: &RuleDefinition, out: &mut Vec<Verdict>) {
    // 阈值配置：CONSULT_DEADLINE_THRESHOLDS（JSON：{"out_of_hospital_hours": N}）
    let Ok(raw) = std::env::var("CONSULT_DEADLINE_THRESHOLDS") else {
        tracing::info!(rule = rule.id, "阈值未配置 · 本项跳过（不按默认值硬判）");
        return;
    };
    #[derive(serde::Deserialize)]
    struct Thresholds {
        #[serde(default)]
        out_of_hospital_hours: Option<f64>,
    }
    let Ok(t) = serde_json::from_str::<Thresholds>(&raw) else {
        tracing::warn!(rule = rule.id, "阈值配置不合契约 · 本项跳过");
        return;
    };
    let Some(hours) = t.out_of_hospital_hours else {
        tracing::info!(rule = rule.id, "阈值未配置（out_of_hospital_hours）· 本项跳过");
        return;
    };
    // 超阈判定：received_at 与当前时间
    let Some(received) = resolve_scalar(form, "received_at") else {
        out.push(verdict_from(
            rule,
            "received_at",
            format!(
                "时间不可信 · 待人工确认（received_at 缺失，无法判定会诊时限）——依据 {} {}：{}",
                rule.basis.doc, rule.basis.clause, rule.basis.quote
            ),
        ));
        return;
    };
    let elapsed_hours = match parse_received_hours(&received) {
        Some(h) => h,
        None => {
            out.push(verdict_from(
                rule,
                "received_at",
                format!(
                    "时间不可信 · 待人工确认（received_at「{received}」不合时间口径）——依据 {} {}：{}",
                    rule.basis.doc, rule.basis.clause, rule.basis.quote
                ),
            ));
            return;
        }
    };
    if elapsed_hours > hours {
        out.push(verdict_from(
            rule,
            "received_at",
            format!(
                "会诊时限超阈：已 {} 小时 > 阈值 {} 小时（口径来源：{}）——依据 {} {}：{}",
                elapsed_hours,
                hours,
                rule.caliber_display(),
                rule.basis.doc,
                rule.basis.clause,
                rule.basis.quote
            ),
        ));
    }
}

fn parse_received_hours(raw: &str) -> Option<f64> {
    // 支持 "YYYY-MM-DD HH:MM[:SS]" 与 "YYYY-MM-DD"（日期按当日 00:00）
    use chrono::{DateTime, Local, NaiveDate, NaiveDateTime};
    let trimmed = raw.trim();
    let parsed: Option<NaiveDateTime> =
        NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S")
            .or_else(|_| NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M"))
            .or_else(|_| {
                NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
                    .map(|d| d.and_hms_opt(0, 0, 0).expect("合法零点"))
            })
            .ok();
    let dt: DateTime<Local> = parsed?.and_local_timezone(Local).latest()?;
    let elapsed = Local::now().signed_duration_since(dt);
    Some(elapsed.num_seconds() as f64 / 3600.0)
}

/// regex：模式匹配（`regex:<模式>:<字段>` 路径由 op_existence 跳过、此处执行）。
fn op_regex(form: &IntakeForm, rule: &RuleDefinition, out: &mut Vec<Verdict>) {
    for field in rule.fields {
        let field = field.trim();
        let Some(rest) = field.strip_prefix("regex:") else {
            continue;
        };
        let Some((pattern, dep)) = rest.split_once(':') else {
            continue;
        };
        let Ok(re) = regex_lite::Regex::new(pattern) else {
            tracing::warn!(pattern = pattern, "regex 算子模式非法，跳过该字段");
            continue;
        };
        if let Some(value) = resolve_scalar(form, dep.trim()) {
            if !value.trim().is_empty() && !re.is_match(&value) {
                out.push(verdict_from(
                    rule,
                    dep.trim(),
                    format!(
                        "「{value}」不合模式 {pattern}——依据 {} {}：{}",
                        rule.basis.doc, rule.basis.clause, rule.basis.quote
                    ),
                ));
            }
        }
    }
}

/// 极简正则引擎（无外部依赖）：token 化 + 递归回溯匹配。
///
/// 支持：字面量、`.`、`*`、`+`、`^`（首锚点）、`$`（尾锚点）、`\d` `\D` `\w`、
/// 转义字面量（`\.` 等）与字符组 `[abc]` / `[^abc]`。模式规模小（字段级校验），
/// 贪婪计数 + 回溯足以覆盖规则表用例；不支持的形态构造期报错（算子层告警跳过）。
mod regex_lite {
    /// token 化的模式。
    #[derive(Debug, Clone)]
    enum Tok {
        Lit(char),
        Any,
        Digit,
        NotDigit,
        Word,
        Class(Vec<char>, bool), // (字符集, 取反)
        Star,
        Plus,
        StartAnchor,
        EndAnchor,
    }

    pub struct Regex {
        toks: Vec<Tok>,
    }

    impl Regex {
        pub fn new(pattern: &str) -> Result<Self, ()> {
            if pattern.is_empty() {
                return Err(());
            }
            let chars: Vec<char> = pattern.chars().collect();
            let mut toks: Vec<Tok> = Vec::new();
            let mut i = 0;
            while i < chars.len() {
                let c = chars[i];
                match c {
                    '^' if i == 0 => toks.push(Tok::StartAnchor),
                    '$' if i + 1 == chars.len() => toks.push(Tok::EndAnchor),
                    '*' => {
                        if toks.is_empty() {
                            return Err(());
                        }
                        toks.push(Tok::Star);
                    }
                    '+' => {
                        if toks.is_empty() {
                            return Err(());
                        }
                        toks.push(Tok::Plus);
                    }
                    '.' => toks.push(Tok::Any),
                    '\\' => {
                        let Some(&e) = chars.get(i + 1) else { return Err(()) };
                        match e {
                            'd' => toks.push(Tok::Digit),
                            'D' => toks.push(Tok::NotDigit),
                            'w' => toks.push(Tok::Word),
                            other => toks.push(Tok::Lit(other)),
                        }
                        i += 1;
                    }
                    '[' => {
                        let mut j = i + 1;
                        let negate = chars.get(j) == Some(&'^');
                        if negate {
                            j += 1;
                        }
                        let mut set = Vec::new();
                        while j < chars.len() && chars[j] != ']' {
                            set.push(chars[j]);
                            j += 1;
                        }
                        if j >= chars.len() {
                            return Err(());
                        }
                        toks.push(Tok::Class(set, negate));
                        i = j;
                    }
                    other => toks.push(Tok::Lit(other)),
                }
                i += 1;
            }
            Ok(Self { toks })
        }

        pub fn is_match(&self, text: &str) -> bool {
            let chars: Vec<char> = text.chars().collect();
            if matches!(self.toks.first(), Some(Tok::StartAnchor)) {
                return self.m(&chars, 0, 1);
            }
            // 非锚定：任一位置起匹配
            (0..=chars.len()).any(|s| self.m(&chars, s, 0))
        }

        /// 递归回溯匹配。
        fn m(&self, t: &[char], ti: usize, pi: usize) -> bool {
            if pi >= self.toks.len() {
                return true;
            }
            match &self.toks[pi] {
                Tok::EndAnchor => pi + 1 == self.toks.len() && ti == t.len(),
                Tok::Star => {
                    if pi == 0 {
                        return false;
                    }
                    let atom = self.toks[pi - 1].clone();
                    // 贪婪：先数最长匹配，再回溯
                    let mut count = 0;
                    let mut pos = ti;
                    while pos < t.len() && self.atom_matches(&atom, t[pos]) {
                        count += 1;
                        pos += 1;
                    }
                    let mut n = count;
                    loop {
                        if self.m(t, ti + n, pi + 1) {
                            return true;
                        }
                        if n == 0 {
                            return false;
                        }
                        n -= 1;
                    }
                }
                Tok::Plus => {
                    if pi == 0 {
                        return false;
                    }
                    let atom = self.toks[pi - 1].clone();
                    let mut count = 0;
                    let mut pos = ti;
                    while pos < t.len() && self.atom_matches(&atom, t[pos]) {
                        count += 1;
                        pos += 1;
                    }
                    if count == 0 {
                        return false;
                    }
                    let mut n = count;
                    loop {
                        if self.m(t, ti + n, pi + 1) {
                            return true;
                        }
                        if n == 1 {
                            return false;
                        }
                        n -= 1;
                    }
                }
                atom => {
                    if ti < t.len() && self.atom_matches(atom, t[ti]) {
                        self.m(t, ti + 1, pi + 1)
                    } else {
                        false
                    }
                }
            }
        }

        fn atom_matches(&self, atom: &Tok, c: char) -> bool {
            match atom {
                Tok::Lit(p) => *p == c,
                Tok::Any => true,
                Tok::Digit => c.is_ascii_digit(),
                Tok::NotDigit => !c.is_ascii_digit(),
                Tok::Word => c.is_alphanumeric() || c == '_',
                Tok::Class(set, negate) => set.contains(&c) != *negate,
                _ => false, // 锚点/量词不作为原子匹配
            }
        }
    }
}

/// set_contains：集合归属（`set:<集合名>:<字段>` 由 op_existence 承接；
/// 本算子用于 composite 场景的独立调用）。
fn op_set_contains(form: &IntakeForm, rule: &RuleDefinition, out: &mut Vec<Verdict>) {
    // 复用 existence 的 set: 路径解析（同一语义入口）
    op_existence(form, rule, out);
}

/// composite：`composite:a+b` 已在解释器展开；此处为独立复合入口（子算子
/// 表达式来自 rule.operator 的 composite: 前缀段）。
fn op_composite(form: &IntakeForm, rule: &RuleDefinition, out: &mut Vec<Verdict>) {
    // 解释器已把 composite: 前缀展开为子算子序列；直接调用即重复执行。
    // 独立 composite 规则（operator = "composite"）按 fields 走 existence 语义。
    op_existence(form, rule, out);
}

/// schema_enforce：受理单 JSON Schema 强制（R6；复用同一校验器）。
fn op_schema_enforce(form: &IntakeForm, rule: &RuleDefinition, out: &mut Vec<Verdict>) {
    let issues = schema::validate(form);
    if issues.is_empty() {
        return;
    }
    let paths: Vec<String> = issues
        .iter()
        .map(|i| {
            format!(
                "{}[{}]",
                if i.path.is_empty() { "/".to_string() } else { i.path.clone() },
                i.keyword
            )
        })
        .collect();
    out.push(verdict_from(
        rule,
        "<schema:intake>",
        format!(
            "提交物未落为本院统一会诊单格式（{} 处结构不合：{}）——依据 {} {}：{}",
            issues.len(),
            paths.join("、"),
            rule.basis.doc,
            rule.basis.clause,
            rule.basis.quote
        ),
    ));
}

/// manual_review：按口径不产规则缺项（R9/R10；人工确认标记由归并层承接）。
fn op_manual_review(_form: &IntakeForm, _rule: &RuleDefinition, _out: &mut Vec<Verdict>) {
    // 无操作：解释器对 manual_review 已按 skipped_by_caliber 计数
}

/// coding_layers：R5 编码三层校验汇总（结构 / 字典 / 业务——任务 29/30 的结论
/// 在此聚合为可查询的 R5 缺项，缺项注明哪一层不合）。
///
/// - R5 前置：名称与代码双填——名称未填不做编码校验（existence 报双填缺项）；
/// - 结构层不合规 → R5 缺项（短路，不进字典/业务层，与任务 29 口径一致）；
/// - 字典层未映射 → R5 缺项（标「待人工确认」，不按相似度猜）；
/// - 业务层（性别-诊断 / 年龄-诊断）规则配置化——未配置显式跳过（tracing 提示，
///   不静默通过）；患者人口学信息缺失时相关规则显式跳过（任务 30 口径）；
/// - 名称代码不一致 → R5 缺项（保留双方原值，协调员核对）。
fn op_coding_layers(form: &IntakeForm, rule: &RuleDefinition, out: &mut Vec<Verdict>) {
    // R5 前置：双填——名称未填不做编码校验
    let name_filled = form
        .diagnosis_name
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if !name_filled {
        return;
    }
    let Some(code) = form.diagnosis_code.clone().filter(|s| !s.trim().is_empty()) else {
        return; // 代码未填：existence 报双填缺项
    };

    // 字典加载（配置缺失 → 内置替身 + tracing 留痕）
    let dict = match coding::DiagDict::load(
        std::env::var(coding::ENV_DIAG_DICT).ok().as_deref(),
    ) {
        Ok((d, notices)) => {
            for n in &notices {
                tracing::info!(rule = rule.id, "{n}");
            }
            d
        }
        Err(e) => {
            tracing::warn!(rule = rule.id, error = %e, "诊断字典加载失败，结构/字典层跳过");
            return;
        }
    };
    let check = coding::check_coding(&code, &dict);

    // 结构层
    if let Some(issue) = &check.structure_issue {
        out.push(verdict_from(
            rule,
            "diagnosis_code",
            format!(
                "R5 结构层不合：{issue}——依据 {} {}：{}",
                rule.basis.doc, rule.basis.clause, rule.basis.quote
            ),
        ));
        return; // 短路：结构不合规不进字典/业务层
    }
    // 字典层
    if !check.mapped {
        out.push(verdict_from(
            rule,
            "diagnosis_code",
            format!(
                "R5 字典层不合：编码未映射 · 待人工确认（不按相似度猜最接近的编码；字典版本 {}）——依据 {} {}：{}",
                check.dict_version, rule.basis.doc, rule.basis.clause, rule.basis.quote
            ),
        ));
        return; // 未映射不做业务比对（无标准名可核）
    }

    // 业务层（规则配置化；未配置显式跳过）
    let rules = match coding::BusinessRules::load(
        std::env::var(coding::ENV_BUSINESS_RULES).ok().as_deref(),
    ) {
        Ok((r, notices)) => {
            for n in &notices {
                tracing::info!(rule = rule.id, "{n}");
            }
            r
        }
        Err(e) => {
            tracing::warn!(rule = rule.id, error = %e, "业务规则加载失败，业务层跳过");
            coding::BusinessRules::unconfigured()
        }
    };
    if !rules.configured {
        tracing::info!(
            rule = rule.id,
            "业务校验规则未配置 · R5 业务层本项跳过（显式提示，不静默通过）"
        );
        // 注意：业务层跳过后仍做名称代码一致性比对（它依赖字典映射结果，
        // 不依赖业务规则配置——check_business 内部先算不一致再按未配置跳过）
    }
    // 患者人口学信息：v1 受理单暂无独立字段（待摘要映射/界面接入后传入）；
    // 缺失时 check_business 对相关规则显式跳过（任务 30 口径）
    let biz = coding::check_business(
        &code,
        &dict,
        &rules,
        form.diagnosis_name.as_deref(),
        None,
        None,
    );
    for c in &biz.conflicts {
        out.push(verdict_from(
            rule,
            "diagnosis_code",
            format!(
                "R5 业务层不合：{} 实际「{}」期望「{}」——依据 {} {}：{}",
                c.field, c.actual, c.expected, rule.basis.doc, rule.basis.clause, rule.basis.quote
            ),
        ));
    }
    // 名称代码不一致（保留双方原值）
    if let Some(mm) = &biz.name_code_mismatch {
        out.push(verdict_from(
            rule,
            "diagnosis_code",
            format!(
                "R5 名称代码不一致：手填「{}」vs 编码 {} 映射「{}」（双方原值保留，协调员核对）——依据 {} {}：{}",
                mm.manual_name, mm.code, mm.standard_name, rule.basis.doc, rule.basis.clause, rule.basis.quote
            ),
        ));
    }
}

// ---------------------------------------------------------------- 字段标签

fn field_label(path: &str) -> String {
    match path.rsplit('.').next().unwrap_or(path) {
        "invitation_reason" => "邀请事由".to_string(),
        "purpose" => "目的".to_string(),
        "schedule" => "时间安排".to_string(),
        "record_summary" => "病历摘要".to_string(),
        "specialty" => "拟邀请医师专业".to_string(),
        "title" => "技术职务任职资格".to_string(),
        "name" => "拟邀请医师姓名".to_string(),
        "return_reason" => "退回理由".to_string(),
        "decision" => "受理决定".to_string(),
        "signature_present" => "医师签名".to_string(),
        "author_role" => "作者角色".to_string(),
        "report_attached" => "诊疗报告".to_string(),
        "org" => "提供机构".to_string(),
        "performed_at" => "检查检验时间".to_string(),
        "report_no" => "报告号".to_string(),
        "item_name" => "检验项目".to_string(),
        "item_code" => "检验编码".to_string(),
        "value" => "检验值".to_string(),
        "unit" => "单位".to_string(),
        "ref_range" => "参考区间".to_string(),
        "diagnosis_name" => "诊断名称".to_string(),
        "diagnosis_code" => "诊断代码".to_string(),
        "agreement_present" => "机构外合作协议".to_string(),
        "realname_verified" => "实名核验".to_string(),
        "informed_consent" => "知情同意".to_string(),
        "received_at" => "收到时间".to_string(),
        other => other.to_string(),
    }
}

fn is_boolean_field(path: &str) -> bool {
    matches!(
        path.rsplit(':').next().unwrap_or(path),
        "signature_present" | "report_attached" | "agreement_present" | "realname_verified" | "informed_consent"
    )
}

fn lab_item_field(item: &crate::core::model::LabItem, field: &str) -> Option<String> {
    Some(match field {
        "item_name" => item.item_name.clone()?,
        "item_code" => item.item_code.clone()?,
        "value" => item.value.clone()?,
        "unit" => item.unit.clone()?,
        "ref_range" => item.ref_range.clone()?,
        "org" => item.org.clone()?,
        "performed_at" => item.performed_at.clone()?,
        "report_no" => item.report_no.clone()?,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::engine::Severity;
    use crate::core::model::{Decision, Invitation, InvitedPhysician, LabItem};
    use crate::core::rules;

    fn base_form() -> IntakeForm {
        IntakeForm {
            request_id: "REQ-DSL-0001".to_string(),
            source_format: "xlsx".to_string(),
            invitation: Invitation {
                invitation_reason: Some("事由".into()),
                purpose: Some("目的".into()),
                schedule: Some("时间".into()),
                record_summary: Some("摘要".into()),
                invited_physician: InvitedPhysician {
                    name: Some("甲".into()),
                    specialty: Some("肾内科".into()),
                    title: Some("副主任医师".into()),
                },
            },
            lab_items: vec![LabItem {
                item_name: Some("血清肌酐".into()),
                org: Some("示例镇卫生院".into()),
                performed_at: Some("2026-03-11".into()),
                report_no: Some("RPT-1".into()),
                ..Default::default()
            }],
            diagnosis_name: Some("慢性肾脏病".into()),
            diagnosis_code: Some("N18.9".into()),
            // 收到时间：完整合格件应有；近期时间（阈值配置窗口内也不超阈）
            received_at: Some("2026-12-01 09:00:00".to_string()),
            agreement_present: Some(true),
            realname_verified: Some(true),
            informed_consent: Some(true),
            ..Default::default()
        }
    }

    #[test]
    fn interpreter_matches_handwritten_r1_r4_golden() {
        // 注册表驱动判定与手写判定一致（R1 / R4 金标准用例）
        let table = rules::registry();

        // R1 金标准：缺技术职务任职资格 → 1 条缺项（与任务 1 竖切同口径）
        let mut form = base_form();
        form.invitation.invited_physician.title = None;
        let (verdicts, stats) = interpret(&form, &table);
        assert!(stats.unregistered.is_empty());
        let r1: Vec<&Verdict> = verdicts.iter().filter(|v| v.rule_id == "R1").collect();
        assert_eq!(r1.len(), 1);
        assert_eq!(r1[0].field_path, "invitation.invited_physician.title");
        assert_eq!(r1[0].severity, Severity::Blocking);
        assert!(!r1[0].basis_clause.is_empty());
        assert!(!r1[0].basis_quote.is_empty());

        // R4 金标准：缺 org + report_no → 2 条逐项缺项
        let mut form2 = base_form();
        form2.lab_items[0].org = None;
        form2.lab_items[0].report_no = None;
        let (verdicts2, _) = interpret(&form2, &table);
        let r4: Vec<&Verdict> = verdicts2.iter().filter(|v| v.rule_id == "R4").collect();
        assert_eq!(r4.len(), 2);
        let paths: Vec<&str> = r4.iter().map(|v| v.field_path.as_str()).collect();
        assert!(paths.contains(&"lab_items[0].org"));
        assert!(paths.contains(&"lab_items[0].report_no"));

        // R4 金标准：整份无检验项 → 1 条集合缺项（不按空集合通过）
        let mut form3 = base_form();
        form3.lab_items.clear();
        let (verdicts3, _) = interpret(&form3, &table);
        assert!(verdicts3
            .iter()
            .any(|v| v.rule_id == "R4" && v.field_path == "lab_items"));
    }

    #[test]
    fn complete_form_yields_no_verdicts() {
        let table = rules::registry();
        let (verdicts, stats) = interpret(&base_form(), &table);
        assert!(verdicts.is_empty(), "{verdicts:?}");
        assert!(stats.unregistered.is_empty());
        // R9/R10 按口径跳过（manual_review）
        assert!(stats.skipped_by_caliber >= 2);
    }

    #[test]
    fn unregistered_operator_is_reported_not_silent() {
        // 未注册算子 → 显式报错并跳过该算子（计数上报），不静默当成通过
        let mut rule = rules::registry()
            .into_iter()
            .find(|r| r.id == "R1")
            .expect("R1 应在表内");
        rule.operator = "existence+bogus_operator";
        let (verdicts, stats) = interpret(&base_form(), std::slice::from_ref(&rule));
        assert_eq!(stats.unregistered, vec!["R1:bogus_operator"]);
        // 已注册算子照常执行（existence 对完整表单无缺项）
        assert!(verdicts.is_empty());
    }

    #[test]
    fn judgment_order_is_stable_by_rule_id() {
        let table = rules::registry();
        let mut form = base_form();
        form.invitation.invited_physician.title = None;
        form.diagnosis_code = None;
        form.lab_items[0].org = None;
        let first = interpret(&form, &table).0;
        for _ in 0..4 {
            assert_eq!(interpret(&form, &table).0, first, "同一输入判定顺序必须可复现");
        }
        // 顺序按规则 id：R1 在 R4/R5 之前
        let ids: Vec<&str> = first.iter().map(|v| v.rule_id.as_str()).collect();
        let r1_pos = ids.iter().position(|i| *i == "R1").unwrap();
        let r4_pos = ids.iter().position(|i| *i == "R4").unwrap();
        assert!(r1_pos < r4_pos);
    }

    #[test]
    fn r2_conditional_existence_via_when_path() {
        // when:decision=return_for_completion:return_reason —— 退回时理由必填
        let mut form = base_form();
        form.decision = Some(Decision::ReturnForCompletion);
        form.return_reason = None;
        let rule = rules::registry()
            .into_iter()
            .find(|r| r.id == "R2")
            .expect("R2 应在表内");
        let (verdicts, _) = interpret(&form, std::slice::from_ref(&rule));
        assert!(verdicts.iter().any(|v| v.field_path == "return_reason"));
        // 受理决定不要求理由
        let mut form2 = base_form();
        form2.decision = Some(Decision::Accept);
        let (verdicts2, _) = interpret(&form2, std::slice::from_ref(&rule));
        assert!(verdicts2.is_empty());
    }

    #[test]
    fn r7_optional_semantics_none_legal_false_defect() {
        let rule = rules::registry()
            .into_iter()
            .find(|r| r.id == "R7")
            .expect("R7 应在表内");
        // None（来源未携带）→ 合法跳过
        let mut form = base_form();
        form.agreement_present = None;
        let (verdicts, _) = interpret(&form, std::slice::from_ref(&rule));
        assert!(verdicts.is_empty());
        // Some(false) → 缺项
        let mut form2 = base_form();
        form2.agreement_present = Some(false);
        let (verdicts2, _) = interpret(&form2, std::slice::from_ref(&rule));
        assert_eq!(verdicts2.len(), 1);
        assert_eq!(verdicts2[0].field_path, "agreement_present");
    }

    #[test]
    fn r3_set_membership_catalog() {
        let rule = rules::registry()
            .into_iter()
            .find(|r| r.id == "R3")
            .expect("R3 应在表内");
        // 角色在目录内 → 无缺项
        let mut form = base_form();
        form.response_author = Some("乙".into());
        form.author_role = Some("副主任医师".into());
        form.signature_present = Some(true);
        form.report_attached = Some(true);
        let (verdicts, _) = interpret(&form, std::slice::from_ref(&rule));
        assert!(verdicts.is_empty());
        // 角色目录外 → 缺项（待人工确认口径）
        let mut form2 = form.clone();
        form2.author_role = Some("行政助理".into());
        let (verdicts2, _) = interpret(&form2, std::slice::from_ref(&rule));
        assert_eq!(verdicts2.len(), 1);
        assert_eq!(verdicts2[0].field_path, "author_role");
        // 签名缺失（Some(false)）→ optional 语义产缺项
        let mut form3 = form.clone();
        form3.signature_present = Some(false);
        let (verdicts3, _) = interpret(&form3, std::slice::from_ref(&rule));
        assert!(verdicts3.iter().any(|v| v.field_path == "signature_present"));
    }

    #[test]
    fn regex_operator_matches_patterns() {
        // regex 算子：字段有值且不匹配模式 → 缺项
        let mut rule = rules::registry()
            .into_iter()
            .find(|r| r.id == "R1")
            .expect("R1 应在表内");
        rule.operator = "regex";
        rule.fields = &["regex:^\\d+$:received_at"];
        // received_at 缺失 → 不产缺项（无值可匹配）
        let mut form = base_form();
        form.received_at = None;
        let (verdicts, _) = interpret(&form, std::slice::from_ref(&rule));
        assert!(verdicts.is_empty());
        // received_at 为数字 → 匹配
        let mut form2 = base_form();
        form2.received_at = Some("20260312".to_string());
        let (v2, _) = interpret(&form2, std::slice::from_ref(&rule));
        assert!(v2.is_empty());
        // received_at 非数字 → 缺项
        let mut form3 = base_form();
        form3.received_at = Some("昨天".to_string());
        let (v3, _) = interpret(&form3, std::slice::from_ref(&rule));
        assert_eq!(v3.len(), 1);
        assert_eq!(v3[0].field_path, "received_at");
    }

    #[test]
    fn r8_threshold_configured_unconfigured_and_clock() {
        // 任务 40 三组用例（单测试串行执行）。
        // 并发安全说明：阈值设为 100000 小时（约 11 年）——其他并行测试的
        // base_form.received_at（2026-03，约 6800 小时前）远低于该阈值，
        // 即使在本测试设置 env 的窗口内跑到 R8 也不会产缺项（不污染并行测试）。
        let rule = rules::registry()
            .into_iter()
            .find(|r| r.id == "R8")
            .expect("R8 应在表内");

        // ① 阈值已配置：received_at 早已超阈 → 产缺项（带口径来源标注）
        std::env::set_var("CONSULT_DEADLINE_THRESHOLDS", r#"{"out_of_hospital_hours": 100000}"#);
        let mut form = base_form();
        form.received_at = Some("2000-01-01 00:00:00".to_string()); // 约 26 万小时前 > 10 万
        let (verdicts, _) = interpret(&form, std::slice::from_ref(&rule));
        assert_eq!(verdicts.len(), 1, "超阈应产一条 R8：{verdicts:?}");
        assert!(verdicts[0].message.contains("超阈"), "缺项文案：{}", verdicts[0].message);
        assert!(
            verdicts[0].message.contains("口径来源"),
            "判定结论带口径来源标注（不伪装成国家标准）：{}",
            verdicts[0].message
        );
        assert!(verdicts[0].message.contains("地方细则") || verdicts[0].message.contains("待录入"));

        // ② 阈值未配置：即使早已超阈也不按默认值硬判（显式跳过）
        std::env::remove_var("CONSULT_DEADLINE_THRESHOLDS");
        let (verdicts2, _) = interpret(&form, std::slice::from_ref(&rule));
        assert!(verdicts2.is_empty(), "阈值未配置不得硬判：{verdicts2:?}");

        // ③ 时钟不可信：received_at 缺失 / 不合时间口径 → 标待人工确认不硬判
        std::env::set_var("CONSULT_DEADLINE_THRESHOLDS", r#"{"out_of_hospital_hours": 100000}"#);
        let mut form_missing = base_form();
        form_missing.received_at = None;
        let (v3, _) = interpret(&form_missing, std::slice::from_ref(&rule));
        assert_eq!(v3.len(), 1);
        assert!(v3[0].message.contains("时间不可信"));
        assert!(v3[0].message.contains("待人工确认"));

        let mut form_bad = base_form();
        form_bad.received_at = Some("去年".to_string());
        let (v4, _) = interpret(&form_bad, std::slice::from_ref(&rule));
        assert_eq!(v4.len(), 1);
        assert!(v4[0].message.contains("时间不可信"));

        // 清理（不影响其他测试）
        std::env::remove_var("CONSULT_DEADLINE_THRESHOLDS");
    }

    #[test]
    fn manual_review_rules_produce_no_verdicts() {
        // R9/R10（manual_review）按口径不产规则缺项
        let table = rules::registry();
        let manual: Vec<RuleDefinition> = table
            .iter()
            .filter(|r| r.operator == "manual_review")
            .cloned()
            .collect();
        assert_eq!(manual.len(), 2, "R9/R10 两条");
        let (verdicts, stats) = interpret(&base_form(), &manual);
        assert!(verdicts.is_empty());
        assert_eq!(stats.skipped_by_caliber, 2);
    }

    // ---- 任务 38：R5 编码三层校验汇总 ----

    fn r5_rule() -> RuleDefinition {
        rules::registry()
            .into_iter()
            .find(|r| r.id == "R5")
            .expect("R5 应在表内")
    }

    #[test]
    fn r5_structure_layer_failure_reports_layer() {
        // 结构层不合规 → R5 缺项注明「结构层」（短路不进字典/业务层）
        let mut form = base_form();
        form.diagnosis_code = Some("n18.9".to_string()); // 小写 → 结构层字符集
        let (verdicts, _) = interpret(&form, std::slice::from_ref(&r5_rule()));
        let r5: Vec<&Verdict> = verdicts.iter().filter(|v| v.rule_id == "R5").collect();
        assert_eq!(r5.len(), 1);
        assert!(r5[0].message.contains("结构层"), "缺项注明哪一层：{}", r5[0].message);
        assert!(r5[0].message.contains("大写英文字母"));
        assert!(!r5[0].basis_clause.is_empty(), "记录依据条款");
    }

    #[test]
    fn r5_dictionary_layer_unmapped_reports_layer() {
        // 字典层未映射 → R5 缺项「待人工确认」（不按相似度猜）
        let mut form = base_form();
        form.diagnosis_code = Some("Z99.9".to_string()); // 结构合规但字典没有
        let (verdicts, _) = interpret(&form, std::slice::from_ref(&r5_rule()));
        let r5: Vec<&Verdict> = verdicts.iter().filter(|v| v.rule_id == "R5").collect();
        assert_eq!(r5.len(), 1);
        assert!(r5[0].message.contains("字典层"), "缺项注明哪一层：{}", r5[0].message);
        assert!(r5[0].message.contains("待人工确认"));
        assert!(r5[0].message.contains("不按相似度猜"));
    }

    #[test]
    fn r5_name_code_mismatch_keeps_both_values() {
        // 名称代码不一致 → R5 缺项（双方原值保留，协调员核对）
        let mut form = base_form();
        form.diagnosis_name = Some("慢性肾脏病".to_string());
        form.diagnosis_code = Some("I25.1".to_string()); // 映射出「冠状动脉粥样硬化性心脏病」
        let (verdicts, _) = interpret(&form, std::slice::from_ref(&r5_rule()));
        let r5: Vec<&Verdict> = verdicts.iter().filter(|v| v.rule_id == "R5").collect();
        assert_eq!(r5.len(), 1);
        assert!(r5[0].message.contains("名称代码不一致"));
        assert!(r5[0].message.contains("慢性肾脏病"), "手填原值保留");
        assert!(r5[0].message.contains("冠状动脉粥样硬化性心脏病"), "映射标准名保留");
    }

    #[test]
    fn r5_dual_fill_precondition_skips_coding_check() {
        // R5 前置：名称未填 → 不做编码校验，直接报双填缺项
        let mut form = base_form();
        form.diagnosis_name = None;
        form.diagnosis_code = Some("n18.9".to_string()); // 即使代码结构不合规
        let (verdicts, _) = interpret(&form, std::slice::from_ref(&r5_rule()));
        let r5: Vec<&Verdict> = verdicts.iter().filter(|v| v.rule_id == "R5").collect();
        // 只有双填缺项（diagnosis_name），没有编码三层校验缺项
        assert_eq!(r5.len(), 1);
        assert_eq!(r5[0].field_path, "diagnosis_name");
        assert!(!r5[0].message.contains("结构层"));
        assert!(!r5[0].message.contains("字典层"));
    }

    #[test]
    fn r5_business_layer_unconfigured_skips_explicitly() {
        // 业务层规则未配置 → 显式跳过（不静默通过也不产缺项）；
        // 完整表单（编码已映射 + 名称一致）→ R5 零缺项
        std::env::remove_var(coding::ENV_BUSINESS_RULES);
        let (verdicts, _) = interpret(&base_form(), std::slice::from_ref(&r5_rule()));
        assert!(verdicts.is_empty(), "未配置业务规则时完整表单 R5 应零缺项：{verdicts:?}");
    }
}
