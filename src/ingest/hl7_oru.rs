//! 取数 D：HL7 v2 `ORU^R01` 解析（任务 24）。
//!
//! 部分基层以 HL7 交付检验结果。段结构固定但**缺段与单位缺省常见**：
//!
//! - 缺段（MSH / PID / OBR / OBX）→ **定位缺失段号并拒识该报告，不返回半份数据**；
//! - OBX-6 单位缺省 → **不换算、标「单位缺失 · 待人工确认」**，不得按默认单位补齐；
//! - 重复投递 → 同 `(report_no, OBX 序号)` 只取一份，后到的标记为重复并计数；
//! - 私有段（Z 段等）按段号跳过不报错。
//!
//! ## 字段映射（HL7 v2.5 标准语义）
//!
//! | 内部字段 | HL7 来源 | 说明 |
//! |---|---|---|
//! | `request_id` | `MSH-10`（消息控制 ID） | 标识本次投递对应的申请 |
//! | `region_patient_ref` | `PID-3`（患者标识组） | 取 `^` 前主值 |
//! | `source_org` / 检验项 `org` | `MSH-3`（发送机构） | 基层机构名 |
//! | `report_no` | `OBR-2`（filler 订单号） | 报告号 |
//! | 检验项 `item_name` | `OBX-3`（观察项标识） | `code^text` 形式取 text 部分 |
//! | 检验项 `item_code` | `OBX-3` 的 code 部分 | 纯名称投递 → 缺失 |
//! | 检验项 `value` | `OBX-5`（观察值） | 原样（不转型） |
//! | 检验项 `unit` | `OBX-6`（单位） | 缺省 → 标待人工确认 |
//! | 检验项 `ref_range` | `OBX-7`（参考区间） | 缺省 → 缺失 |
//! | 检验项 `performed_at` | `OBX-14`（观察时间） | 归一为院内日期口径（任务 31 细化） |
//!
//! 任务描述里的「OBX-2 序号」对应 HL7 v2 标准的 **OBX-1 Set ID — OBX Segment
//! Sequence**（段名占第 0 位、部分工具从该位起计数的口径差异）；OBX-3 / OBX-5 /
//! OBX-6 / OBX-14 与任务描述一致。实现按标准语义，映射表如上留痕。

use std::collections::BTreeSet;
use std::path::PathBuf;

use super::errors::IngestError;
use super::file_csv::decode_bytes;
use super::source::{FetchResult, IntakeSource};
use super::IngestMeta;
use crate::core::model::{IntakeForm, LabItem};

/// HL7 解析错误。
#[derive(Debug, thiserror::Error)]
pub enum Hl7Error {
    /// 缺段——定位缺失段号并拒识（不返回半份数据）
    #[error("HL7 ORU^R01 缺段：缺 {0} 段，拒识该报告（不返回半份数据）")]
    MissingSegment(&'static str),
    /// 消息类型不合（非 ORU^R01）
    #[error("HL7 消息类型不合：MSH-9 期望 ORU^R01，实际 {0}")]
    WrongMessageType(String),
    /// 格式不合
    #[error("HL7 格式不合：{0}")]
    Malformed(String),
}

impl Hl7Error {
    /// 机器可判码。
    pub fn code(&self) -> &'static str {
        match self {
            Hl7Error::MissingSegment(_) => "E_HL7_MISSING_SEGMENT",
            Hl7Error::WrongMessageType(_) => "E_HL7_WRONG_MESSAGE_TYPE",
            Hl7Error::Malformed(_) => "E_HL7_MALFORMED",
        }
    }
}

/// 一个 HL7 段（字段按 `|` 切分；MSH 特殊：第 1 字段是字段分隔符本身）。
#[derive(Debug, Clone)]
pub struct Segment {
    /// 段名（MSH / PID / OBR / OBX / Z 私有段 …）
    pub name: String,
    /// 字段（1-based：`field(1)` = 段名后第一个 `|` 后的值；MSH-1 = 分隔符字符）
    fields: Vec<String>,
}

impl Segment {
    /// 取第 n 个字段（1-based；越界 → 空串）。
    pub fn field(&self, n: usize) -> &str {
        self.fields.get(n.saturating_sub(1)).map(|s| s.as_str()).unwrap_or("")
    }

    /// 字段数。
    pub fn len(&self) -> usize {
        self.fields.len()
    }
}

/// 把原始文本切成段列表（`\r` / `\n` / `\r\n` 均为段终止符，HL7 v2 惯例 `\r`）。
///
/// MSH 对齐：MSH-1 是字段分隔符本身（不占切分位），故 MSH 段在字段表前补一个
/// 分隔符占位，使 `field(n)` 对 MSH 与非 MSH 段统一为 1-based 标准编号
/// （MSH-2 = 编码字符、MSH-3 = 发送应用、MSH-9 = 消息类型、MSH-10 = 控制 ID）。
pub fn parse_segments(text: &str) -> Vec<Segment> {
    text.split(['\r', '\n'])
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let fields: Vec<String> = line.split('|').map(|s| s.to_string()).collect();
            let name = fields.first().cloned().unwrap_or_default();
            let rest: Vec<String> = fields.into_iter().skip(1).collect();
            let fields = if name == "MSH" {
                let mut v = vec!["|".to_string()]; // MSH-1 占位（分隔符本身）
                v.extend(rest);
                v
            } else {
                rest
            };
            Segment { name, fields }
        })
        .collect()
}

/// 解析结果：统一内部结构 + 元信息 + 重复计数 + 提示。
#[derive(Debug)]
pub struct Hl7Report {
    /// 统一内部结构（四路取数产出同一结构）
    pub form: IntakeForm,
    /// 取数元信息（来源标记 / 编码 / 提示 / 重复计数）
    pub meta: IngestMeta,
    /// 重复投递计数（同 (report_no, OBX 序号) 后到的被标记并计数）
    pub duplicates: usize,
}

/// 解析一份 ORU^R01 消息。
pub fn parse_oru(text: &str) -> Result<Hl7Report, Hl7Error> {
    let segments = parse_segments(text);
    if segments.is_empty() {
        return Err(Hl7Error::Malformed("消息为空（没有任何段）".to_string()));
    }

    // MSH 必备 + 消息类型校验
    let msh = segments
        .iter()
        .find(|s| s.name == "MSH")
        .ok_or(Hl7Error::MissingSegment("MSH"))?;
    let msg_type = msh.field(9);
    if !msg_type.starts_with("ORU") {
        return Err(Hl7Error::WrongMessageType(msg_type.to_string()));
    }
    let request_id = msh.field(10).trim().to_string();
    let source_org = msh
        .field(3)
        .split('^')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();

    // PID 必备（区域患者主索引认人）
    let pid = segments
        .iter()
        .find(|s| s.name == "PID")
        .ok_or(Hl7Error::MissingSegment("PID"))?;
    let region_patient_ref = pid
        .field(3)
        .split('^')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();

    // OBR 必备（报告上下文：OBR-2 filler 订单号 = 报告号）
    let obr = segments
        .iter()
        .find(|s| s.name == "OBR")
        .ok_or(Hl7Error::MissingSegment("OBR"))?;
    let report_no = obr.field(2).trim().to_string();

    // OBX：逐条检验项；私有段按段号跳过不报错
    let obx_segments: Vec<&Segment> = segments.iter().filter(|s| s.name == "OBX").collect();
    if obx_segments.is_empty() {
        return Err(Hl7Error::MissingSegment("OBX"));
    }
    let skipped_private = segments
        .iter()
        .filter(|s| s.name.starts_with('Z') || is_private_segment(&s.name))
        .count();

    let mut lab_items: Vec<LabItem> = Vec::new();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut duplicates = 0usize;
    let mut notices: Vec<String> = Vec::new();

    for obx in obx_segments {
        let set_id = obx.field(1).trim().to_string(); // OBX-1 Set ID = OBX 序号
        let key = (report_no.clone(), set_id.clone());
        if !seen.insert(key.clone()) {
            // 重复投递：同 (report_no, OBX 序号) 只取一份，后到的标记并计数
            duplicates += 1;
            notices.push(format!(
                "重复投递已标记：OBR-2={report_no} 与 OBX-1={set_id} 的第二份未进受理单（计数 {duplicates}）"
            ));
            continue;
        }
        let observation_id = obx.field(3); // OBX-3 观察项标识（code^text 或纯名称）
        let (item_code, item_name) = match observation_id.split_once('^') {
            Some((code, text)) if !text.trim().is_empty() => {
                (Some(code.trim().to_string()), Some(text.trim().to_string()))
            }
            _ => (None, Some(observation_id.trim().to_string())),
        };
        let value = nonempty(obx.field(5)); // OBX-5 观察值（原样，不转型）
        let unit = nonempty(obx.field(6)); // OBX-6 单位
        let ref_range = nonempty(obx.field(7)); // OBX-7 参考区间
        let performed_at = obx.field(14).trim(); // OBX-14 观察时间
        let performed_at = normalize_timestamp(performed_at);

        // OBX-6 单位缺省 → 不换算、标「单位缺失 · 待人工确认」，不按默认单位补齐
        if unit.is_none() && value.is_some() {
            notices.push(format!(
                "OBX-1={set_id} 单位缺失（OBX-6 为空）· 待人工确认：不换算、不按默认单位补齐"
            ));
        }

        lab_items.push(LabItem {
            item_name: item_name.filter(|s| !s.is_empty()),
            item_code,
            value,
            unit,
            ref_range,
            org: nonempty(&source_org),
            performed_at: performed_at.clone(),
            report_no: nonempty(&report_no),
            unit_split_applied: None, // HL7 字段天然分列，无同格拆分
        });
    }

    let mut meta = IngestMeta {
        source_format: "hl7-oru".to_string(),
        encoding: Some("UTF-8".to_string()),
        skipped_header_rows: Vec::new(),
        dirty_rows: Vec::new(),
        unknown_columns: Vec::new(),
        merged_ranges: Vec::new(),
        source_markers: Vec::new(),
        truncations: Vec::new(),
        notices: notices.clone(),
    };
    if skipped_private > 0 {
        meta.notices
            .push(format!("私有段按段号跳过 {skipped_private} 个（不报错）"));
    }

    let form = IntakeForm {
        request_id,
        region_patient_ref: nonempty(&region_patient_ref),
        source_org: nonempty(&source_org),
        received_at: None, // MSH-7 是消息时间，不是平台收到时间——不映射（口径留痕）
        invitation: Default::default(), // ORU^R01 结构不承载邀请五要素（缺 → 缺失口径）
        decision: None,
        return_reason: None,
        response_author: None,
        author_role: None,
        signature_present: None,
        report_attached: None,
        lab_items,
        diagnosis_name: None, // ORU^R01 不承载诊断（绑定在平台/文件侧）
        diagnosis_code: None,
        agreement_present: None,
        realname_verified: None,
        informed_consent: None,
        source_format: "hl7-oru".to_string(),
        alias_resolution: Vec::new(),
        unit_conversion_applied: Vec::new(),
    };
    Ok(Hl7Report { form, meta, duplicates })
}

fn nonempty(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

/// 已知段名之外的段按私有段处理（跳过不报错）。
fn is_private_segment(name: &str) -> bool {
    !matches!(name, "MSH" | "PID" | "OBR" | "OBX" | "NTE" | "PV1" | "ORC")
}

/// HL7 时间戳归一（任务 31 细化前的基础口径）：
/// `YYYYMMDDHHMMSS[±ZZZZ]` → 时间为零点则 `YYYY-MM-DD`，否则 `YYYY-MM-DD HH:MM:SS`；
/// 不合格式的原样保留（缺失 → None）。
pub fn normalize_timestamp(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    // 取前 14 位数字（时区后缀忽略——院内口径以本地时间为准，原样在 notice 可回溯）
    let digits: String = t.chars().take(14).filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 8 {
        return Some(t.to_string());
    }
    let y = &digits[0..4];
    let mo = &digits[4..6];
    let d = &digits[6..8];
    if digits.len() >= 14 {
        let (h, mi, s) = (&digits[8..10], &digits[10..12], &digits[12..14]);
        if h == "00" && mi == "00" && s == "00" {
            Some(format!("{y}-{mo}-{d}"))
        } else {
            Some(format!("{y}-{mo}-{d} {h}:{mi}:{s}"))
        }
    } else {
        Some(format!("{y}-{mo}-{d}"))
    }
}

/// HL7 v2 `ORU^R01` 取数源（文件投递）。
pub struct Hl7Source {
    /// 输入文件路径
    pub path: PathBuf,
}

impl IntakeSource for Hl7Source {
    fn source_id(&self) -> &'static str {
        "hl7-oru"
    }

    fn fetch(&self) -> Result<FetchResult, IngestError> {
        let bytes = std::fs::read(&self.path).map_err(|e| {
            IngestError::ConfigMissing(format!("读取文件 {} 失败：{e}", self.path.display()))
        })?;
        let (text, encoding_name, had_errors) = decode_bytes(&bytes);
        if had_errors {
            return Err(IngestError::Malformed(format!(
                "文件 {} 按 {encoding_name} 解码出现非法字节序列，无法无损解码",
                self.path.display()
            )));
        }
        let report = parse_oru(&text).map_err(|e| match e {
            Hl7Error::MissingSegment(_) | Hl7Error::WrongMessageType(_) | Hl7Error::Malformed(_) => {
                IngestError::Malformed(format!("{}：{e}", self.path.display()))
            }
        })?;
        let mut meta = report.meta;
        meta.encoding = Some(encoding_name.to_string());
        Ok(FetchResult {
            form: report.form,
            meta,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一致性样例的 HL7 投递（与 fixtures/conformance_sample.hl7 同构）。
    const SAMPLE_HL7: &str = "MSH|^~\\&|示例镇卫生院|EXAMPLE_TOWN|区域平台|REGIONAL|20260312080000||ORU^R01|REQ-CONF-0001|P|2.5\rPID|1||RP-CONF-0001||示例患者^脱敏|||M\rOBR|1|RPT-CONF-0001||血清肌酐\rOBX|1|NM|血清肌酐||96|umol/L|||F|||||20260311000000\rOBX|2|NM|丙氨酸氨基转移酶||23|U/L|||F|||||20260311000000\r";

    #[test]
    fn parse_sample_maps_core_fields() {
        let report = parse_oru(SAMPLE_HL7).expect("样例应能解析");
        assert_eq!(report.form.request_id, "REQ-CONF-0001", "MSH-10 → request_id");
        assert_eq!(report.form.region_patient_ref.as_deref(), Some("RP-CONF-0001"));
        assert_eq!(report.form.source_org.as_deref(), Some("示例镇卫生院"));
        assert_eq!(report.form.lab_items.len(), 2);
        assert_eq!(report.form.lab_items[0].item_name.as_deref(), Some("血清肌酐"));
        assert_eq!(report.form.lab_items[0].value.as_deref(), Some("96"));
        assert_eq!(report.form.lab_items[0].unit.as_deref(), Some("umol/L"));
        assert_eq!(report.form.lab_items[0].report_no.as_deref(), Some("RPT-CONF-0001"));
        assert_eq!(report.form.lab_items[0].performed_at.as_deref(), Some("2026-03-11"));
        assert_eq!(report.duplicates, 0);
        // ORU^R01 不承载的字段 → 缺失口径（None，不填默认）
        assert!(report.form.diagnosis_name.is_none());
        assert!(report.form.received_at.is_none());
        assert!(report.form.invitation.invitation_reason.is_none());
    }

    #[test]
    fn missing_segments_are_identified_and_rejected() {
        // 缺 MSH
        let err = parse_oru("PID|1||RP-1\r").unwrap_err();
        assert!(matches!(err, Hl7Error::MissingSegment("MSH")));
        assert_eq!(err.code(), "E_HL7_MISSING_SEGMENT");
        assert!(err.to_string().contains("MSH"), "错误必须定位缺失段号：{err}");
        // 缺 PID
        let err = parse_oru("MSH|^~\\&|A|B|C|D|2026||ORU^R01|R1|P|2.5\rOBR|1|R1\r").unwrap_err();
        assert!(matches!(err, Hl7Error::MissingSegment("PID")));
        // 缺 OBR
        let err = parse_oru(
            "MSH|^~\\&|A|B|C|D|2026||ORU^R01|R1|P|2.5\rPID|1||RP-1\r",
        )
        .unwrap_err();
        assert!(matches!(err, Hl7Error::MissingSegment("OBR")));
        // 缺 OBX
        let err = parse_oru(
            "MSH|^~\\&|A|B|C|D|2026||ORU^R01|R1|P|2.5\rPID|1||RP-1\rOBR|1|R1\r",
        )
        .unwrap_err();
        assert!(matches!(err, Hl7Error::MissingSegment("OBX")));
        // 拒识即不返回半份数据：错误路径没有任何 form 产出
    }

    #[test]
    fn wrong_message_type_is_rejected() {
        let err = parse_oru("MSH|^~\\&|A|B|C|D|2026||ORM^O01|R1|P|2.5\r").unwrap_err();
        assert!(matches!(err, Hl7Error::WrongMessageType(_)));
        assert_eq!(err.code(), "E_HL7_WRONG_MESSAGE_TYPE");
    }

    #[test]
    fn unit_missing_is_marked_not_defaulted() {
        // OBX-6 单位缺省 → 不换算、标「单位缺失 · 待人工确认」，不按默认单位补齐
        let text = "MSH|^~\\&|示例镇卫生院|E|区域平台|R|20260312080000||ORU^R01|REQ-U-1|P|2.5\rPID|1||RP-U-1\rOBR|1|RPT-U-1\rOBX|1|NM|血清肌酐||96||||||||||20260311000000\r";
        let report = parse_oru(text).expect("应能解析");
        assert_eq!(report.form.lab_items[0].value.as_deref(), Some("96"));
        assert!(report.form.lab_items[0].unit.is_none(), "单位缺失不填默认");
        assert!(
            report.meta.notices.iter().any(|n| n.contains("单位缺失") && n.contains("待人工确认")),
            "必须标待人工确认：{:?}",
            report.meta.notices
        );
    }

    #[test]
    fn duplicate_delivery_is_deduped_and_counted() {
        // 同 (report_no, OBX 序号) 只取一份，后到的标记为重复并计数
        let text = "MSH|^~\\&|示例镇卫生院|E|区域平台|R|20260312080000||ORU^R01|REQ-D-1|P|2.5\rPID|1||RP-D-1\rOBR|1|RPT-D-1\rOBX|1|NM|血清肌酐||96|umol/L|||F|||||20260311000000\rOBX|1|NM|血清肌酐||96|umol/L|||F|||||20260311000000\rOBX|2|NM|谷丙转氨酶||23|U/L|||F|||||20260311000000\r";
        let report = parse_oru(text).expect("应能解析");
        assert_eq!(report.form.lab_items.len(), 2, "重复份不进受理单");
        assert_eq!(report.duplicates, 1);
        assert!(report.meta.notices.iter().any(|n| n.contains("重复投递")));
        assert_eq!(report.form.lab_items[0].item_name.as_deref(), Some("血清肌酐"));
        assert_eq!(report.form.lab_items[1].item_name.as_deref(), Some("谷丙转氨酶"));
    }

    #[test]
    fn private_segments_are_skipped_without_error() {
        // 私有段（Z 段）按段号跳过不报错
        let text = "MSH|^~\\&|示例镇卫生院|E|区域平台|R|20260312080000||ORU^R01|REQ-P-1|P|2.5\rPID|1||RP-P-1\rZPR|私有字段\rOBR|1|RPT-P-1\rOBX|1|NM|血清肌酐||96|umol/L|||F|||||20260311000000\rZRX|另一个私有段\r";
        let report = parse_oru(text).expect("私有段不应导致报错");
        assert_eq!(report.form.lab_items.len(), 1);
        assert!(report.meta.notices.iter().any(|n| n.contains("私有段")));
    }

    #[test]
    fn timestamp_normalization() {
        assert_eq!(normalize_timestamp("20260311000000").as_deref(), Some("2026-03-11"));
        assert_eq!(
            normalize_timestamp("20260311093000").as_deref(),
            Some("2026-03-11 09:30:00")
        );
        assert_eq!(normalize_timestamp("20260311").as_deref(), Some("2026-03-11"));
        assert_eq!(normalize_timestamp("").as_deref(), None);
        assert_eq!(normalize_timestamp("未知格式").as_deref(), Some("未知格式"));
    }

    #[test]
    fn observation_id_code_text_split() {
        // OBX-3 = code^text → item_code 取 code、item_name 取 text；纯名称 → code 缺失
        let text = "MSH|^~\\&|A|E|B|R|2026||ORU^R01|REQ-C-1|P|2.5\rPID|1||RP-C-1\rOBR|1|RPT-C-1\rOBX|1|NM|LAB-CREA-01^血清肌酐||96|umol/L|||F|||||20260311000000\r";
        let report = parse_oru(text).expect("应能解析");
        assert_eq!(report.form.lab_items[0].item_code.as_deref(), Some("LAB-CREA-01"));
        assert_eq!(report.form.lab_items[0].item_name.as_deref(), Some("血清肌酐"));
    }

    #[test]
    fn source_reads_fixture_file() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/conformance_sample.hl7");
        let src = Hl7Source {
            path: path.to_path_buf(),
        };
        let result = src.fetch().expect("HL7 夹具应能取数");
        assert_eq!(result.form.source_format, "hl7-oru");
        assert_eq!(result.form.request_id, "REQ-CONF-0001");
        assert_eq!(result.form.lab_items.len(), 2);
    }

    #[test]
    fn line_endings_cr_lf_crlf_all_supported() {
        // HL7 v2 惯例 \r；解析器同时接受 \n 与 \r\n
        let crlf = SAMPLE_HL7.replace("\r", "\r\n");
        let lf = SAMPLE_HL7.replace('\r', "\n");
        assert_eq!(parse_oru(&crlf).unwrap().form.lab_items.len(), 2);
        assert_eq!(parse_oru(&lf).unwrap().form.lab_items.len(), 2);
    }
}
