//! 取数 C：本院只读 SQL 视图（任务 9）。
//!
//! 现场对应：受理台账 / 复盘对账 / 状态归位走的院内申请视图。
//!
//! ## 只读纪律（硬约束）
//!
//! - 以**只读账号**打开连接（`SQLITE_OPEN_READ_ONLY`；Oracle / PostgreSQL 驱动
//!   在部署侧以只读账号接入，trait 边界不变）；
//! - SQL 构造层只产 `SELECT`（执行层二次校验，非 SELECT 直接拒绝）；
//!   **代码里不出现 INSERT / UPDATE / DELETE 语句**；
//! - 连接串与只读账号从环境变量读（`CONSULT_VIEW_DSN` / `CONSULT_VIEW_USER` /
//!   `CONSULT_VIEW_PASSWORD`），**口令不进错误信息与日志**。
//!
//! ## 失败语义（三种情形互不混淆）
//!
//! | 情形 | 结果 | 错误码 | 处理建议 |
//! |---|---|---|---|
//! | 连不上 | 显式连接错误（含库标识与错误码，**不含口令**） | `E_VIEW_CONNECTION` | 可退避重试（任务 21 挂起队列承接） |
//! | 权限不足（403） | 显式权限错误 | `E_VIEW_PERMISSION_DENIED` | 联系 DBA 核对只读账号视图 SELECT 权限；不重试 |
//! | 查询结果为空 | **合法结果，不是错误** | —（Ok） | 视图无待受理申请；与上两者严格区分 |
//!
//! 字段改名 → 未知列名逐个列出（并入缺核心列报错文案），不静默跳过。

use std::collections::BTreeSet;

use super::errors::IngestError;
use super::source::{FetchResult, IntakeSource};
use super::{
    build_intake_form, canonical_header, missing_core_fields, Record, IngestMeta,
};

// ---------------------------------------------------------------- SQL 构造层（方言隔离）

/// 数据库方言（Oracle / PostgreSQL 分支 + 本地 SQLite）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// Oracle（标识符默认大写、双引号）
    Oracle,
    /// PostgreSQL（双引号）
    Postgres,
    /// SQLite（本地视图与测试）
    Sqlite,
}

impl Dialect {
    /// 从配置读方言（`CONSULT_VIEW_DIALECT`：oracle / postgres / sqlite，缺省 sqlite）。
    pub fn from_label(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "oracle" => Dialect::Oracle,
            "postgres" | "postgresql" | "pg" => Dialect::Postgres,
            _ => Dialect::Sqlite,
        }
    }

    /// 标识符引用（方言差异隔离点）。
    fn quote(&self, ident: &str) -> String {
        match self {
            // Oracle 习惯大写标识符
            Dialect::Oracle => format!("\"{}\"", ident.to_ascii_uppercase()),
            Dialect::Postgres | Dialect::Sqlite => format!("\"{ident}\""),
        }
    }
}

/// 构造视图全列查询（列名由结果集元数据回填，不预先写死——字段改名的发现点）。
///
/// 不加 ORDER BY：行序跟随视图自身的排序定义（院内视图负责给出稳定行序）；
/// 取数层不重排（重排会破坏「单值列在首行 + 向下填充」的现场形态）。
pub fn build_view_select(dialect: Dialect, view: &str) -> String {
    format!("SELECT * FROM {}", dialect.quote(view))
}

/// 构造显式列投影查询（配置了列清单时用；方言引用隔离）。
pub fn build_view_projection(dialect: Dialect, view: &str, columns: &[&str]) -> String {
    let cols: Vec<String> = columns.iter().map(|c| dialect.quote(c)).collect();
    format!(
        "SELECT {} FROM {}",
        cols.join(", "),
        dialect.quote(view)
    )
}

// ---------------------------------------------------------------- 视图错误分类

/// 视图取数错误（与 [`IngestError`] 的映射见 `LocalViewSource::fetch`）。
#[derive(Debug, Clone, thiserror::Error)]
pub enum ViewError {
    /// 配置缺失（DSN / 只读账号没配）——不重试
    #[error("视图配置缺失：{0}")]
    ConfigMissing(String),
    /// 连不上——含库标识与错误码，**不含连接串里的口令**
    #[error("视图连接失败（数据库：{database}；错误码：{code}）：{hint}")]
    Connection {
        /// 库标识（DSN 路径或实例名）
        database: String,
        /// 错误码
        code: String,
        /// 可读提示
        hint: String,
    },
    /// 权限不足（403）——与空结果严格区分
    #[error("视图权限不足（403）：请联系 DBA 核对只读账号（{user}）对视图的 SELECT 权限；本错误不重试")]
    PermissionDenied {
        /// 只读账号名
        user: String,
    },
    /// 列结构不合——未知列名逐个列出（字段改名的发现点）
    #[error("视图列结构不合，未知列逐个列出：[{columns}]（可能字段改名）；缺核心列：{missing}")]
    UnknownColumns {
        /// 未知列名（逐个列出）
        columns: String,
        /// 缺的核心列（字段名 + 期望含义）
        missing: String,
    },
    /// 只读约束：非 SELECT 语句被拒绝（防御性，构造层已保证只产 SELECT）
    #[error("只读约束：视图访问只允许 SELECT 语句，已拒绝执行")]
    NotSelect,
}

impl ViewError {
    /// 机器可判码。
    pub fn code(&self) -> &'static str {
        match self {
            ViewError::ConfigMissing(_) => "E_VIEW_CONFIG_MISSING",
            ViewError::Connection { .. } => "E_VIEW_CONNECTION",
            ViewError::PermissionDenied { .. } => "E_VIEW_PERMISSION_DENIED",
            ViewError::UnknownColumns { .. } => "E_VIEW_UNKNOWN_COLUMNS",
            ViewError::NotSelect => "E_VIEW_NOT_READONLY",
        }
    }

    /// 是否可重试（连接失败可退避；权限与列结构问题不重试）。
    pub fn retryable(&self) -> bool {
        matches!(self, ViewError::Connection { .. })
    }
}

// ---------------------------------------------------------------- 驱动 trait（可换驱动不改 adapter）

/// 视图数据库驱动抽象：真实院库接入时只换驱动（Oracle / PostgreSQL），
/// adapter 接口与本层不变。
pub trait ViewDatabase {
    /// 查询视图 → `(列名, 行数据)`。列名用于表头归一（字段改名的发现点）。
    fn query_view(&self, sql: &str) -> Result<(Vec<String>, Vec<Vec<String>>), ViewError>;
}

/// SQLite 只读驱动（本地视图与测试；部署侧 Oracle / PostgreSQL 驱动同 trait）。
pub struct SqliteViewDatabase {
    conn: rusqlite::Connection,
}

impl SqliteViewDatabase {
    /// 以**只读**标志打开 SQLite 库（只读约束的第一道闸）。
    pub fn open_readonly(path: &str) -> Result<Self, ViewError> {
        let conn = rusqlite::Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(|e| ViewError::Connection {
            database: path.to_string(),
            code: sqlite_code(&e),
            hint: sanitize_driver_message(&e.to_string()),
        })?;
        Ok(Self { conn })
    }
}

impl ViewDatabase for SqliteViewDatabase {
    fn query_view(&self, sql: &str) -> Result<(Vec<String>, Vec<Vec<String>>), ViewError> {
        // 只读约束的第二道闸：执行层二次校验非 SELECT 直接拒绝
        if !sql.trim_start().to_ascii_uppercase().starts_with("SELECT") {
            return Err(ViewError::NotSelect);
        }
        let mut stmt = self.conn.prepare(sql).map_err(|e| ViewError::Connection {
            database: "sqlite".to_string(),
            code: sqlite_code(&e),
            hint: sanitize_driver_message(&e.to_string()),
        })?;
        let column_names: Vec<String> = stmt
            .column_names()
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut rows: Vec<Vec<String>> = Vec::new();
        let mut mapped = stmt
            .query_map([], |row| {
                let mut out = Vec::with_capacity(column_names.len());
                for i in 0..column_names.len() {
                    out.push(row.get::<_, Option<String>>(i)?.unwrap_or_default());
                }
                Ok(out)
            })
            .map_err(|e| ViewError::Connection {
                database: "sqlite".to_string(),
                code: sqlite_code(&e),
                hint: sanitize_driver_message(&e.to_string()),
            })?;
        while let Some(r) = mapped.next() {
            let row = r.map_err(|e| ViewError::Connection {
                database: "sqlite".to_string(),
                code: sqlite_code(&e),
                hint: sanitize_driver_message(&e.to_string()),
            })?;
            rows.push(row);
        }
        Ok((column_names, rows))
    }
}

/// SQLite 错误码提取（不含口令与患者明细）。
fn sqlite_code(e: &rusqlite::Error) -> String {
    // 错误码按消息归类（版本无关的稳定类别；不携带口令与患者明细）
    let msg = e.to_string();
    if msg.contains("unable to open database file") {
        "SQLITE_CANTOPEN".to_string()
    } else if msg.contains("readonly") || msg.contains("read-only") {
        "SQLITE_READONLY".to_string()
    } else if msg.contains("no such table") {
        "SQLITE_NO_SUCH_TABLE".to_string()
    } else if msg.contains("no such column") {
        "SQLITE_NO_SUCH_COLUMN".to_string()
    } else {
        "SQLITE_ERROR".to_string()
    }
}

/// 驱动消息净化：去掉可能携带连接串细节的片段（口令保护）。
fn sanitize_driver_message(msg: &str) -> String {
    // 保守策略：驱动消息只保留前 160 字符的结构信息；
    // 口令字段由调用方保证不进入 DSN 显示（DSN 与口令分离配置）
    let one_line = msg.replace('\n', " ").replace('\r', " ");
    if one_line.chars().count() > 160 {
        let cut: String = one_line.chars().take(160).collect();
        format!("{cut}…")
    } else {
        one_line
    }
}

// ---------------------------------------------------------------- 取数源（IntakeSource 实现）

/// 环境变量位（只读账号；口令不进错误与日志）。
pub const ENV_DSN: &str = "CONSULT_VIEW_DSN";
pub const ENV_USER: &str = "CONSULT_VIEW_USER";
pub const ENV_PASSWORD: &str = "CONSULT_VIEW_PASSWORD";
pub const ENV_VIEW_NAME: &str = "CONSULT_VIEW_NAME";
pub const ENV_DIALECT: &str = "CONSULT_VIEW_DIALECT";

/// 本院只读 SQL 视图取数源。
pub struct LocalViewSource {
    /// 库标识（DSN 路径或实例名；**与口令分离**）。构造驱动后用不到，
    /// 保留字段供部署侧驱动（Oracle / PostgreSQL）重建连接与诊断。
    #[allow(dead_code)]
    dsn: String,
    /// 视图名
    view: String,
    /// 方言
    dialect: Dialect,
    /// 只读账号
    user: String,
    /// 驱动（可换驱动不改 adapter）
    db: Box<dyn ViewDatabase>,
}

impl LocalViewSource {
    /// 从环境变量构造（SQLite 只读驱动；Oracle / PostgreSQL 驱动部署侧接入）。
    pub fn from_env() -> Result<Self, ViewError> {
        let lookup = |k: &str| std::env::var(k).ok().filter(|s| !s.trim().is_empty());
        let dsn = lookup(ENV_DSN)
            .ok_or_else(|| {
                ViewError::ConfigMissing(format!(
                    "环境变量 {ENV_DSN} 未配置（视图库标识；样例见 .env.example）"
                ))
            })?;
        let user = lookup(ENV_USER).ok_or_else(|| {
            ViewError::ConfigMissing(format!(
                "环境变量 {ENV_USER} 未配置（只读账号；口令走 {ENV_PASSWORD}，不进错误与日志）"
            ))
        })?;
        // 口令只进驱动构造，不进错误信息与日志
        let _password = lookup(ENV_PASSWORD);
        let view = lookup(ENV_VIEW_NAME).unwrap_or_else(|| "consult_requests_view".to_string());
        let dialect = Dialect::from_label(&lookup(ENV_DIALECT).unwrap_or_else(|| "sqlite".into()));
        let db = SqliteViewDatabase::open_readonly(&dsn)?;
        Ok(Self {
            dsn,
            view,
            dialect,
            user,
            db: Box::new(db),
        })
    }

    /// 以注入驱动构造（测试用；DSN / 视图 / 方言 / 账号齐备）。
    pub fn with_database(
        dsn: &str,
        view: &str,
        dialect: Dialect,
        user: &str,
        db: Box<dyn ViewDatabase>,
    ) -> Self {
        Self {
            dsn: dsn.to_string(),
            view: view.to_string(),
            dialect,
            user: user.to_string(),
            db,
        }
    }

    /// 只读账号（错误文案用；不含口令）。
    pub fn user(&self) -> &str {
        &self.user
    }
}

impl IntakeSource for LocalViewSource {
    fn source_id(&self) -> &'static str {
        "sql-view"
    }

    fn fetch(&self) -> Result<FetchResult, IngestError> {
        let sql = build_view_select(self.dialect, &self.view);
        let (column_names, rows) = self.db.query_view(&sql).map_err(|e| match e {
            ViewError::ConfigMissing(_) => IngestError::ConfigMissing(e.to_string()),
            ViewError::Connection { .. } => IngestError::Unreachable(e.to_string()),
            ViewError::PermissionDenied { .. } => IngestError::Forbidden(e.to_string()),
            ViewError::UnknownColumns { .. } => IngestError::Malformed(e.to_string()),
            ViewError::NotSelect => IngestError::Malformed(e.to_string()),
        })?;

        // 列名归一：未知列逐个列出（字段改名的发现点），不静默跳过
        let mut col_map: Vec<(usize, &'static str)> = Vec::new();
        let mut seen: BTreeSet<&'static str> = BTreeSet::new();
        let mut unknown_columns: Vec<String> = Vec::new();
        for (ci, name) in column_names.iter().enumerate() {
            match canonical_header(name) {
                Some(f) => {
                    if seen.insert(f) {
                        col_map.push((ci, f));
                    } else {
                        unknown_columns.push(format!("{name}（重复列）"));
                    }
                }
                None => unknown_columns.push(name.clone()),
            }
        }

        // 缺核心列（含字段改名导致）→ 未知列名逐个列出 + 缺列点名，显式报错
        let present: BTreeSet<&str> = col_map.iter().map(|(_, f)| *f).collect();
        let missing = missing_core_fields(&present);
        if !missing.is_empty() {
            let missing_listed: Vec<String> = missing
                .iter()
                .map(|(f, meaning)| format!("{f}（期望含义：{meaning}）"))
                .collect();
            return Err(IngestError::Malformed(ViewError::UnknownColumns {
                columns: if unknown_columns.is_empty() {
                    "（无）".to_string()
                } else {
                    unknown_columns.join("、")
                },
                missing: missing_listed.join("、"),
            }
            .to_string()));
        }

        // 行 → 记录（视图无物理行号，row_no = 结果集序号 + 1，供追溯）
        let records: Vec<Record> = rows
            .iter()
            .enumerate()
            .map(|(ri, row)| {
                let mut cells = std::collections::BTreeMap::new();
                for (ci, fname) in &col_map {
                    if let Some(v) = row.get(*ci) {
                        let v = v.trim();
                        if !v.is_empty() {
                            cells.insert((*fname).to_string(), v.to_string());
                        }
                    }
                }
                Record {
                    row_no: ri + 1,
                    cells,
                }
            })
            .collect();

        let meta = IngestMeta {
            source_format: "sql-view".to_string(),
            encoding: None,
            skipped_header_rows: Vec::new(),
            dirty_rows: Vec::new(),
            unknown_columns,
            merged_ranges: Vec::new(),
            source_markers: Vec::new(),
            truncations: Vec::new(),
            notices: Vec::new(),
        };
        // **查询结果为空是合法结果（不是错误）**：视图无待受理申请时
        // 返回空 request_id 的受理单占位，由调用方按「无数据」处理；
        // 与权限不足（Forbidden 错误）和连不上（Unreachable 错误）严格区分。
        let (form, dirty) = build_intake_form(records, &meta);
        Ok(FetchResult { form, meta: {
            let mut m = meta;
            m.dirty_rows = dirty;
            m
        } })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试视图列（与基层导出同构的中文列名）。
    const VIEW_COLUMNS: [&str; 18] = [
        "申请编号",
        "区域患者主索引",
        "来源机构",
        "邀请事由",
        "目的",
        "时间安排",
        "病历摘要",
        "拟邀请医师",
        "拟邀请医师专业",
        "技术职务任职资格",
        "检验项目",
        "检验值",
        "单位",
        "提供机构",
        "检查检验时间",
        "报告号",
        "诊断名称",
        "诊断代码",
    ];

    /// 建一个带视图数据的临时 SQLite 库（测试辅助；写入走可写连接，
    /// 被测连接一律只读）。
    fn temp_view_db(name: &str, rows: &[Vec<String>]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("consult-view-test");
        std::fs::create_dir_all(&dir).ok();
        let path = dir.join(format!("{name}.db"));
        if path.exists() {
            std::fs::remove_file(&path).ok();
        }
        let conn = rusqlite::Connection::open(&path).expect("建测试库");
        conn.execute_batch(&format!(
            "CREATE TABLE consult_requests_view ({})",
            VIEW_COLUMNS
                .iter()
                .map(|c| format!("\"{c}\" TEXT"))
                .collect::<Vec<_>>()
                .join(", ")
        ))
        .expect("建视图测试表");
        for row in rows {
            conn.execute(
                &format!(
                    "INSERT INTO consult_requests_view VALUES ({})",
                    row.iter().map(|_| "?").collect::<Vec<_>>().join(", ")
                ),
                rusqlite::params_from_iter(row.iter()),
            )
            .expect("插测试行");
        }
        drop(conn);
        path
    }

    /// 假驱动：注入权限不足 / 空结果 / 列改名等情形（驱动 trait 是注入点）。
    struct FakeDriver {
        result: Result<(Vec<String>, Vec<Vec<String>>), ViewError>,
    }

    impl ViewDatabase for FakeDriver {
        fn query_view(&self, _sql: &str) -> Result<(Vec<String>, Vec<Vec<String>>), ViewError> {
            self.result.clone()
        }
    }

    fn sample_row(req: &str) -> Vec<String> {
        vec![
            req.to_string(),
            format!("RP-{req}"),
            "示例镇卫生院".to_string(),
            "慢性肾脏病合并难治性高血压".to_string(),
            "评估透析通路".to_string(),
            "2026-03-13 上午".to_string(),
            "患者男 62 岁".to_string(),
            "示例医师甲".to_string(),
            "肾内科".to_string(),
            "副主任医师".to_string(),
            "血清肌酐".to_string(),
            "96".to_string(),
            "umol/L".to_string(),
            "示例镇卫生院".to_string(),
            "2026-03-11".to_string(),
            "SAMPLE-RPT-0001".to_string(),
            "慢性肾脏病".to_string(),
            "N18.9".to_string(),
        ]
    }

    #[test]
    fn sqlite_view_success_maps_rows_to_intake_form() {
        let path = temp_view_db("success", &[sample_row("REQ-VIEW-0001")]);
        let db = SqliteViewDatabase::open_readonly(path.to_str().unwrap()).unwrap();
        let src = LocalViewSource::with_database(
            path.to_str().unwrap(),
            "consult_requests_view",
            Dialect::Sqlite,
            "readonly_user",
            Box::new(db),
        );
        let result = src.fetch().expect("视图应能取数");
        assert_eq!(result.form.request_id, "REQ-VIEW-0001");
        assert_eq!(result.form.source_format, "sql-view");
        assert_eq!(result.form.lab_items.len(), 1);
        assert_eq!(result.form.lab_items[0].item_name.as_deref(), Some("血清肌酐"));
        assert_eq!(result.form.diagnosis_code.as_deref(), Some("N18.9"));
        assert_eq!(result.form.invitation.invited_physician.title.as_deref(), Some("副主任医师"));
    }

    #[test]
    fn connection_failure_names_db_with_code_without_password() {
        // 连不上 → 显式连接错误：含库标识与错误码，不含口令
        let missing = std::env::temp_dir().join("consult-view-test/nonexistent.db");
        let err = match SqliteViewDatabase::open_readonly(missing.to_str().unwrap()) {
            Ok(_) => panic!("不存在的库应报错"),
            Err(e) => e,
        };
        assert_eq!(err.code(), "E_VIEW_CONNECTION");
        let msg = err.to_string();
        assert!(msg.contains("nonexistent.db"), "错误须含库标识：{msg}");
        assert!(msg.contains("SQLITE_"), "错误须含错误码：{msg}");
        assert!(err.retryable(), "连接失败可退避重试");
        // 口令保护：DSN 与口令分离配置，错误信息不含任何口令样式串
        assert!(!msg.contains("password"), "错误不得携带口令：{msg}");
    }

    #[test]
    fn permission_denied_differs_from_empty_result() {
        // 403 权限不足 → 错误（E_VIEW_PERMISSION_DENIED + DBA 建议 + 不重试）
        let src = LocalViewSource::with_database(
            "test-db",
            "consult_requests_view",
            Dialect::Sqlite,
            "readonly_user",
            Box::new(FakeDriver {
                result: Err(ViewError::PermissionDenied {
                    user: "readonly_user".to_string(),
                }),
            }),
        );
        let err = src.fetch().unwrap_err();
        assert!(matches!(err, IngestError::Forbidden(_)), "{err:?}");
        assert!(err.to_string().contains("403"));
        assert!(err.to_string().contains("DBA"));

        // 查询结果为空 → **合法结果不是错误**：Ok + 空 request_id 占位
        let src_empty = LocalViewSource::with_database(
            "test-db",
            "consult_requests_view",
            Dialect::Sqlite,
            "readonly_user",
            Box::new(FakeDriver {
                result: Ok((
                    VIEW_COLUMNS.iter().map(|s| s.to_string()).collect(),
                    vec![],
                )),
            }),
        );
        let result = src_empty.fetch().expect("空结果应返回合法 Ok");
        assert!(result.form.request_id.is_empty(), "空视图 → 空 request_id 占位");
        assert!(result.form.lab_items.is_empty());
        assert_eq!(result.form.source_format, "sql-view");
    }

    #[test]
    fn renamed_columns_are_listed_individually() {
        // 字段改名 → 未知列名逐个列出 + 缺核心列点名，显式报错不静默跳过
        let mut cols: Vec<String> = VIEW_COLUMNS.iter().map(|s| s.to_string()).collect();
        cols[0] = "申请单号_新".to_string(); // 申请编号 改名 → 未知列
        let src = LocalViewSource::with_database(
            "test-db",
            "consult_requests_view",
            Dialect::Sqlite,
            "readonly_user",
            Box::new(FakeDriver {
                result: Ok((cols, vec![sample_row("REQ-VIEW-0002")])),
            }),
        );
        let err = src.fetch().unwrap_err();
        assert!(matches!(err, IngestError::Malformed(_)), "{err:?}");
        let msg = err.to_string();
        assert!(msg.contains("申请单号_新"), "未知列名必须逐个列出：{msg}");
        assert!(msg.contains("request_id"), "缺核心列必须点名：{msg}");
        assert!(msg.contains("可能字段改名"), "改名提示要在文案里：{msg}");
    }

    #[test]
    fn extra_unknown_columns_with_core_intact_are_warned_not_fatal() {
        // 核心列齐 + 额外未知列（如备注列）→ 记录进 meta.unknown_columns，不报错
        let mut cols: Vec<String> = VIEW_COLUMNS.iter().map(|s| s.to_string()).collect();
        cols.push("备注".to_string());
        let mut row = sample_row("REQ-VIEW-0003");
        row.push("这是一条备注".to_string());
        let src = LocalViewSource::with_database(
            "test-db",
            "consult_requests_view",
            Dialect::Sqlite,
            "readonly_user",
            Box::new(FakeDriver {
                result: Ok((cols, vec![row])),
            }),
        );
        let result = src.fetch().expect("核心齐备应成功");
        assert_eq!(result.meta.unknown_columns, vec!["备注"]);
        assert_eq!(result.form.request_id, "REQ-VIEW-0003");
    }

    #[test]
    fn dialect_builders_are_select_only_and_differ() {
        // 方言隔离：三种方言各产合法 SELECT；标识符引用风格不同；无写语句
        let oracle = build_view_select(Dialect::Oracle, "consult_view");
        let pg = build_view_select(Dialect::Postgres, "consult_view");
        let sqlite = build_view_select(Dialect::Sqlite, "consult_view");
        for sql in [&oracle, &pg, &sqlite] {
            assert!(sql.trim_start().to_ascii_uppercase().starts_with("SELECT"));
            let upper = sql.to_ascii_uppercase();
            for kw in ["INSERT", "UPDATE", "DELETE", "DROP", "ALTER", "TRUNCATE"] {
                assert!(!upper.contains(kw), "只读构造层不得出现 {kw}：{sql}");
            }
        }
        assert!(oracle.contains("\"CONSULT_VIEW\""), "Oracle 标识符大写：{oracle}");
        assert!(pg.contains("\"consult_view\""), "PG 标识符原样：{pg}");
        assert_ne!(oracle, pg);

        // 显式列投影同样只产 SELECT
        let proj = build_view_projection(Dialect::Postgres, "v", &["申请编号", "检验项目"]);
        assert!(proj.starts_with("SELECT"));
        assert!(proj.contains("\"申请编号\""));
    }

    #[test]
    fn non_select_sql_is_rejected_at_execution_layer() {
        // 只读约束第二道闸：执行层拒绝非 SELECT（防御性，构造层已保证）
        let path = temp_view_db("reject", &[]);
        let db = SqliteViewDatabase::open_readonly(path.to_str().unwrap()).unwrap();
        let err = db.query_view("DELETE FROM consult_requests_view").unwrap_err();
        assert!(matches!(err, ViewError::NotSelect));
        assert_eq!(err.code(), "E_VIEW_NOT_READONLY");
    }

    #[test]
    fn scalar_and_lab_field_groups_cover_view_columns() {
        // 视图列与装配层字段组对齐（单值列 + 检验列）
        use crate::ingest::{field, LAB_FIELDS, SCALAR_FIELDS};
        let present: BTreeSet<&str> = VIEW_COLUMNS
            .iter()
            .filter_map(|c| canonical_header(c))
            .collect();
        assert!(missing_core_fields(&present).is_empty());
        assert!(SCALAR_FIELDS.contains(&field::REQUEST_ID));
        assert!(LAB_FIELDS.contains(&field::ITEM_NAME));
    }
}
