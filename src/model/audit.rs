//! 可审计调用元数据 + JSONL 日志分片轮转（任务 45）。
//!
//! - 每次调用落元数据（request_id / model / prompt_hash / schema_hash / attempts /
//!   latency_ms / token_in / token_out / validation_issues / result 十字段），
//!   **不落患者可识别明细**；
//! - 日志以 JSONL 分片写（按大小分片），文件名带序号，超过上限（默认 90 片，
//!   可配）回收最旧分片；
//! - **轮转不删审计表**：SQLite 调用审计表保留最近 N 条（可配），日志分片只承担
//!   调试期回放；
//! - 敏感字段过滤：提示与响应体入日志前过一遍脱敏（患者姓名、住院号、身份证
//!   样式串、手机号）。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

use super::gateway::CallMetadata;

/// 审计环境变量位。
pub const ENV_AUDIT_DIR: &str = "CONSULT_AUDIT_DIR";
pub const ENV_AUDIT_DB: &str = "CONSULT_AUDIT_DB";
pub const ENV_AUDIT_MAX_SHARDS: &str = "CONSULT_AUDIT_MAX_SHARDS";
pub const ENV_AUDIT_SQLITE_KEEP: &str = "CONSULT_AUDIT_SQLITE_KEEP";

/// 审计配置（默认值 + 环境变量覆盖）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditConfig {
    /// JSONL 分片目录（默认 `data/audit`）
    pub dir: PathBuf,
    /// 分片大小上限（字节；默认 1 MiB——按大小分片）
    pub shard_max_bytes: u64,
    /// 分片数量上限（默认 90；超过回收最旧分片）
    pub max_shards: usize,
    /// SQLite 审计库路径（默认 `data/audit.db`）
    pub db_path: PathBuf,
    /// SQLite 审计表保留条数（默认 1000）
    pub sqlite_keep: usize,
}

impl Default for AuditConfig {
    fn default() -> Self {
        Self {
            dir: PathBuf::from("data/audit"),
            shard_max_bytes: 1024 * 1024,
            max_shards: 90,
            db_path: PathBuf::from("data/audit.db"),
            sqlite_keep: 1000,
        }
    }
}

impl AuditConfig {
    /// 从环境变量加载（缺省 → 默认值）。
    pub fn from_env() -> Self {
        let mut cfg = Self::default();
        if let Some(dir) = std::env::var(ENV_AUDIT_DIR).ok().filter(|s| !s.trim().is_empty()) {
            cfg.dir = PathBuf::from(dir);
        }
        if let Some(db) = std::env::var(ENV_AUDIT_DB).ok().filter(|s| !s.trim().is_empty()) {
            cfg.db_path = PathBuf::from(db);
        }
        if let Some(n) = std::env::var(ENV_AUDIT_MAX_SHARDS)
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|n| *n > 0)
        {
            cfg.max_shards = n;
        }
        if let Some(n) = std::env::var(ENV_AUDIT_SQLITE_KEEP)
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|n| *n > 0)
        {
            cfg.sqlite_keep = n;
        }
        cfg
    }
}

/// 一条审计记录（元数据十字段 + 脱敏后的提示/响应摘录，调试期回放用）。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AuditRecord {
    /// 记录时间（RFC3339 本地）
    pub recorded_at: String,
    /// 调用元数据（十字段齐备）
    pub metadata: CallMetadata,
    /// 提示摘录（**脱敏后**，截断 500 字符）
    pub prompt_excerpt: String,
    /// 响应摘录（**脱敏后**，截断 500 字符）
    pub response_excerpt: String,
}

// ---------------------------------------------------------------- 敏感字段脱敏

/// 脱敏：患者姓名、住院号、身份证样式串、手机号 → 占位符（入日志前过一遍）。
///
/// 规则（保守匹配，避免误伤业务字段）：
/// - 身份证样式串：18 位（末位 X/x）或 15 位纯数字 → `[已脱敏:证件]`；
/// - 手机号：1[3-9] 开头 11 位 → `[已脱敏:电话]`；
/// - 住院号 / 病案号 / 门诊号 / 病历号 / 就诊ID 后跟的标识符 → `字段=[已脱敏]`；
/// - 「患者姓名：XXX」明示姓名 → `[已脱敏]`。
pub fn mask_sensitive(text: &str) -> String {
    // 先标签类（住院号/姓名），再数字类（证件/电话）——顺序避免标签值被数字规则误拆
    let labeled = mask_label_pass(text);
    mask_digits_pass(&labeled)
}

/// 扫描替换连续数字串（长度 15/18 且符合证件样式）与手机号。
fn mask_digits_pass(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            // 收集连续数字段（允许末位 X/x 用于身份证）
            let mut j = i;
            let mut digits = String::new();
            while j < chars.len() && (chars[j].is_ascii_digit() || ((chars[j] == 'X' || chars[j] == 'x') && !digits.is_empty())) {
                if chars[j].is_ascii_digit() {
                    digits.push(chars[j]);
                } else {
                    digits.push(chars[j]);
                }
                j += 1;
            }
            let len = digits.chars().filter(|c| c.is_ascii_digit()).count();
            let total = digits.chars().count();
            // 身份证样式：18 位（数字 + 可带末位 X/x）或 15 位纯数字
            let all_id_chars =
                digits.chars().all(|c| c.is_ascii_digit() || c == 'X' || c == 'x');
            let starts_digit = digits
                .chars()
                .next()
                .map(|c| c.is_ascii_digit())
                .unwrap_or(false);
            let is_id18 = total == 18 && all_id_chars && starts_digit;
            let is_id15 = len == 15 && total == 15 && digits.chars().all(|c| c.is_ascii_digit());
            // 手机号：11 位且 1[3-9] 开头
            let is_phone = len == 11 && digits.starts_with('1')
                && digits.chars().nth(1).map(|c| ('3'..='9').contains(&c)).unwrap_or(false)
                && digits.chars().all(|c| c.is_ascii_digit());
            if is_id18 || is_id15 {
                out.push_str("[已脱敏:证件]");
            } else if is_phone {
                out.push_str("[已脱敏:电话]");
            } else {
                out.push_str(&digits);
            }
            i = j;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// 「标签：值」脱敏（住院号 / 患者姓名等）：值替换为 [已脱敏]。
fn mask_label_value(text: &str, label: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find(label) {
        out.push_str(&rest[..pos]);
        out.push_str(label);
        rest = &rest[pos + label.len()..];
        // 跳过分隔符（：: = 空格）
        let mut sep = 0;
        while sep < rest.len() {
            let Some(c) = rest[sep..].chars().next() else { break };
            if c == '：' || c == ':' || c == '=' || c == ' ' {
                sep += c.len_utf8();
            } else {
                break;
            }
        }
        out.push_str(&rest[..sep]);
        rest = &rest[sep..];
        // 值：到分隔符/空白/标点为止（标识符或 2-4 字姓名）
        let mut end = 0;
        let mut val_chars = 0;
        while end < rest.len() {
            let Some(c) = rest[end..].chars().next() else { break };
            if c.is_whitespace() || c == '，' || c == ',' || c == '。' || c == '；' || c == ';' || c == '\n' {
                break;
            }
            end += c.len_utf8();
            val_chars += 1;
            if val_chars >= 40 {
                break;
            }
        }
        if end > 0 {
            out.push_str("[已脱敏]");
            rest = &rest[end..];
        }
        // end == 0（标签后无值）：rest 已越过标签与分隔符 → 必然推进，无死循环
    }
    out.push_str(rest);
    out
}

// ---------------------------------------------------------------- JSONL 分片轮转

/// 审计日志器（JSONL 分片 + SQLite 审计表）。
pub struct AuditLogger {
    config: AuditConfig,
}

impl AuditLogger {
    pub fn new(config: AuditConfig) -> Self {
        Self { config }
    }

    /// 记录一次调用：脱敏摘录 → JSONL 追加 → SQLite 入表 + 保留窗口修剪。
    ///
    /// 写失败不阻塞主流程（审计是旁路），但返回错误供调用方计数上报。
    pub fn log_call(
        &self,
        metadata: &CallMetadata,
        prompt: &str,
        response: &str,
    ) -> Result<(), String> {
        fs::create_dir_all(&self.config.dir)
            .map_err(|e| format!("创建审计目录失败：{e}"))?;
        // 敏感字段过滤：入日志前脱敏 + 截断
        let prompt_excerpt = clip(&mask_sensitive(prompt), 500);
        let response_excerpt = clip(&mask_sensitive(response), 500);
        let record = AuditRecord {
            recorded_at: chrono::Local::now().to_rfc3339(),
            metadata: metadata.clone(),
            prompt_excerpt,
            response_excerpt,
        };
        self.append_jsonl(&record)?;
        self.insert_sqlite(&record)?;
        Ok(())
    }

    /// JSONL 追加 + 按大小分片 + 超上限回收最旧分片。
    fn append_jsonl(&self, record: &AuditRecord) -> Result<(), String> {
        let line = serde_json::to_string(record).map_err(|e| format!("序列化审计记录失败：{e}"))?;
        // 当前分片（最大序号）；缺失或已满 → 新序号
        let path = match self.highest_shard_seq() {
            None => self.shard_path(1),
            Some(s) => {
                let p = self.shard_path(s);
                let full = fs::metadata(&p)
                    .map(|m| m.len() + line.len() as u64 > self.config.shard_max_bytes)
                    .unwrap_or(false);
                if full {
                    self.shard_path(s + 1)
                } else {
                    p
                }
            }
        };
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| format!("打开审计分片 {} 失败：{e}", path.display()))?;
        writeln!(file, "{line}").map_err(|e| format!("写审计分片失败：{e}"))?;
        // 超过上限 → 回收最旧分片
        self.reclaim_oldest_shards();
        Ok(())
    }

    fn shard_path(&self, seq: usize) -> PathBuf {
        self.config.dir.join(format!("audit-{seq:06}.jsonl"))
    }

    fn highest_shard_seq(&self) -> Option<usize> {
        let entries = fs::read_dir(&self.config.dir).ok()?;
        let mut max: Option<usize> = None;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if let Some(seq) = parse_shard_seq(&name) {
                max = Some(max.map_or(seq, |m: usize| m.max(seq)));
            }
        }
        max
    }

    /// 分片数超过上限 → 回收最旧分片（文件名带序号，删最小序号）。
    fn reclaim_oldest_shards(&self) {
        let Ok(entries) = fs::read_dir(&self.config.dir) else {
            return;
        };
        let mut seqs: Vec<usize> = entries
            .flatten()
            .filter_map(|e| parse_shard_seq(&e.file_name().to_string_lossy()))
            .collect();
        seqs.sort();
        while seqs.len() > self.config.max_shards {
            let oldest = seqs.remove(0);
            let path = self.shard_path(oldest);
            let _ = fs::remove_file(&path);
            tracing::info!(shard = oldest, "审计分片超上限，回收最旧分片");
        }
    }

    /// SQLite 审计表入表 + 保留窗口修剪（轮转不删审计表——表保留最近 N 条）。
    fn insert_sqlite(&self, record: &AuditRecord) -> Result<(), String> {
        if let Some(parent) = self.config.db_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| format!("创建审计库目录失败：{e}"))?;
            }
        }
        let conn = rusqlite::Connection::open(&self.config.db_path)
            .map_err(|e| format!("打开审计库失败：{e}"))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS model_audit (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                recorded_at TEXT NOT NULL,
                record JSON NOT NULL
            );",
        )
        .map_err(|e| format!("建审计表失败：{e}"))?;
        let json = serde_json::to_string(record).map_err(|e| format!("序列化失败：{e}"))?;
        conn.execute(
            "INSERT INTO model_audit (recorded_at, record) VALUES (?1, ?2)",
            rusqlite::params![record.recorded_at, json],
        )
        .map_err(|e| format!("审计入表失败：{e}"))?;
        // 保留窗口：只留最近 N 条
        conn.execute(
            "DELETE FROM model_audit WHERE id NOT IN (
                SELECT id FROM model_audit ORDER BY id DESC LIMIT ?1
            )",
            rusqlite::params![self.config.sqlite_keep as i64],
        )
        .map_err(|e| format!("审计表修剪失败：{e}"))?;
        Ok(())
    }

    /// 审计表最近记录数（测试与 doctor 用）。
    pub fn sqlite_count(&self) -> Result<i64, String> {
        let conn = rusqlite::Connection::open(&self.config.db_path)
            .map_err(|e| format!("打开审计库失败：{e}"))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS model_audit (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                recorded_at TEXT NOT NULL,
                record JSON NOT NULL
            );",
        )
        .map_err(|e| format!("建审计表失败：{e}"))?;
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM model_audit", [], |r| r.get(0))
            .map_err(|e| format!("查询审计表失败：{e}"))?;
        Ok(n)
    }
}

/// 住院号等标签脱敏（组合 pass）。
fn mask_label_pass(text: &str) -> String {
    let mut out = text.to_string();
    for field in ["住院号", "病案号", "门诊号", "病历号", "就诊ID", "患者姓名"] {
        out = mask_label_value(&out, field);
    }
    out
}

fn parse_shard_seq(name: &str) -> Option<usize> {
    // audit-000001.jsonl → 1
    let stem = name.strip_prefix("audit-")?;
    let num = stem.strip_suffix(".jsonl")?;
    num.parse().ok()
}

fn clip(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max_chars).collect();
        format!("{cut}…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_config(tag: &str) -> AuditConfig {
        let base = std::env::temp_dir().join(format!("consult-audit-test-{tag}-{}", std::process::id()));
        AuditConfig {
            dir: base.join("audit"),
            shard_max_bytes: 2048, // 小分片便于轮转测试
            max_shards: 3,
            db_path: base.join("audit.db"),
            sqlite_keep: 5,
        }
    }

    fn meta(request_id: &str) -> CallMetadata {
        CallMetadata {
            request_id: request_id.to_string(),
            model: "test-model".to_string(),
            prompt_hash: "ph".to_string(),
            schema_hash: "sh".to_string(),
            attempts: 1,
            latency_ms: 12,
            token_in: 100,
            token_out: 50,
            validation_issues: 0,
            result: "ok".to_string(),
        }
    }

    // ---- 审计字段十字段齐备 ----

    #[test]
    fn audit_record_has_ten_metadata_fields() {
        let cfg = temp_config("fields");
        let logger = AuditLogger::new(cfg.clone());
        logger
            .log_call(&meta("REQ-A-1"), "提示", "响应")
            .expect("记录应成功");
        // JSONL 行解析 → 十字段齐备
        let shard = cfg.dir.join("audit-000001.jsonl");
        let line = fs::read_to_string(&shard).expect("分片应存在");
        let v: serde_json::Value = serde_json::from_str(line.trim()).expect("JSONL 合法");
        let m = &v["metadata"];
        for field in [
            "request_id",
            "model",
            "prompt_hash",
            "schema_hash",
            "attempts",
            "latency_ms",
            "token_in",
            "token_out",
            "validation_issues",
            "result",
        ] {
            assert!(m.get(field).is_some(), "审计字段缺 {field}");
        }
        assert_eq!(m["request_id"], json!("REQ-A-1"));
        // SQLite 表亦有记录
        assert_eq!(logger.sqlite_count().expect("查询"), 1);
        fs::remove_dir_all(&cfg.dir).ok();
        fs::remove_file(&cfg.db_path).ok();
    }

    // ---- 分片轮转与最旧回收 ----

    #[test]
    fn shards_rotate_and_oldest_reclaimed() {
        let cfg = temp_config("rotate");
        let logger = AuditLogger::new(cfg.clone());
        // 写足够多的记录使分片超过上限（max_shards=3，每片 2048 字节）
        for i in 0..40 {
            logger
                .log_call(&meta(&format!("REQ-R-{i}")), &"x".repeat(300), &"y".repeat(300))
                .expect("记录应成功");
        }
        // 分片数 ≤ 上限（最旧被回收）
        let shards: Vec<usize> = fs::read_dir(&cfg.dir)
            .expect("目录存在")
            .flatten()
            .filter_map(|e| parse_shard_seq(&e.file_name().to_string_lossy()))
            .collect();
        assert!(shards.len() <= cfg.max_shards, "分片数 {} 超上限", shards.len());
        // 当前分片可写（最新序号存在且非最旧被回收）
        let max_seq = *shards.iter().max().unwrap();
        assert!(cfg.dir.join(format!("audit-{max_seq:06}.jsonl")).exists());
        // 再写一条仍成功（当前分片可写）
        logger.log_call(&meta("REQ-R-LAST"), "p", "r").expect("当前分片应可写");
        // SQLite 保留窗口：keep=5 → 表内 ≤5 条（轮转不删审计表，但按窗口修剪）
        let count = logger.sqlite_count().expect("查询");
        assert!(count <= cfg.sqlite_keep as i64, "审计表保留窗口失效：{count}");
        assert!(count > 0);
        fs::remove_dir_all(&cfg.dir).ok();
        fs::remove_file(&cfg.db_path).ok();
    }

    // ---- 敏感字段脱敏 ----

    #[test]
    fn sensitive_fields_are_masked_before_logging() {
        // 身份证样式串 / 手机号 / 住院号 / 患者姓名
        let masked = mask_digits_pass("证件11010119900307123X证");
        assert!(masked.contains("[已脱敏:证件]"), "{masked}");
        assert!(!masked.contains("11010119900307123X"), "证件号不得入日志");

        let masked2 = mask_digits_pass("电话13812345678联系");
        assert!(masked2.contains("[已脱敏:电话]"), "{masked2}");
        assert!(!masked2.contains("13812345678"));

        let masked3 = mask_label_value("住院号：ZY2026001 入院", "住院号");
        assert!(masked3.contains("[已脱敏]"), "{masked3}");
        assert!(!masked3.contains("ZY2026001"));

        let masked4 = mask_label_value("患者姓名：张三，男", "患者姓名");
        assert!(masked4.contains("[已脱敏]"), "{masked4}");
        assert!(!masked4.contains("张三"));

        // 业务字段不误伤：报告号 / 检验值不受影响
        let ok = mask_digits_pass("报告号RPT-0001 肌酐96 umol/L");
        assert!(ok.contains("RPT-0001"), "报告号不应被脱敏：{ok}");
        assert!(ok.contains("96"), "检验值不应被脱敏：{ok}");
    }

    #[test]
    fn log_call_masks_prompt_and_response() {
        let cfg = temp_config("mask");
        let logger = AuditLogger::new(cfg.clone());
        logger
            .log_call(
                &meta("REQ-M-1"),
                "患者姓名：李四，住院号：ZY12345，证件11010119900307123X",
                "响应含手机号13900001111",
            )
            .expect("记录应成功");
        let shard = cfg.dir.join("audit-000001.jsonl");
        let line = fs::read_to_string(&shard).expect("分片存在");
        // 日志中不得出现患者可识别明细
        assert!(!line.contains("李四"), "姓名不得入日志：{line}");
        assert!(!line.contains("ZY12345"), "住院号不得入日志");
        assert!(!line.contains("11010119900307123X"), "证件号不得入日志");
        assert!(!line.contains("13900001111"), "手机号不得入日志");
        // 脱敏占位在
        assert!(line.contains("[已脱敏"));
        fs::remove_dir_all(&cfg.dir).ok();
        fs::remove_file(&cfg.db_path).ok();
    }

    // ---- 配置加载 ----

    #[test]
    fn config_from_env_overrides() {
        std::env::set_var(ENV_AUDIT_MAX_SHARDS, "7");
        std::env::set_var(ENV_AUDIT_SQLITE_KEEP, "42");
        let cfg = AuditConfig::from_env();
        assert_eq!(cfg.max_shards, 7);
        assert_eq!(cfg.sqlite_keep, 42);
        std::env::remove_var(ENV_AUDIT_MAX_SHARDS);
        std::env::remove_var(ENV_AUDIT_SQLITE_KEEP);
        let cfg2 = AuditConfig::from_env();
        assert_eq!(cfg2.max_shards, 90, "默认 90 片");
        assert_eq!(cfg2.sqlite_keep, 1000);
    }
}
