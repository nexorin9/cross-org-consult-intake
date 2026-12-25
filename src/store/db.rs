//! 本地状态库：SQLite 影子状态 + 事件审计链 + 幂等键表 + 调用审计（任务 13）。
//!
//! **平台是状态权威源**：本地只存影子状态，写回成功后才推进（任务 50/52）；
//! 影子与平台不一致时以平台为准并记一条对账事件。
//!
//! 表（附 schema 迁移脚本——版本号 + 顺序执行，旧版本库升级后数据不丢）：
//! - `shadow_state` —— 影子状态（request_id 主键 + 状态 + epoch + 决定 + 回执号 …）；
//! - `events` —— 事件审计链（**只落 id、字段名、结论码，不落患者可识别明细**）；
//! - `idempotency_keys` —— 幂等键 + body hash（任务 51）；
//! - `model_audit` —— 模型调用审计（与任务 45 同构）；
//! - v2 增：`missing_confirmations`（任务 53 确认闸门）+ `pending_queue`（任务 52/54
//!   挂起队列）+ shadow_state 催办字段（任务 54）。
//!
//! 连接串与库路径从环境变量读（`CONSULT_STATE_DB`，缺省 `data/consult.db`）；
//! 本地库文件在 .gitignore 内（data/ 与 *.db）。

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};

use crate::core::state::{decide_transition, RequestState, TransitionDecision, TransitionTrigger};

/// 库路径环境变量位。
pub const ENV_STATE_DB: &str = "CONSULT_STATE_DB";

/// 一条 schema 迁移。
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    /// 版本号（顺序执行）
    pub version: i64,
    /// 说明
    pub desc: &'static str,
    /// DDL（幂等迁移函数按版本号跳过已执行）
    pub sql: &'static str,
}

/// 迁移脚本（v1 核心四表 → v2 确认闸门 + 挂起队列 + 催办字段）。
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        desc: "核心四表：影子状态 / 事件审计链 / 幂等键 / 模型调用审计",
        sql: "
            CREATE TABLE IF NOT EXISTS shadow_state (
                request_id TEXT PRIMARY KEY,
                state TEXT NOT NULL,
                epoch INTEGER NOT NULL DEFAULT 1,
                decision TEXT,
                return_reason TEXT,
                writeback_receipt TEXT,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS events (
                event_id INTEGER PRIMARY KEY AUTOINCREMENT,
                request_id TEXT NOT NULL,
                epoch INTEGER NOT NULL,
                actor TEXT NOT NULL,
                action TEXT NOT NULL,
                from_state TEXT,
                to_state TEXT,
                basis_ref TEXT,
                result_code TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_events_request ON events(request_id);
            CREATE TABLE IF NOT EXISTS idempotency_keys (
                key TEXT PRIMARY KEY,
                body_hash TEXT NOT NULL,
                receipt JSON,
                created_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS model_audit (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                recorded_at TEXT NOT NULL,
                record JSON NOT NULL
            );
        ",
    },
    Migration {
        version: 2,
        desc: "确认闸门（missing_confirmations）+ 挂起队列（pending_queue）+ 催办字段",
        sql: "
            CREATE TABLE IF NOT EXISTS missing_confirmations (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                request_id TEXT NOT NULL,
                rule_id TEXT NOT NULL,
                field_path TEXT NOT NULL,
                status TEXT NOT NULL,
                reason TEXT,
                confirmed_by TEXT,
                confirmed_at TEXT,
                UNIQUE(request_id, rule_id, field_path)
            );
            CREATE TABLE IF NOT EXISTS pending_queue (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                idempotency_key TEXT NOT NULL UNIQUE,
                request_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                payload JSON NOT NULL,
                status TEXT NOT NULL,
                attempts INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            ALTER TABLE shadow_state ADD COLUMN reminder_count INTEGER NOT NULL DEFAULT 0;
            ALTER TABLE shadow_state ADD COLUMN last_reminder_at TEXT;
        ",
    },
];

/// 影子状态行。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShadowState {
    /// 请求编号（区域平台主键）
    pub request_id: String,
    /// 影子状态（本地；平台是权威源）
    pub state: RequestState,
    /// epoch（任务 51：每次新一次受理请求自增；旧一次迟到结果因 epoch 不匹配被丢弃）
    pub epoch: i64,
    /// 受理决定（accept / return_for_completion；未决定为 None）
    pub decision: Option<String>,
    /// 退回理由
    pub return_reason: Option<String>,
    /// 写回成功回执号（只在回执成功后回填——任务 52）
    pub writeback_receipt: Option<String>,
    /// 催办次数（任务 54）
    pub reminder_count: i64,
    /// 最后催办时间（任务 54）
    pub last_reminder_at: Option<String>,
    /// 更新时间
    pub updated_at: String,
}

/// 事件审计链条目（只落 id、字段名、结论码——不落患者可识别明细）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Event {
    /// 事件 id
    pub event_id: i64,
    /// 请求编号
    pub request_id: String,
    /// epoch
    pub epoch: i64,
    /// 触发者（actor：协调员 / 系统 / 平台回执）
    pub actor: String,
    /// 动作（action：代码化结论，如 state_transition / writeback_ok / reconciliation）
    pub action: String,
    /// 原状态
    pub from_state: Option<String>,
    /// 目标状态
    pub to_state: Option<String>,
    /// 依据引用（basis_ref：规则 id / 条款 / 回执号——代码化引用，不落明细）
    pub basis_ref: Option<String>,
    /// 结果码（result_code：ok / rejected / conflict / discarded_stale_result …）
    pub result_code: String,
    /// 创建时间
    pub created_at: String,
}

/// 幂等键记录。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IdempotencyRecord {
    /// 幂等键（{request_id}:{seq}）
    pub key: String,
    /// body hash（同 key 同 body → 返原回执；不同 body → 显式 409 冲突）
    pub body_hash: String,
    /// 原回执（JSON；同 key 同 body 时返回）
    pub receipt: Option<String>,
    /// 创建时间
    pub created_at: String,
}

/// 本地状态库。
pub struct Store {
    conn: Connection,
    path: PathBuf,
}

impl Store {
    /// 打开（或创建）状态库并执行幂等迁移。
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("创建库目录 {} 失败：{e}", parent.display()))?;
            }
        }
        let conn = Connection::open(path)
            .map_err(|e| format!("打开状态库 {} 失败：{e}", path.display()))?;
        let store = Self {
            conn,
            path: path.to_path_buf(),
        };
        store.migrate()?;
        Ok(store)
    }

    /// 从环境变量打开（CONSULT_STATE_DB；缺省 data/consult.db）。
    pub fn from_env() -> Result<Self, String> {
        let path = std::env::var(ENV_STATE_DB)
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("data/consult.db"));
        Self::open(&path)
    }

    /// 库路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 当前 schema 版本。
    pub fn schema_version(&self) -> Result<i64, String> {
        let v: i64 = self
            .conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |r| {
                r.get::<_, Option<i64>>(0).map(|o| o.unwrap_or(0))
            })
            .map_err(|e| format!("查询 schema 版本失败：{e}"))?;
        Ok(v)
    }

    /// 幂等迁移：按版本号顺序执行未应用的迁移（旧版本库升级后数据不丢）。
    pub fn migrate(&self) -> Result<(), String> {
        self.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS schema_version (
                    version INTEGER PRIMARY KEY,
                    descr TEXT NOT NULL,
                    applied_at TEXT NOT NULL
                );",
            )
            .map_err(|e| format!("建 schema_version 表失败：{e}"))?;
        let current = self.schema_version()?;
        for m in MIGRATIONS.iter().filter(|m| m.version > current) {
            self.conn
                .execute_batch(m.sql)
                .map_err(|e| format!("迁移 v{} 失败：{e}", m.version))?;
            self.conn
                .execute(
                    "INSERT INTO schema_version (version, descr, applied_at) VALUES (?1, ?2, ?3)",
                    params![
                        m.version,
                        m.desc,
                        chrono::Local::now().to_rfc3339()
                    ],
                )
                .map_err(|e| format!("记录迁移 v{} 失败：{e}", m.version))?;
            tracing::info!(version = m.version, desc = m.desc, "schema 迁移已执行");
        }
        Ok(())
    }

    // ---------------------------------------------------------------- shadow_state

    /// 读影子状态。
    pub fn get_state(&self, request_id: &str) -> Result<Option<ShadowState>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT request_id, state, epoch, decision, return_reason, writeback_receipt,
                        COALESCE(reminder_count, 0), last_reminder_at, updated_at
                 FROM shadow_state WHERE request_id = ?1",
            )
            .map_err(|e| format!("查询影子状态失败：{e}"))?;
        let rows = stmt
            .query_map(params![request_id], |r| {
                Ok(ShadowState {
                    request_id: r.get(0)?,
                    state: RequestState::from_db(&r.get::<_, String>(1)?),
                    epoch: r.get(2)?,
                    decision: r.get(3)?,
                    return_reason: r.get(4)?,
                    writeback_receipt: r.get(5)?,
                    reminder_count: r.get(6)?,
                    last_reminder_at: r.get(7)?,
                    updated_at: r.get(8)?,
                })
            })
            .map_err(|e| format!("遍历影子状态失败：{e}"))?;
        for row in rows {
            return Ok(Some(row.map_err(|e| format!("解析影子状态失败：{e}"))?));
        }
        Ok(None)
    }

    /// 写影子状态（upsert；催办字段保留既有值——v1 库无该列时由迁移补齐）。
    pub fn upsert_state(&self, s: &ShadowState) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO shadow_state
                    (request_id, state, epoch, decision, return_reason, writeback_receipt, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(request_id) DO UPDATE SET
                    state = excluded.state,
                    epoch = excluded.epoch,
                    decision = excluded.decision,
                    return_reason = excluded.return_reason,
                    writeback_receipt = excluded.writeback_receipt,
                    updated_at = excluded.updated_at",
                params![
                    s.request_id,
                    s.state.as_db(),
                    s.epoch,
                    s.decision,
                    s.return_reason,
                    s.writeback_receipt,
                    s.updated_at
                ],
            )
            .map_err(|e| format!("写影子状态失败：{e}"))?;
        Ok(())
    }

    /// epoch 自增（任务 51：每次新一次受理请求自增；返回新 epoch）。
    pub fn bump_epoch(&self, request_id: &str) -> Result<i64, String> {
        // 无行则建（epoch=1 后自增到 2 语义：首次受理 epoch=1，重投自增）
        let now = chrono::Local::now().to_rfc3339();
        self.conn
            .execute(
                "INSERT INTO shadow_state (request_id, state, epoch, updated_at)
                 VALUES (?1, ?2, 1, ?3)
                 ON CONFLICT(request_id) DO UPDATE SET epoch = epoch + 1, updated_at = excluded.updated_at",
                params![request_id, RequestState::Pending.as_db(), now],
            )
            .map_err(|e| format!("epoch 自增失败：{e}"))?;
        let epoch: i64 = self
            .conn
            .query_row(
                "SELECT epoch FROM shadow_state WHERE request_id = ?1",
                params![request_id],
                |r| r.get(0),
            )
            .map_err(|e| format!("查询 epoch 失败：{e}"))?;
        Ok(epoch)
    }

    /// 催办计数与最后催办时间（任务 54）。
    pub fn record_reminder(&self, request_id: &str) -> Result<(), String> {
        let now = chrono::Local::now().to_rfc3339();
        self.conn
            .execute(
                "UPDATE shadow_state SET reminder_count = reminder_count + 1,
                    last_reminder_at = ?2, updated_at = ?2 WHERE request_id = ?1",
                params![request_id, now],
            )
            .map_err(|e| format!("记催办失败：{e}"))?;
        Ok(())
    }

    /// 按状态计数影子状态单据（托盘气泡待受理数用；命令层只读取不含判定）。
    pub fn count_state(&self, state: RequestState) -> Result<i64, String> {
        let n: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM shadow_state WHERE state = ?1",
                params![state.as_db()],
                |r| r.get(0),
            )
            .map_err(|e| format!("计数影子状态失败：{e}"))?;
        Ok(n)
    }

    /// 列出影子状态单据（任务 59 export 用；支持按状态与日期区间筛选）。
    ///
    /// `state_filter`：Some(状态) → 只列该状态；None → 全部。
    /// `from` / `to`：updated_at 的日期区间（含端点，`YYYY-MM-DD`）；None → 不限。
    pub fn list_states(
        &self,
        state_filter: Option<RequestState>,
        from: Option<&str>,
        to: Option<&str>,
    ) -> Result<Vec<ShadowState>, String> {
        let mut sql = String::from(
            "SELECT request_id, state, epoch, decision, return_reason, writeback_receipt,
                    COALESCE(reminder_count, 0), last_reminder_at, updated_at
             FROM shadow_state WHERE 1=1",
        );
        let mut args: Vec<String> = Vec::new();
        if let Some(s) = state_filter {
            sql.push_str(" AND state = ?");
            args.push(s.as_db().to_string());
        }
        if let Some(f) = from {
            // 日期前缀字符串比较（YYYY-MM-DD 字典序 = 时间序；稳健于任意时间戳格式）
            sql.push_str(" AND substr(updated_at, 1, 10) >= ?");
            args.push(f.to_string());
        }
        if let Some(t) = to {
            sql.push_str(" AND substr(updated_at, 1, 10) <= ?");
            args.push(t.to_string());
        }
        sql.push_str(" ORDER BY updated_at DESC");

        let mut stmt = self
            .conn
            .prepare(&sql)
            .map_err(|e| format!("准备查询失败：{e}"))?;
        let param_refs: Vec<&dyn rusqlite::types::ToSql> =
            args.iter().map(|a| a as &dyn rusqlite::types::ToSql).collect();
        let rows = stmt
            .query_map(param_refs.as_slice(), |r| {
                Ok(ShadowState {
                    request_id: r.get(0)?,
                    state: RequestState::from_db(&r.get::<_, String>(1)?),
                    epoch: r.get(2)?,
                    decision: r.get(3)?,
                    return_reason: r.get(4)?,
                    writeback_receipt: r.get(5)?,
                    reminder_count: r.get(6)?,
                    last_reminder_at: r.get(7)?,
                    updated_at: r.get(8)?,
                })
            })
            .map_err(|e| format!("查询影子状态失败：{e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("解析影子状态失败：{e}"))?);
        }
        Ok(out)
    }

    /// 写回成功回执号回填影子状态（只在回执成功后——任务 52）。
    pub fn set_writeback_receipt(&self, request_id: &str, receipt: &str) -> Result<(), String> {
        let now = chrono::Local::now().to_rfc3339();
        self.conn
            .execute(
                "INSERT INTO shadow_state (request_id, state, epoch, writeback_receipt, updated_at)
                 VALUES (?1, 'pending', 1, ?2, ?3)
                 ON CONFLICT(request_id) DO UPDATE SET writeback_receipt = excluded.writeback_receipt, updated_at = excluded.updated_at",
                params![request_id, receipt, now],
            )
            .map_err(|e| format!("回填回执失败：{e}"))?;
        Ok(())
    }

    // ---------------------------------------------------------------- 缺项确认（任务 53 闸门底座）

    /// 查某缺项的确认状态（`pending` / `confirmed` / `ignored`；无记录 → None）。
    pub fn confirmation_status(
        &self,
        request_id: &str,
        rule_id: &str,
        field_path: &str,
    ) -> Result<Option<String>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT status FROM missing_confirmations
                 WHERE request_id = ?1 AND rule_id = ?2 AND field_path = ?3",
            )
            .map_err(|e| format!("查询确认状态失败：{e}"))?;
        let mut rows = stmt
            .query_map(params![request_id, rule_id, field_path], |r| r.get::<_, String>(0))
            .map_err(|e| format!("遍历确认状态失败：{e}"))?;
        if let Some(row) = rows.next() {
            return Ok(Some(row.map_err(|e| format!("解析确认状态失败：{e}"))?));
        }
        Ok(None)
    }

    /// 查某缺项的确认详情（状态 + 理由；无记录 → None）。
    ///
    /// 忽略理由进写回 payload 与审计链（任务 53）——payload 构建时经本方法回填。
    pub fn confirmation_detail(
        &self,
        request_id: &str,
        rule_id: &str,
        field_path: &str,
    ) -> Result<Option<(String, Option<String>)>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT status, reason FROM missing_confirmations
                 WHERE request_id = ?1 AND rule_id = ?2 AND field_path = ?3",
            )
            .map_err(|e| format!("查询确认详情失败：{e}"))?;
        let mut rows = stmt
            .query_map(params![request_id, rule_id, field_path], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
            })
            .map_err(|e| format!("遍历确认详情失败：{e}"))?;
        if let Some(row) = rows.next() {
            return Ok(Some(row.map_err(|e| format!("解析确认详情失败：{e}"))?));
        }
        Ok(None)
    }

    /// 落确认状态（status + 可选理由 + 确认人 + 时间；UNIQUE 冲突则更新）。
    pub fn set_confirmation(
        &self,
        request_id: &str,
        rule_id: &str,
        field_path: &str,
        status: &str,
        reason: Option<&str>,
        confirmed_by: Option<&str>,
    ) -> Result<(), String> {
        let now = chrono::Local::now().to_rfc3339();
        self.conn
            .execute(
                "INSERT INTO missing_confirmations
                    (request_id, rule_id, field_path, status, reason, confirmed_by, confirmed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(request_id, rule_id, field_path) DO UPDATE SET
                    status = excluded.status,
                    reason = excluded.reason,
                    confirmed_by = excluded.confirmed_by,
                    confirmed_at = excluded.confirmed_at",
                params![request_id, rule_id, field_path, status, reason, confirmed_by, now],
            )
            .map_err(|e| format!("写确认状态失败：{e}"))?;
        Ok(())
    }

    // ---------------------------------------------------------------- events

    /// 追加事件（审计链；只落 id、字段名、结论码）。
    pub fn append_event(&self, e: &Event) -> Result<i64, String> {
        self.conn
            .execute(
                "INSERT INTO events
                    (request_id, epoch, actor, action, from_state, to_state, basis_ref, result_code, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    e.request_id,
                    e.epoch,
                    e.actor,
                    e.action,
                    e.from_state,
                    e.to_state,
                    e.basis_ref,
                    e.result_code,
                    e.created_at
                ],
            )
            .map_err(|s| format!("写事件失败：{s}"))?;
        Ok(self.conn.last_insert_rowid())
    }

    /// 按 request_id 回放全链：还原「谁在何时基于哪条依据做了什么、结果如何」。
    pub fn events_for(&self, request_id: &str) -> Result<Vec<Event>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT event_id, request_id, epoch, actor, action, from_state, to_state,
                        basis_ref, result_code, created_at
                 FROM events WHERE request_id = ?1 ORDER BY event_id",
            )
            .map_err(|e| format!("查询事件失败：{e}"))?;
        let rows = stmt
            .query_map(params![request_id], |r| {
                Ok(Event {
                    event_id: r.get(0)?,
                    request_id: r.get(1)?,
                    epoch: r.get(2)?,
                    actor: r.get(3)?,
                    action: r.get(4)?,
                    from_state: r.get(5)?,
                    to_state: r.get(6)?,
                    basis_ref: r.get(7)?,
                    result_code: r.get(8)?,
                    created_at: r.get(9)?,
                })
            })
            .map_err(|e| format!("遍历事件失败：{e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("解析事件失败：{e}"))?);
        }
        Ok(out)
    }

    // ---------------------------------------------------------------- idempotency_keys

    /// 查幂等键记录。
    pub fn get_idempotency(&self, key: &str) -> Result<Option<IdempotencyRecord>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT key, body_hash, receipt, created_at FROM idempotency_keys WHERE key = ?1",
            )
            .map_err(|e| format!("查询幂等键失败：{e}"))?;
        let mut rows = stmt
            .query_map(params![key], |r| {
                Ok(IdempotencyRecord {
                    key: r.get(0)?,
                    body_hash: r.get(1)?,
                    receipt: r.get(2)?,
                    created_at: r.get(3)?,
                })
            })
            .map_err(|e| format!("遍历幂等键失败：{e}"))?;
        if let Some(row) = rows.next() {
            return Ok(Some(row.map_err(|e| format!("解析幂等键失败：{e}"))?));
        }
        Ok(None)
    }

    /// 落幂等键 + body hash + 回执。
    pub fn put_idempotency(
        &self,
        key: &str,
        body_hash: &str,
        receipt: Option<&str>,
    ) -> Result<(), String> {
        let now = chrono::Local::now().to_rfc3339();
        self.conn
            .execute(
                "INSERT INTO idempotency_keys (key, body_hash, receipt, created_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(key) DO UPDATE SET receipt = excluded.receipt",
                params![key, body_hash, receipt, now],
            )
            .map_err(|e| format!("写幂等键失败：{e}"))?;
        Ok(())
    }

    // ---------------------------------------------------------------- model_audit

    /// 模型调用审计入表（与任务 45 JSONL 同构；SQLite 保留窗口由调用方修剪）。
    pub fn log_model_audit(&self, record_json: &str) -> Result<(), String> {
        let now = chrono::Local::now().to_rfc3339();
        self.conn
            .execute(
                "INSERT INTO model_audit (recorded_at, record) VALUES (?1, ?2)",
                params![now, record_json],
            )
            .map_err(|e| format!("写模型审计失败：{e}"))?;
        Ok(())
    }

    /// 模型审计表条数。
    pub fn model_audit_count(&self) -> Result<i64, String> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM model_audit", [], |r| r.get(0))
            .map_err(|e| format!("查询模型审计失败：{e}"))?;
        Ok(n)
    }

    // ---------------------------------------------------------------- 状态机（任务 50）

    /// 仅推进影子状态（保留 epoch / decision / 回执 / 催办字段）。
    fn set_state(&self, request_id: &str, state: RequestState) -> Result<(), String> {
        let now = chrono::Local::now().to_rfc3339();
        self.conn
            .execute(
                "INSERT INTO shadow_state (request_id, state, epoch, updated_at)
                 VALUES (?1, ?2, 1, ?3)
                 ON CONFLICT(request_id) DO UPDATE SET state = excluded.state, updated_at = excluded.updated_at",
                params![request_id, state.as_db(), now],
            )
            .map_err(|e| format!("推进影子状态失败：{e}"))?;
        Ok(())
    }

    /// 构造事件（代码化字段；不落患者可识别明细）。
    fn event(
        &self,
        request_id: &str,
        epoch: u64,
        actor: &str,
        action: &str,
        from: Option<RequestState>,
        to: Option<RequestState>,
        basis_ref: &str,
        result_code: &str,
    ) -> Event {
        Event {
            event_id: 0,
            request_id: request_id.to_string(),
            epoch: epoch as i64,
            actor: actor.to_string(),
            action: action.to_string(),
            from_state: from.map(|s| s.as_db().to_string()),
            to_state: to.map(|s| s.as_db().to_string()),
            basis_ref: Some(basis_ref.to_string()),
            result_code: result_code.to_string(),
            created_at: chrono::Local::now().to_rfc3339(),
        }
    }

    /// 应用状态迁移（任务 50）：
    /// - 合法 → 推进影子状态 + 写事件（result_code=allowed，带触发者与依据）；
    /// - 非法 → **拒绝（不推进）+ 写事件**（result_code=rejected_illegal_transition，
    ///   basis_ref=可读拒绝原因——谁/何时/哪单/原状态→目标状态/拒绝原因 可回放）；
    /// - 影子与期望不符 → 拒绝 + 写事件（rejected_state_mismatch；平台是权威源，见对账）。
    ///
    /// 「写回成功后才推进」由调用方保证（任务 52 回执成功后才调本函数）；
    /// 本函数只执行迁移并留审计。
    pub fn apply_transition(
        &self,
        request_id: &str,
        epoch: u64,
        actor: &str,
        expected_from: RequestState,
        to: RequestState,
        trigger: TransitionTrigger,
        basis_ref: &str,
    ) -> Result<TransitionOutcome, String> {
        let current = self
            .get_state(request_id)?
            .map(|s| s.state)
            .unwrap_or(RequestState::Pending);
        // 影子与期望不符 → 陈旧/冲突：不推进，记事件
        if current != expected_from {
            self.append_event(&self.event(
                request_id,
                epoch,
                actor,
                "state_transition",
                Some(current),
                Some(to),
                &format!("影子状态不符：期望 {}，实际 {}", expected_from.as_zh(), current.as_zh()),
                "rejected_state_mismatch",
            ))?;
            return Ok(TransitionOutcome::Rejected {
                reason: format!(
                    "影子状态（{}）与期望（{}）不符：迁移未应用（平台是权威源，见对账）",
                    current.as_zh(),
                    expected_from.as_zh()
                ),
            });
        }
        match decide_transition(current, to, trigger) {
            TransitionDecision::Allowed { .. } => {
                self.set_state(request_id, to)?;
                self.append_event(&self.event(
                    request_id,
                    epoch,
                    actor,
                    &format!("state_transition:{}", trigger.as_zh()),
                    Some(current),
                    Some(to),
                    basis_ref,
                    "allowed",
                ))?;
                Ok(TransitionOutcome::Advanced { from: current, to })
            }
            TransitionDecision::Rejected { reason } => {
                // 非法迁移：不推进 + 写事件（可读原因入 basis_ref）
                self.append_event(&self.event(
                    request_id,
                    epoch,
                    actor,
                    "state_transition",
                    Some(current),
                    Some(to),
                    &reason,
                    "rejected_illegal_transition",
                ))?;
                Ok(TransitionOutcome::Rejected { reason })
            }
        }
    }

    /// 与平台对账（任务 50）：影子与平台不一致时**以平台为准**并记一条对账事件。
    pub fn reconcile_with_platform(
        &self,
        request_id: &str,
        epoch: u64,
        platform_state: RequestState,
        actor: &str,
    ) -> Result<ReconcileOutcome, String> {
        let current = self.get_state(request_id)?;
        match current {
            Some(s) if s.state == platform_state => Ok(ReconcileOutcome::AlreadyConsistent),
            _ => {
                self.set_state(request_id, platform_state)?;
                self.append_event(&self.event(
                    request_id,
                    epoch,
                    actor,
                    "reconciliation",
                    current.map(|s| s.state),
                    Some(platform_state),
                    "平台是状态权威源：影子与平台不一致时以平台为准",
                    "reconciled_to_platform",
                ))?;
                Ok(ReconcileOutcome::Reconciled {
                    platform_state,
                })
            }
        }
    }
}

/// 迁移应用结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransitionOutcome {
    /// 合法迁移已推进（影子状态 from → to）
    Advanced {
        /// 原状态
        from: RequestState,
        /// 目标状态
        to: RequestState,
    },
    /// 迁移被拒绝（影子状态未推进；原因可读 + 事件已记）
    Rejected {
        /// 拒绝原因
        reason: String,
    },
}

/// 平台对账结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconcileOutcome {
    /// 影子与平台一致（无需纠偏）
    AlreadyConsistent,
    /// 已按平台纠偏（影子状态更新为平台状态 + 对账事件已记）
    Reconciled {
        /// 平台状态（权威源）
        platform_state: RequestState,
    },
}

impl RequestState {
    /// 数据库串（代码化状态名）。
    pub fn as_db(&self) -> &'static str {
        match self {
            RequestState::Pending => "pending",
            RequestState::Accepted => "accepted",
            RequestState::ReturnedForCompletion => "returned_for_completion",
            RequestState::AwaitingResubmission => "awaiting_resubmission",
            RequestState::Responded => "responded",
            RequestState::Archived => "archived",
        }
    }

    /// 从数据库串还原（未知串 → Pending 兜底并告警——不静默）。
    pub fn from_db(s: &str) -> Self {
        match s {
            "pending" => RequestState::Pending,
            "accepted" => RequestState::Accepted,
            "returned_for_completion" => RequestState::ReturnedForCompletion,
            "awaiting_resubmission" => RequestState::AwaitingResubmission,
            "responded" => RequestState::Responded,
            "archived" => RequestState::Archived,
            other => {
                tracing::warn!(state = other, "未知状态串，兜底 Pending（不静默）");
                RequestState::Pending
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(tag: &str) -> Store {
        let path = std::env::temp_dir().join(format!(
            "consult-store-test-{tag}-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        Store::open(&path).expect("库应能打开")
    }

    #[test]
    fn fresh_db_migrates_to_latest() {
        let store = temp_store("fresh");
        assert_eq!(store.schema_version().unwrap(), MIGRATIONS.last().unwrap().version);
        // v2 表齐备
        for table in [
            "shadow_state",
            "events",
            "idempotency_keys",
            "model_audit",
            "missing_confirmations",
            "pending_queue",
        ] {
            let n: i64 = store
                .conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='{table}'"),
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1, "表 {table} 应存在");
        }
        // 催办字段（v2）
        let mut stmt = store.conn.prepare("PRAGMA table_info(shadow_state)").unwrap();
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();
        assert!(cols.contains(&"reminder_count".to_string()));
        assert!(cols.contains(&"last_reminder_at".to_string()));
        std::fs::remove_file(store.path()).ok();
    }

    #[test]
    fn migration_is_idempotent() {
        // 幂等迁移：重复执行不报错、版本不变、数据不丢
        let store = temp_store("idem");
        store
            .upsert_state(&ShadowState {
                request_id: "REQ-IDEM".to_string(),
                state: RequestState::Pending,
                epoch: 1,
                decision: None,
                return_reason: None,
                writeback_receipt: None,
                reminder_count: 0,
                last_reminder_at: None,
                updated_at: chrono::Local::now().to_rfc3339(),
            })
            .unwrap();
        let v1 = store.schema_version().unwrap();
        store.migrate().unwrap(); // 再跑一次
        store.migrate().unwrap(); // 再跑两次
        assert_eq!(store.schema_version().unwrap(), v1);
        assert!(store.get_state("REQ-IDEM").unwrap().is_some());
        std::fs::remove_file(store.path()).ok();
    }

    #[test]
    fn v1_to_v2_migration_preserves_data() {
        // 任务 13：从 v1 升 v2 的迁移用例——旧版本库升级后数据不丢
        let path = std::env::temp_dir().join(format!(
            "consult-store-v1v2-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        // 1) 手工建 v1 库（只执行 v1 迁移 + schema_version=1）
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS schema_version (
                    version INTEGER PRIMARY KEY, descr TEXT NOT NULL, applied_at TEXT NOT NULL
                );",
            )
            .unwrap();
            conn.execute_batch(MIGRATIONS[0].sql).unwrap();
            conn.execute(
                "INSERT INTO schema_version (version, descr, applied_at) VALUES (1, 'v1', ?1)",
                params![chrono::Local::now().to_rfc3339()],
            )
            .unwrap();
            // v1 数据
            conn.execute(
                "INSERT INTO shadow_state (request_id, state, epoch, updated_at)
                 VALUES ('REQ-V1', 'pending', 1, ?1)",
                params![chrono::Local::now().to_rfc3339()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO events (request_id, epoch, actor, action, result_code, created_at)
                 VALUES ('REQ-V1', 1, 'sys', 'ingest', 'ok', ?1)",
                params![chrono::Local::now().to_rfc3339()],
            )
            .unwrap();
        }
        // 2) 升级到 v2
        let store = Store::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), 2);
        // 3) 旧数据不丢
        let s = store.get_state("REQ-V1").unwrap().expect("v1 行应保留");
        assert_eq!(s.request_id, "REQ-V1");
        assert_eq!(s.state, RequestState::Pending);
        assert_eq!(s.reminder_count, 0, "v2 新列默认值");
        let events = store.events_for("REQ-V1").unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].action, "ingest");
        // 4) v2 新表可用
        store
            .append_event(&Event {
                event_id: 0,
                request_id: "REQ-V1".to_string(),
                epoch: 1,
                actor: "coord".to_string(),
                action: "state_transition".to_string(),
                from_state: Some("pending".into()),
                to_state: Some("accepted".into()),
                basis_ref: Some("R1".into()),
                result_code: "ok".to_string(),
                created_at: chrono::Local::now().to_rfc3339(),
            })
            .unwrap();
        assert_eq!(store.events_for("REQ-V1").unwrap().len(), 2);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn event_replay_reconstructs_chain() {
        // 按 request_id 回放全链：谁在何时基于哪条依据做了什么、结果如何
        let store = temp_store("replay");
        let now = chrono::Local::now().to_rfc3339();
        for (actor, action, from, to, basis, code) in [
            ("sys", "ingest", None, Some("pending"), None, "ok"),
            ("coord-甲", "state_transition", Some("pending"), Some("accepted"), Some("R1..R7"), "ok"),
            ("platform", "writeback_receipt", Some("accepted"), Some("responded"), Some("RCPT-1"), "ok"),
            ("coord-乙", "illegal_transition", Some("archived"), Some("accepted"), None, "rejected"),
        ] {
            store
                .append_event(&Event {
                    event_id: 0,
                    request_id: "REQ-REPLAY".to_string(),
                    epoch: 1,
                    actor: actor.to_string(),
                    action: action.to_string(),
                    from_state: from.map(|s| s.to_string()),
                    to_state: to.map(|s| s.to_string()),
                    basis_ref: basis.map(|s| s.to_string()),
                    result_code: code.to_string(),
                    created_at: now.clone(),
                })
                .unwrap();
        }
        let events = store.events_for("REQ-REPLAY").unwrap();
        assert_eq!(events.len(), 4);
        // 顺序按 event_id（写入序）
        assert_eq!(events[0].action, "ingest");
        assert_eq!(events[3].result_code, "rejected");
        // 事件不落患者可识别明细（只有代码化字段）
        let json = serde_json::to_string(&events).unwrap();
        assert!(!json.contains("患者"), "事件表不落患者明细");
        std::fs::remove_file(store.path()).ok();
    }

    #[test]
    fn epoch_bump_and_idempotency() {
        let store = temp_store("epoch");
        // epoch 自增
        let e1 = store.bump_epoch("REQ-E").unwrap();
        let e2 = store.bump_epoch("REQ-E").unwrap();
        assert!(e2 > e1, "每次新一次受理请求 epoch 自增");
        // 幂等键
        store
            .put_idempotency("REQ-E:1", "hash-a", Some("{\"receipt\":\"R1\"}"))
            .unwrap();
        let rec = store.get_idempotency("REQ-E:1").unwrap().expect("应存在");
        assert_eq!(rec.body_hash, "hash-a");
        assert!(rec.receipt.is_some());
        // 不同 key 独立
        assert!(store.get_idempotency("REQ-E:2").unwrap().is_none());
        std::fs::remove_file(store.path()).ok();
    }

    #[test]
    fn model_audit_table() {
        let store = temp_store("audit");
        store.log_model_audit(r#"{"request_id":"REQ-A","result":"ok"}"#).unwrap();
        assert_eq!(store.model_audit_count().unwrap(), 1);
        std::fs::remove_file(store.path()).ok();
    }

    #[test]
    fn state_roundtrip_all_six() {
        // 六状态往返（as_db / from_db 对称）
        for s in [
            RequestState::Pending,
            RequestState::Accepted,
            RequestState::ReturnedForCompletion,
            RequestState::AwaitingResubmission,
            RequestState::Responded,
            RequestState::Archived,
        ] {
            assert_eq!(RequestState::from_db(s.as_db()), s);
        }
        // 未知串兜底 Pending（不静默）
        assert_eq!(RequestState::from_db("bogus"), RequestState::Pending);
    }

    #[test]
    fn list_states_filters_by_state_and_date() {
        // 任务 59 export：按状态与日期区间筛选
        let store = temp_store("list");
        let now = chrono::Local::now();
        let today = now.format("%Y-%m-%d").to_string();
        for (rid, state) in [
            ("REQ-L-1", RequestState::Pending),
            ("REQ-L-2", RequestState::Accepted),
            ("REQ-L-3", RequestState::Accepted),
        ] {
            store.bump_epoch(rid).unwrap();
            if state != RequestState::Pending {
                store
                    .apply_transition(
                        rid,
                        1,
                        "sys",
                        RequestState::Pending,
                        state,
                        TransitionTrigger::ConfirmAccept,
                        "R1",
                    )
                    .unwrap();
            }
        }
        // 全部
        assert_eq!(store.list_states(None, None, None).unwrap().len(), 3);
        // 按状态
        assert_eq!(
            store
                .list_states(Some(RequestState::Accepted), None, None)
                .unwrap()
                .len(),
            2
        );
        // 按日期区间（今天 → 全含）
        assert_eq!(
            store.list_states(None, Some(&today), Some(&today)).unwrap().len(),
            3
        );
        // 未来区间 → 空
        let future = (now + chrono::Duration::days(1)).format("%Y-%m-%d").to_string();
        assert_eq!(store.list_states(None, Some(&future), None).unwrap().len(), 0);
        std::fs::remove_file(store.path()).ok();
    }

    // ---- 任务 50：状态机迁移 + 非法拒绝 + 平台对账 ----

    use crate::core::state::TRANSITION_TABLE;

    fn seed_state(store: &Store, rid: &str, state: RequestState) {
        store
            .upsert_state(&ShadowState {
                request_id: rid.to_string(),
                state,
                epoch: 1,
                decision: None,
                return_reason: None,
                writeback_receipt: None,
                reminder_count: 0,
                last_reminder_at: None,
                updated_at: chrono::Local::now().to_rfc3339(),
            })
            .unwrap();
    }

    #[test]
    fn full_transition_matrix_legal_and_illegal() {
        // 全迁移矩阵：每个状态对（6×6）的合法 / 非法组合各一断言
        let all = [
            RequestState::Pending,
            RequestState::Accepted,
            RequestState::ReturnedForCompletion,
            RequestState::AwaitingResubmission,
            RequestState::Responded,
            RequestState::Archived,
        ];
        let store = temp_store("matrix");
        for (fi, &from) in all.iter().enumerate() {
            for (ti, &to) in all.iter().enumerate() {
                let rid = format!("REQ-M-{fi}-{ti}");
                seed_state(&store, &rid, from);
                // 表内合法迁移（取该状态对的触发者）
                let legal = TRANSITION_TABLE
                    .iter()
                    .find(|t| t.from == from && t.to == to)
                    .map(|t| t.trigger);
                match legal {
                    Some(trigger) => {
                        // 合法 → 推进 + 事件 allowed
                        let outcome = store
                            .apply_transition(&rid, 1, "coord", from, to, trigger, "R1-依据")
                            .unwrap();
                        assert_eq!(
                            outcome,
                            TransitionOutcome::Advanced { from, to },
                            "{from:?} → {to:?} 应合法"
                        );
                        assert_eq!(store.get_state(&rid).unwrap().unwrap().state, to);
                        let events = store.events_for(&rid).unwrap();
                        assert!(events
                            .iter()
                            .any(|e| e.result_code == "allowed" && e.basis_ref.as_deref() == Some("R1-依据")));
                    }
                    None => {
                        // 非法 → 拒绝（不推进）+ 事件 rejected_illegal_transition（带可读原因）
                        let outcome = store
                            .apply_transition(
                                &rid,
                                1,
                                "coord",
                                from,
                                to,
                                TransitionTrigger::ConfirmAccept,
                                "R1-依据",
                            )
                            .unwrap();
                        assert!(
                            matches!(&outcome, TransitionOutcome::Rejected { reason } if reason.contains("非法迁移")),
                            "{from:?} → {to:?} 应拒绝：{outcome:?}"
                        );
                        // 影子状态未推进
                        assert_eq!(store.get_state(&rid).unwrap().unwrap().state, from);
                        // 审计事件：谁 / 何时 / 哪单 / 原状态 → 目标状态 / 拒绝原因
                        let events = store.events_for(&rid).unwrap();
                        let rej = events
                            .iter()
                            .find(|e| e.result_code == "rejected_illegal_transition")
                            .expect("非法迁移应写拒绝事件");
                        assert_eq!(rej.actor, "coord", "谁");
                        assert!(!rej.created_at.is_empty(), "何时");
                        assert_eq!(rej.request_id, rid, "哪单");
                        assert_eq!(rej.from_state.as_deref(), Some(from.as_db()), "原状态");
                        assert_eq!(rej.to_state.as_deref(), Some(to.as_db()), "目标状态");
                        assert!(rej.basis_ref.as_deref().unwrap().contains("非法迁移"), "拒绝原因");
                    }
                }
            }
        }
        std::fs::remove_file(store.path()).ok();
    }

    #[test]
    fn archived_cannot_transition_out() {
        // 「已归档 → 已受理」必须拒绝（终态不得迁出，任务 50 明令用例）
        let store = temp_store("archived");
        seed_state(&store, "REQ-ARCH", RequestState::Archived);
        let outcome = store
            .apply_transition(
                "REQ-ARCH",
                1,
                "coord",
                RequestState::Archived,
                RequestState::Accepted,
                TransitionTrigger::ConfirmAccept,
                "R1",
            )
            .unwrap();
        assert!(matches!(outcome, TransitionOutcome::Rejected { .. }));
        assert_eq!(
            store.get_state("REQ-ARCH").unwrap().unwrap().state,
            RequestState::Archived,
            "终态未推进"
        );
        std::fs::remove_file(store.path()).ok();
    }

    #[test]
    fn platform_is_authoritative_reconcile() {
        // 平台是状态权威源：影子与平台不一致 → 以平台为准 + 对账事件；一致 → 无需纠偏
        let store = temp_store("reconcile");
        seed_state(&store, "REQ-RC", RequestState::Pending);

        // 不一致 → 纠偏到平台状态
        let outcome = store
            .reconcile_with_platform("REQ-RC", 1, RequestState::Responded, "sys-reconcile")
            .unwrap();
        assert_eq!(
            outcome,
            ReconcileOutcome::Reconciled {
                platform_state: RequestState::Responded
            }
        );
        assert_eq!(
            store.get_state("REQ-RC").unwrap().unwrap().state,
            RequestState::Responded,
            "影子以平台为准"
        );
        let events = store.events_for("REQ-RC").unwrap();
        assert!(events
            .iter()
            .any(|e| e.action == "reconciliation" && e.result_code == "reconciled_to_platform"));

        // 一致 → 无需纠偏
        let outcome2 = store
            .reconcile_with_platform("REQ-RC", 1, RequestState::Responded, "sys-reconcile")
            .unwrap();
        assert_eq!(outcome2, ReconcileOutcome::AlreadyConsistent);
        std::fs::remove_file(store.path()).ok();
    }

    #[test]
    fn stale_expected_state_is_rejected() {
        // 影子与期望不符（陈旧 epoch / 已迁移）→ 拒绝 + 事件（不静默）
        let store = temp_store("stale");
        seed_state(&store, "REQ-ST", RequestState::Accepted);
        let outcome = store
            .apply_transition(
                "REQ-ST",
                1,
                "coord",
                RequestState::Pending, // 期望不符（实际 Accepted）
                RequestState::Responded,
                TransitionTrigger::Respond,
                "R1",
            )
            .unwrap();
        assert!(matches!(outcome, TransitionOutcome::Rejected { .. }));
        let events = store.events_for("REQ-ST").unwrap();
        assert!(events
            .iter()
            .any(|e| e.result_code == "rejected_state_mismatch"));
        std::fs::remove_file(store.path()).ok();
    }
}
