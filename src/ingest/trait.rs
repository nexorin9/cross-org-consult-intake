//! 取数适配层统一接口（任务 7）：`IntakeSource` trait。
//!
//! 四路取数（区域平台 REST / 基层 HIS 文件投递 / 本院只读 SQL 视图 /
//! HL7 v2 `ORU^R01`）共用一套接口与一套内部结构：**每个 adapter 产出同一个
//! `IntakeForm`**，一致性测试（`tests/conformance.rs`）逐字段比对——
//! 仅「来源标记字段」白名单（`source_format` / `alias_resolution` /
//! `unit_conversion_applied` / 附件来源，后者随任务 36 的附件结构进入白名单）
//! 允许不同，其余字段必须严格相等。
//!
//! 文件投递两路（xlsx / csv）在本任务即接入；REST / SQL / HL7 三路随任务
//! 20–24 落地后打开各自的 conformance 用例。

use std::path::PathBuf;

use super::errors::IngestError;
use super::{file_csv, file_xlsx, hl7_oru, IngestMeta};
use crate::core::model::IntakeForm;

/// 取数结果：统一内部结构 + 取数元信息（来源格式 / 编码 / 跳过行 / 脏行 / 未知列）。
#[derive(Debug, Clone)]
pub struct FetchResult {
    /// 统一内部结构（四路必须产出同一结构）
    pub form: IntakeForm,
    /// 取数元信息（写进受理单口径元数据与日志）
    pub meta: IngestMeta,
}

/// 取数源统一接口。
///
/// 实现方纪律：
/// - 读不到就显式报错（[`IngestError`] 五分类），**不返回空列表假装成功**；
/// - 「没有既往 / 没有内容」与「读失败」是两件事（后者报错，前者是合法空结果）；
/// - 空值不填零：缺失一律 `None` / 「缺失」口径。
pub trait IntakeSource {
    /// 来源标记（`xlsx` / `csv` / `regional-rest` / `sql-view` / `hl7-oru` …）。
    fn source_id(&self) -> &'static str;

    /// 取数 → 统一内部结构。
    fn fetch(&self) -> Result<FetchResult, IngestError>;
}

/// 取数 B（其一）：基层 HIS 导出的 xlsx 会诊申请单。
pub struct XlsxSource {
    /// 输入文件路径
    pub path: PathBuf,
}

impl IntakeSource for XlsxSource {
    fn source_id(&self) -> &'static str {
        "xlsx"
    }

    fn fetch(&self) -> Result<FetchResult, IngestError> {
        let (form, meta) = file_xlsx::read(&self.path)?;
        Ok(FetchResult { form, meta })
    }
}

/// 取数 B（其二）：基层导出的 csv（GB18030 / UTF-8，编码探测见 file_csv）。
pub struct CsvSource {
    /// 输入文件路径
    pub path: PathBuf,
}

impl IntakeSource for CsvSource {
    fn source_id(&self) -> &'static str {
        "csv"
    }

    fn fetch(&self) -> Result<FetchResult, IngestError> {
        let (form, meta) = file_csv::read(&self.path)?;
        Ok(FetchResult { form, meta })
    }
}

/// 按扩展名构造取数源（REST / SQL 两路经配置注入，不在此分派；HL7 文件投递在此）。
pub fn source_for_path(path: &std::path::Path) -> Result<Box<dyn IntakeSource>, IngestError> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
    {
        Some(ext) if ext == "xlsx" || ext == "xls" => Ok(Box::new(XlsxSource {
            path: path.to_path_buf(),
        })),
        Some(ext) if ext == "csv" => Ok(Box::new(CsvSource {
            path: path.to_path_buf(),
        })),
        Some(ext) if ext == "hl7" || ext == "orf" => Ok(Box::new(hl7_oru::Hl7Source {
            path: path.to_path_buf(),
        })),
        Some(ext) => Err(IngestError::Malformed(format!(
            "暂不支持的文件类型 .{ext}（本轮支持 .xlsx / .csv / .hl7）"
        ))),
        None => Err(IngestError::Malformed(
            "文件没有扩展名，无法分派取数适配层".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trait_object_dispatch_works() {
        // trait 对象分派可用（pipeline 与未来编排层按 dyn IntakeSource 调用）
        let src: Box<dyn IntakeSource> = source_for_path(std::path::Path::new("x.xlsx")).unwrap();
        assert_eq!(src.source_id(), "xlsx");
        let src: Box<dyn IntakeSource> = source_for_path(std::path::Path::new("y.csv")).unwrap();
        assert_eq!(src.source_id(), "csv");
    }

    #[test]
    fn unsupported_extension_is_config_error() {
        let err = match source_for_path(std::path::Path::new("z.txt")) {
            Ok(_) => panic!("不支持的扩展名应报错"),
            Err(e) => e,
        };
        assert_eq!(err.code(), "E_MALFORMED");
    }

    #[test]
    fn fetch_reports_missing_file_explicitly() {
        // 读不到就显式报错，不返回空结构假装成功
        let src = XlsxSource {
            path: PathBuf::from("fixtures/does-not-exist.xlsx"),
        };
        let err = src.fetch().unwrap_err();
        assert_eq!(err.code(), "E_UNREACHABLE");
    }
}
