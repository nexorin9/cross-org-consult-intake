//! 取数层统一错误分类（任务 7 起从 `ingest/mod.rs` 迁入本文件，公开路径不变）。
//!
//! 每一类都带可读文案与机器可判码；「读失败」与「读到了但是空」必须是两件事。

/// 取数层统一错误。
#[derive(Debug, thiserror::Error)]
pub enum IngestError {
    /// 配置缺失（环境变量没配、路径不存在）
    #[error("取数配置缺失：{0}")]
    ConfigMissing(String),
    /// 取数源不可达
    #[error("取数源不可达：{0}")]
    Unreachable(String),
    /// 权限不足
    #[error("权限不足：{0}")]
    Forbidden(String),
    /// 格式不合（表头认不出、列缺、编码炸）
    #[error("格式不合：{0}")]
    Malformed(String),
    /// 内容缺失（认得出格式但关键内容没有）
    #[error("内容缺失：{0}")]
    MissingContent(String),
}

impl IngestError {
    /// 机器可判错误码。
    pub fn code(&self) -> &'static str {
        match self {
            IngestError::ConfigMissing(_) => "E_CONFIG_MISSING",
            IngestError::Unreachable(_) => "E_UNREACHABLE",
            IngestError::Forbidden(_) => "E_FORBIDDEN",
            IngestError::Malformed(_) => "E_MALFORMED",
            IngestError::MissingContent(_) => "E_CONTENT_MISSING",
        }
    }

    /// 是否可重试（供任务 21 的失败策略表引用：配置/格式/内容类不重试，
    /// 不可达类可退避重试；权限不足不重试）。
    pub fn retryable(&self) -> bool {
        matches!(self, IngestError::Unreachable(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_class_has_distinct_code() {
        let errors = [
            IngestError::ConfigMissing("x".into()),
            IngestError::Unreachable("x".into()),
            IngestError::Forbidden("x".into()),
            IngestError::Malformed("x".into()),
            IngestError::MissingContent("x".into()),
        ];
        let codes: Vec<&str> = errors.iter().map(|e| e.code()).collect();
        let unique: std::collections::BTreeSet<&str> = codes.iter().copied().collect();
        assert_eq!(codes.len(), 5);
        assert_eq!(unique.len(), 5, "五类错误码必须互异：{codes:?}");
    }

    #[test]
    fn retryability_matches_failure_policy() {
        // 任务 21 的失败策略表：不可达可退避重试；其余四类不重试
        assert!(IngestError::Unreachable("timeout".into()).retryable());
        assert!(!IngestError::ConfigMissing("x".into()).retryable());
        assert!(!IngestError::Forbidden("403".into()).retryable());
        assert!(!IngestError::Malformed("bad header".into()).retryable());
        assert!(!IngestError::MissingContent("empty sheet".into()).retryable());
    }

    #[test]
    fn error_message_is_readable_without_patient_details() {
        let e = IngestError::Malformed("工作表「会诊申请」表头无法识别".into());
        let msg = e.to_string();
        assert!(msg.contains("表头无法识别"));
        // 错误文案只带结构信息，不带患者可识别明细（姓名/主索引等由调用方字段承载）
        assert!(!msg.contains('名'));
    }
}