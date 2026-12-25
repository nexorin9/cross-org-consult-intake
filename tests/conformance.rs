//! 四路取数一致性框架（任务 7 就位；每接一路打开该路用例）。
//!
//! 纪律（round 根 `CLAUDE.md` 执行期硬约束 3 / `spec.md` §8）：
//! 数据库视图 / 文件投递 / 正式接口 / HL7 各取数形态**必须产出同一个内部
//! 结构 `IntakeForm`**——同一份样例走 N 路 → 逐字段比对，仅「来源标记字段」
//! 白名单允许不同，其余字段必须严格相等。
//!
//! 当前已接入两路（文件投递 xlsx / csv）；REST（任务 20）、SQL 视图（任务 9）、
//! HL7（任务 24）落地后在下方打开各自的 conformance 用例。

use consult_core::core::model::{IntakeForm, Invitation, InvitedPhysician, LabItem};
use consult_core::ingest::source::{CsvSource, IntakeSource, XlsxSource};

/// 「来源标记字段」白名单：这些字段允许各路不同，其余字段必须严格相等。
///
/// - `source_format` / `alias_resolution` / `unit_conversion_applied`：spec.md §8
///   明列的来源标记字段；附件来源字段随任务 36 的附件结构（att_id / 类型 / 来源）进入白名单；
/// - 检验项内的 `unit_split_applied` 同属来源标记（取数层加工痕迹：「值单位同格
///   拆分」是文件投递特有的来源行为，REST / SQL / HL7 字段天然分列无拆分可言），
///   见 [`LAB_ITEM_MARKER_FIELDS`]。
pub const SOURCE_MARKER_FIELDS: [&str; 3] = [
    "source_format",
    "alias_resolution",
    "unit_conversion_applied",
];

/// 检验项内的来源标记字段（白名单的逐字段部分；任务 24 四路比对落地时固化）。
pub const LAB_ITEM_MARKER_FIELDS: [&str; 1] = ["unit_split_applied"];

/// 逐字段比对（白名单字段除外）；失败信息指名道姓到字段。
pub fn assert_conformant(ctx: &str, actual: &IntakeForm, expected: &IntakeForm) {
    // 白名单护栏：比对前确认白名单内容未漂移（任务 7 步骤 4 的口径固化）
    assert_eq!(
        SOURCE_MARKER_FIELDS,
        ["source_format", "alias_resolution", "unit_conversion_applied"],
        "来源标记字段白名单必须与 spec.md §8 一致"
    );
    assert_eq!(
        LAB_ITEM_MARKER_FIELDS,
        ["unit_split_applied"],
        "检验项来源标记字段白名单（取数层加工痕迹）必须一致"
    );

    field(ctx, "request_id", &actual.request_id, &expected.request_id);
    field(
        ctx,
        "region_patient_ref",
        &actual.region_patient_ref,
        &expected.region_patient_ref,
    );
    field(ctx, "source_org", &actual.source_org, &expected.source_org);
    field(
        ctx,
        "received_at",
        &actual.received_at,
        &expected.received_at,
    );

    field(
        ctx,
        "invitation.invitation_reason",
        &actual.invitation.invitation_reason,
        &expected.invitation.invitation_reason,
    );
    field(
        ctx,
        "invitation.purpose",
        &actual.invitation.purpose,
        &expected.invitation.purpose,
    );
    field(
        ctx,
        "invitation.schedule",
        &actual.invitation.schedule,
        &expected.invitation.schedule,
    );
    field(
        ctx,
        "invitation.record_summary",
        &actual.invitation.record_summary,
        &expected.invitation.record_summary,
    );
    field(
        ctx,
        "invitation.invited_physician.name",
        &actual.invitation.invited_physician.name,
        &expected.invitation.invited_physician.name,
    );
    field(
        ctx,
        "invitation.invited_physician.specialty",
        &actual.invitation.invited_physician.specialty,
        &expected.invitation.invited_physician.specialty,
    );
    field(
        ctx,
        "invitation.invited_physician.title",
        &actual.invitation.invited_physician.title,
        &expected.invitation.invited_physician.title,
    );

    field(ctx, "decision", &actual.decision, &expected.decision);
    field(
        ctx,
        "return_reason",
        &actual.return_reason,
        &expected.return_reason,
    );
    field(
        ctx,
        "response_author",
        &actual.response_author,
        &expected.response_author,
    );
    field(ctx, "author_role", &actual.author_role, &expected.author_role);
    field(
        ctx,
        "signature_present",
        &actual.signature_present,
        &expected.signature_present,
    );
    field(
        ctx,
        "report_attached",
        &actual.report_attached,
        &expected.report_attached,
    );

    assert_eq!(
        actual.lab_items.len(),
        expected.lab_items.len(),
        "{ctx}: lab_items 条数不一致（{} vs {}）",
        actual.lab_items.len(),
        expected.lab_items.len()
    );
    for (i, (a, e)) in actual.lab_items.iter().zip(expected.lab_items.iter()).enumerate() {
        field(ctx, &format!("lab_items[{i}].item_name"), &a.item_name, &e.item_name);
        field(ctx, &format!("lab_items[{i}].item_code"), &a.item_code, &e.item_code);
        field(ctx, &format!("lab_items[{i}].value"), &a.value, &e.value);
        field(ctx, &format!("lab_items[{i}].unit"), &a.unit, &e.unit);
        field(ctx, &format!("lab_items[{i}].ref_range"), &a.ref_range, &e.ref_range);
        field(ctx, &format!("lab_items[{i}].org"), &a.org, &e.org);
        field(
            ctx,
            &format!("lab_items[{i}].performed_at"),
            &a.performed_at,
            &e.performed_at,
        );
        field(
            ctx,
            &format!("lab_items[{i}].report_no"),
            &a.report_no,
            &e.report_no,
        );
        // unit_split_applied 属来源标记字段（白名单）：文件投递的同格拆分痕迹
        // 与 REST / SQL / HL7 的天然分列（None）允许不同，不参与比对。
    }

    field(
        ctx,
        "diagnosis_name",
        &actual.diagnosis_name,
        &expected.diagnosis_name,
    );
    field(
        ctx,
        "diagnosis_code",
        &actual.diagnosis_code,
        &expected.diagnosis_code,
    );
    field(
        ctx,
        "agreement_present",
        &actual.agreement_present,
        &expected.agreement_present,
    );
    field(
        ctx,
        "realname_verified",
        &actual.realname_verified,
        &expected.realname_verified,
    );
    field(
        ctx,
        "informed_consent",
        &actual.informed_consent,
        &expected.informed_consent,
    );
    // 来源标记字段（source_format / alias_resolution / unit_conversion_applied）
    // 按白名单口径**允许不同**，不参与比对。
}

fn field<T: PartialEq + std::fmt::Debug>(ctx: &str, label: &str, actual: &T, expected: &T) {
    assert_eq!(
        actual, expected,
        "{ctx}: 字段 `{label}` 不一致（仅来源标记字段白名单允许不同）"
    );
}

/// 手写基线：`fixtures/basic_his_export.xlsx` 的逻辑内容（任务 1 竖切口径）。
fn xlsx_fixture_baseline() -> IntakeForm {
    IntakeForm {
        request_id: "REQ-SAMPLE-0001".to_string(),
        region_patient_ref: Some("RP-SAMPLE-0001".to_string()),
        source_org: Some("示例镇卫生院".to_string()),
        received_at: None, // 夹具无「收到时间」列 → 缺失不填零
        invitation: Invitation {
            invitation_reason: Some(
                "慢性肾脏病合并难治性高血压，需上级医院专科意见".to_string(),
            ),
            purpose: Some("评估是否需调整为血液透析通路并指导用药".to_string()),
            schedule: Some("2026-03-12 上午 09:30".to_string()),
            record_summary: Some(
                "患者男，62 岁，反复乏力 3 个月，血压最高 180/100 mmHg，肾功能指标持续异常，基层已启动转诊评估。"
                    .to_string(),
            ),
            invited_physician: InvitedPhysician {
                name: Some("示例医师甲".to_string()),
                specialty: Some("肾内科".to_string()),
                title: None, // 竖切的判定对象：技术职务任职资格缺失
            },
        },
        decision: None,
        return_reason: None,
        response_author: None,
        author_role: None,
        signature_present: None,
        report_attached: None,
        lab_items: vec![
            LabItem {
                item_name: Some("血清肌酐".to_string()),
                item_code: None,
                value: Some("96".to_string()),
                unit: Some("umol/L".to_string()),
                ref_range: None,
                org: Some("示例镇卫生院".to_string()),
                performed_at: Some("2026-03-11".to_string()),
                report_no: Some("SAMPLE-RPT-0001".to_string()),
                unit_split_applied: Some(true), // 「96 umol/L」同格拆分
            },
            LabItem {
                item_name: Some("丙氨酸氨基转移酶".to_string()),
                item_code: None,
                value: Some("23".to_string()),
                unit: Some("U/L".to_string()),
                ref_range: None,
                org: Some("示例镇卫生院".to_string()),
                performed_at: Some("2026-03-11".to_string()),
                report_no: Some("SAMPLE-RPT-0001".to_string()),
                unit_split_applied: Some(false), // 值与单位分列
            },
        ],
        diagnosis_name: Some("慢性肾脏病".to_string()),
        diagnosis_code: Some("N18.9".to_string()),
        agreement_present: None,
        realname_verified: None,
        informed_consent: None,
        source_format: "xlsx".to_string(),
        alias_resolution: vec![],
        unit_conversion_applied: vec![],
    }
}

fn fixture_path(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name)
}

#[test]
fn xlsx_adapter_matches_handwritten_baseline() {
    // 首路（xlsx）打开：夹具走 XlsxSource → 与手写基线逐字段相等
    let src = XlsxSource {
        path: fixture_path("basic_his_export.xlsx"),
    };
    let result = src.fetch().expect("xlsx 夹具应能取数");
    assert_conformant("xlsx-vs-baseline", &result.form, &xlsx_fixture_baseline());
    // 来源标记字段按白名单核对（此处应与基线一致，夹具就是 xlsx）
    assert_eq!(result.form.source_format, "xlsx");
    assert_eq!(result.meta.skipped_header_rows, vec![1, 2]);
}

#[test]
fn file_adapters_agree_on_same_logical_sample() {
    // 跨路一致性（文件两路）：同一逻辑样例分别走 xlsx 夹具与等价格 csv →
    // 产出同一 IntakeForm，逐字段相等（仅 source_format 等来源标记字段允许不同）
    let xlsx_out = XlsxSource {
        path: fixture_path("basic_his_export.xlsx"),
    }
    .fetch()
    .expect("xlsx 取数");

    // 由基线生成等价 csv（UTF-8）：item1 值单位同格、item2 分列——复刻夹具形态
    let baseline = xlsx_fixture_baseline();
    let csv_path = std::env::temp_dir().join("consult-conformance-same-sample.csv");
    let mut text = String::new();
    text.push_str("请求编号,区域患者主索引,来源机构,邀请事由,目的,时间安排,病历摘要,拟邀请医师,拟邀请医师专业,技术职务任职资格,检验项目,检验值,单位,提供机构,检查检验时间,报告号,诊断名称,诊断代码\n");
    text.push_str(&format!(
        "{},{},{},{},{},{},{},{},{},,血清肌酐,96 umol/L,,{},{},SAMPLE-RPT-0001,慢性肾脏病,N18.9\n",
        baseline.request_id,
        baseline.region_patient_ref.clone().unwrap(),
        baseline.source_org.clone().unwrap(),
        baseline.invitation.invitation_reason.clone().unwrap(),
        baseline.invitation.purpose.clone().unwrap(),
        baseline.invitation.schedule.clone().unwrap(),
        baseline.invitation.record_summary.clone().unwrap(),
        baseline.invitation.invited_physician.name.clone().unwrap(),
        baseline.invitation.invited_physician.specialty.clone().unwrap(),
        baseline.lab_items[0].org.clone().unwrap(),
        baseline.lab_items[0].performed_at.clone().unwrap(),
    ));
    text.push_str(&format!(
        ",,,,,,,,,,丙氨酸氨基转移酶,23,U/L,{},{},SAMPLE-RPT-0001,,\n",
        baseline.lab_items[1].org.clone().unwrap(),
        baseline.lab_items[1].performed_at.clone().unwrap(),
    ));
    std::fs::write(&csv_path, text.as_bytes()).expect("写等价 csv");

    let csv_out = CsvSource {
        path: csv_path.clone(),
    }
    .fetch()
    .expect("csv 取数");

    assert_conformant("xlsx-vs-csv（同一逻辑样例）", &csv_out.form, &xlsx_out.form);
    // 来源标记字段确实不同（白名单的意义所在）
    assert_ne!(csv_out.form.source_format, xlsx_out.form.source_format);
    assert!(csv_out.form.source_format.starts_with("csv-"));

    std::fs::remove_file(&csv_path).ok();
}

#[test]
fn both_file_adapters_report_missing_file_explicitly() {
    // 失败路径也一致：读不到 → 显式错误码，不返回空结构假装成功
    let missing = std::path::PathBuf::from("fixtures/no-such-file.xlsx");
    let err = XlsxSource { path: missing }.fetch().unwrap_err();
    assert_eq!(err.code(), "E_UNREACHABLE");
    let err = CsvSource {
        path: std::path::PathBuf::from("fixtures/no-such-file.csv"),
    }
    .fetch()
    .unwrap_err();
    assert_eq!(err.code(), "E_CONFIG_MISSING");
}

#[test]
fn trait_objects_are_interchangeable() {
    // 四路 adapter 共用同一 trait 对象接口（编排层按 dyn IntakeSource 调用）
    let sources: Vec<Box<dyn IntakeSource>> = vec![
        Box::new(XlsxSource {
            path: fixture_path("basic_his_export.xlsx"),
        }),
        Box::new(CsvSource {
            path: fixture_path("basic_his_export_gb18030.csv"),
        }),
    ];
    let mut forms = Vec::new();
    for s in &sources {
        forms.push(s.fetch().expect("两路夹具都应能取数").form);
    }
    assert_eq!(forms[0].request_id, "REQ-SAMPLE-0001");
    assert_eq!(forms[1].request_id, "REQ-SAMPLE-0002");
    // 两路样例的请求号不同（不同逻辑样例），但结构口径一致：
    // 缺失字段都是 None / 「缺失」口径，不填零
    assert_eq!(forms[1].lab_items.len(), 2);
}

// ---------------------------------------------------------------- 四路一致性（任务 24）
//
// 同一份逻辑样例分别走 A(REST 契约替身) / B(xlsx) / C(SQL 视图) / D(HL7 ORU^R01)
// → 产出同一 IntakeForm，逐字段相等（仅来源标记字段允许不同）。
//
// 样例口径：一致性样例取四路都能承载的信息内容（REQ-CONF-0001 / RP-CONF-0001 /
// 示例镇卫生院 / 两条检验项；邀请五要素、诊断、收到时间、准入三件套在四路中
// 均为缺失口径——ORU^R01 结构不承载这些，xlsx 列在值空、REST/SQL 为 null/空）。
// 更富形态（含诊断与五要素）由 basic 夹具在各自 adapter 回归中覆盖。

const CONF_DETAIL_BODY: &str = r#"{
  "request_id": "REQ-CONF-0001",
  "region_patient_ref": "RP-CONF-0001",
  "source_org": "示例镇卫生院",
  "received_at": null,
  "invitation": {"invitation_reason": null, "purpose": null, "schedule": null, "record_summary": null,
                 "invited_physician": {"name": null, "specialty": null, "title": null}},
  "decision": null, "return_reason": null, "response": null,
  "lab_items": [
    {"item_name": "血清肌酐", "item_code": null, "value": "96", "unit": "umol/L", "ref_range": null,
     "org": "示例镇卫生院", "performed_at": "2026-03-11", "report_no": "RPT-CONF-0001"},
    {"item_name": "丙氨酸氨基转移酶", "item_code": null, "value": "23", "unit": "U/L", "ref_range": null,
     "org": "示例镇卫生院", "performed_at": "2026-03-11", "report_no": "RPT-CONF-0001"}
  ],
  "diagnosis": null, "admission": null, "attachments": []
}"#;

/// REST 契约替身（只在 tests/；产品代码按真实 HTTP 协议出站）。
fn spawn_detail_stub(body: String) -> String {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定替身端口");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            loop {
                let mut h = String::new();
                match reader.read_line(&mut h) {
                    Ok(0) => break,
                    Ok(_) => {
                        if h.trim().is_empty() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    format!("http://127.0.0.1:{port}")
}

/// SQL 视图替身库：与一致性样例同内容的临时 SQLite（只读连接取数）。
fn temp_conformance_sqlite() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("consult-conformance-sql");
    std::fs::create_dir_all(&dir).ok();
    let path = dir.join("conf.db");
    if path.exists() {
        std::fs::remove_file(&path).ok();
    }
    let conn = rusqlite::Connection::open(&path).expect("建一致性 SQL 库");
    let columns = [
        "申请编号", "区域患者主索引", "来源机构", "邀请事由", "目的", "时间安排", "病历摘要",
        "拟邀请医师", "拟邀请医师专业", "技术职务任职资格", "检验项目", "检验值", "单位",
        "提供机构", "检查检验时间", "报告号", "诊断名称", "诊断代码",
    ];
    conn.execute_batch(&format!(
        "CREATE TABLE consult_requests_view ({})",
        columns
            .iter()
            .map(|c| format!("\"{c}\" TEXT"))
            .collect::<Vec<_>>()
            .join(", ")
    ))
    .expect("建视图测试表");
    let rows = [
        vec![
            "REQ-CONF-0001", "RP-CONF-0001", "示例镇卫生院", "", "", "", "", "", "", "",
            "血清肌酐", "96", "umol/L", "示例镇卫生院", "2026-03-11", "RPT-CONF-0001", "", "",
        ],
        vec![
            "", "", "", "", "", "", "", "", "", "",
            "丙氨酸氨基转移酶", "23", "U/L", "示例镇卫生院", "2026-03-11", "RPT-CONF-0001", "", "",
        ],
    ];
    for row in &rows {
        conn.execute(
            &format!(
                "INSERT INTO consult_requests_view VALUES ({})",
                row.iter().map(|_| "?").collect::<Vec<_>>().join(", ")
            ),
            rusqlite::params_from_iter(row.iter()),
        )
        .expect("插一致性行");
    }
    drop(conn);
    path
}

#[tokio::test]
async fn four_way_conformance_same_logical_sample() {
    use consult_core::ingest::hl7_oru::Hl7Source;
    use consult_core::ingest::local_view::{Dialect, LocalViewSource, SqliteViewDatabase};
    use consult_core::platform::client::{RegionalConsultClient, RegionalConsultConfig};

    // ---- A：区域平台 REST（契约替身，真实出站）----
    let base_url = spawn_detail_stub(CONF_DETAIL_BODY.to_string());
    let rest_client = RegionalConsultClient::new(RegionalConsultConfig {
        base_url,
        token: "conf-token".to_string(),
        timeout_secs: 10,
    });
    let rest_detail = rest_client
        .get_request("REQ-CONF-0001")
        .await
        .expect("REST 取数应成功");
    let a = rest_detail.to_intake_form();

    // ---- B：基层 HIS xlsx 投递 ----
    let b = XlsxSource {
        path: fixture_path("conformance_sample.xlsx"),
    }
    .fetch()
    .expect("xlsx 一致性样例应能取数")
    .form;

    // ---- C：本院只读 SQL 视图 ----
    let sql_path = temp_conformance_sqlite();
    let c = LocalViewSource::with_database(
        sql_path.to_str().unwrap(),
        "consult_requests_view",
        Dialect::Sqlite,
        "readonly_user",
        Box::new(
            SqliteViewDatabase::open_readonly(sql_path.to_str().unwrap())
                .expect("只读打开一致性 SQL 库"),
        ),
    )
    .fetch()
    .expect("SQL 视图取数应成功")
    .form;

    // ---- D：HL7 v2 ORU^R01 ----
    let d = Hl7Source {
        path: fixture_path("conformance_sample.hl7"),
    }
    .fetch()
    .expect("HL7 一致性样例应能取数")
    .form;

    // 四路来源标记各自正确
    assert_eq!(a.source_format, "regional-rest");
    assert_eq!(b.source_format, "xlsx");
    assert_eq!(c.source_format, "sql-view");
    assert_eq!(d.source_format, "hl7-oru");

    // 逐字段比对（仅来源标记字段允许不同）：6 个组合全过
    assert_conformant("A(rest)-B(xlsx)", &a, &b);
    assert_conformant("A(rest)-C(sql-view)", &a, &c);
    assert_conformant("A(rest)-D(hl7)", &a, &d);
    assert_conformant("B(xlsx)-C(sql-view)", &b, &c);
    assert_conformant("B(xlsx)-D(hl7)", &b, &d);
    assert_conformant("C(sql-view)-D(hl7)", &c, &d);

    std::fs::remove_file(&sql_path).ok();
}

#[test]
fn four_way_conformance_covers_missing_caliber_fields() {
    // 一致性样例的缺失口径在四路中一致（缺失不填零；ORU^R01 不承载的字段
    // 在 xlsx 侧同样是缺失——列在值空与缺键都是 None 口径）
    use consult_core::ingest::hl7_oru::Hl7Source;
    let d = Hl7Source {
        path: fixture_path("conformance_sample.hl7"),
    }
    .fetch()
    .unwrap()
    .form;
    let b = XlsxSource {
        path: fixture_path("conformance_sample.xlsx"),
    }
    .fetch()
    .unwrap()
    .form;
    for form in [&b, &d] {
        assert!(form.diagnosis_name.is_none());
        assert!(form.diagnosis_code.is_none());
        assert!(form.received_at.is_none());
        assert!(form.invitation.invitation_reason.is_none());
        assert!(form.invitation.invited_physician.title.is_none());
        assert!(form.agreement_present.is_none());
    }
}