#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""样本工厂（任务 18）：脱敏批量样本 + 压力集，脚本化、可重跑、断网降级。

## 纪律（与金标准严格隔离）

- **只构造输入侧数据**：本脚本不 import 规则表实现、不调用判定逻辑、
  **不产出 expected_verdict**——压力集不带答案（答案只存在于 tests/gold/，
  由人工标注产生）。
- **可重跑**：固定随机种子；xlsx 产物做确定性重写（固定时间戳 + 固定条目顺序），
  连续两次运行输出目录内容 sha256 完全一致（MANIFEST.sha256 可核对）。
- **断网降级**：外部模板 / 院内字典不可用时，直接用内置模板与字典继续生成，
  不中断、不静默跳过，并打印实际使用的模板清单。
- **不发起任何网络调用**：只读本地 fixtures/ 模板与 domain/ 字典（只读），
  离线环境可跑。

## 产出

| 目录 | 内容 | 规模 |
|---|---|---|
| `fixtures/batch/` | 脱敏批量样本（csv UTF-8 / GB18030 + xlsx），供演示种子与批量跑 | ≥30 份 |
| `tests/stress/stress_cases.json` | 压力集（IntakeForm 形状条目，带 tags，不带答案） | ≥200 条 |
| `tests/stress/files/` | 文件形态压力样本（缺列 / 超长 / 脏行 / 生僻字 / 多表头变体） | ≥12 份 |
| `tests/stress/MANIFEST.sha256` | 全部产物的 sha256 清单（幂等核对用） | — |

压力标签覆盖：dirty_value（脏值）/ missing_column（缺列或缺字段）/ rare_char（生僻字）/
overlong（超长字段）/ out_of_dict_item（字典外检验项）/ same_name_diff（同名不同项）。
"""

from __future__ import annotations

import csv
import hashlib
import io
import json
import random
import sys
import zipfile
from datetime import datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent          # cross-org-consult-intake/
FIXTURES = ROOT / "fixtures"
BATCH = FIXTURES / "batch"
STRESS = ROOT / "tests" / "stress"
STRESS_FILES = STRESS / "files"
DOMAIN_DIR = ROOT.parent / "domain"                      # round 根 junction（只读）
DICT_FILE = DOMAIN_DIR / "dictionaries" / "医保编码规则_ICD与药品.md"

SEED = 20261220
rng = random.Random(SEED)

# ---------------------------------------------------------------- 内置模板与字典（断网降级的落点）

# 院内检验项目字典（替身）——正式版由任务 25–28 的配置加载落地；
# 压力集的「字典外」判定以本池为参照。
LAB_DICT = [
    ("血清肌酐", "LAB-CREA-01", "umol/L", "44-133"),
    ("谷丙转氨酶", "LAB-ALT-01", "U/L", "0-40"),
    ("谷草转氨酶", "LAB-AST-01", "U/L", "0-40"),
    ("肌酸激酶", "LAB-CK-01", "U/L", "0-200"),
    ("空腹血糖", "LAB-GLU-01", "mmol/L", "3.9-6.1"),
    ("糖化血红蛋白", "LAB-HBA1C-01", "%", "4.0-6.0"),
    ("低密度脂蛋白胆固醇", "LAB-LDL-01", "mmol/L", "0-3.4"),
    ("尿酸", "LAB-UA-01", "umol/L", "155-357"),
    ("促甲状腺激素", "LAB-TSH-01", "mIU/L", "0.27-4.2"),
]
OUT_OF_DICT_ITEMS = [
    ("自创检验项目XYZ-1", "XYZ-01"),
    ("某某联合测定项A", "ULA-01"),
    ("临时加测项目9", "TMP-09"),
    ("外院自定义项K", "CUST-K"),
    ("研究性指标R-77", "RSR-77"),
    ("非标项目Z-3", "NZ-03"),
]
RARE_CHARS = ["乜", "隗", "龘", "𰻝", "㐅", "淼", "赟", "嚞"]
ORG_POOL = [
    "示例镇卫生院", "示例县隗家镇卫生院", "示例街道社区卫生服务中心",
    "示例县第二人民医院", "示例矿区医院", "示例草原卫生院",
]
PHYS_POOL = [
    ("示例医师甲", "肾内科", "副主任医师"), ("示例乜医师", "心血管内科", "主任医师"),
    ("示例医师丙", "呼吸内科", "主治医师"), ("示例医师丁", "内分泌科", "副主任医师"),
    ("示例龘医师", "消化内科", "副主任医师"), ("示例隗医师", "神经内科", "主治医师"),
]
DIAG_POOL = [
    ("慢性肾脏病", "N18.9"), ("冠状动脉粥样硬化性心脏病", "I25.1"),
    ("2型糖尿病", "E11.9"), ("高血压心脏病", "I11.0"),
    ("肺炎", "J18.9"), ("胃食管反流病", "K21.9"),
    ("骨质疏松", "M81.90"), ("缺铁性贫血", "D50.9"),
]
REASONS = [
    "慢性肾脏病合并难治性高血压，需上级医院专科意见",
    "胸闷伴活动后气促 3 个月，需上级专科评估",
    "血糖控制不佳伴视物模糊，需内分泌专科指导",
    "反复咳痰带血 2 周，需上级医院进一步鉴别",
    "老年患者多病共存用药调整，需专科会诊意见",
]
PURPOSES = [
    "评估是否需调整为血液透析通路并指导用药",
    "评估是否需调整抗凝方案",
    "明确诊断并指导下一步治疗",
    "评估手术可行性",
]
SUMMARIES = [
    "患者男，62 岁，反复乏力 3 个月，血压最高 180/100 mmHg，肾功能指标持续异常，基层已启动转诊评估。",
    "患者女，71 岁，反复胸闷 3 个月，活动后加重，含生僻字回归样例。",
    "患者男，58 岁，多饮多尿加重 2 周，空腹血糖波动于 11-14 mmol/L。",
    "患者女，66 岁，咳嗽咳痰伴低热 1 周，抗感染治疗疗效不佳。",
]
SCHEDULES = ["2026-03-12 上午 09:30", "2026-03-13 下午 14:00", "2026-03-16 上午 10:00"]
RECEIVED = ["2026-03-12 08:00", "2026-03-12 08:40", "2026-03-13 09:10"]

CSV_HEADERS = [
    "请求编号", "区域患者主索引", "来源机构", "收到时间", "邀请事由", "目的",
    "时间安排", "病历摘要", "拟邀请医师", "拟邀请医师专业", "任职资格",
    "检验项目", "检验编码", "检验值", "单位", "参考区间", "提供机构",
    "检查检验时间", "报告号", "诊断名称", "诊断代码", "备注",
]

TEMPLATES_USED: list[str] = []


def note_template(name: str) -> None:
    if name not in TEMPLATES_USED:
        TEMPLATES_USED.append(name)


# ---------------------------------------------------------------- 本地模板与字典读取（断网降级）

def load_local_templates() -> None:
    """只读本地 fixtures 模板与 domain 字典；任一不可用 → 内置模板兜底并打印。"""
    xlsx_tpl = FIXTURES / "basic_his_export.xlsx"
    csv_tpl = FIXTURES / "basic_his_export_gb18030.csv"
    try:
        from openpyxl import load_workbook

        wb = load_workbook(xlsx_tpl, read_only=True)
        ws = wb.active
        rows = list(ws.iter_rows(min_row=3, max_row=3, values_only=True))
        wb.close()
        if rows and any(rows[0]):
            note_template(f"fixtures/basic_his_export.xlsx 表头模板（{sum(1 for c in rows[0] if c)} 列）")
        else:
            raise ValueError("模板表头为空")
    except Exception as e:  # 降级：不中断、不静默
        note_template(f"内置表头模板（fixtures xlsx 模板不可用：{type(e).__name__}）")
    try:
        raw = csv_tpl.read_bytes()
        note_template(f"fixtures/basic_his_export_gb18030.csv 编码模板（{len(raw)} 字节 GB18030）")
    except Exception as e:
        note_template(f"内置 csv 模板（fixtures csv 模板不可用：{type(e).__name__}）")
    try:
        text = DICT_FILE.read_text(encoding="utf-8")
        note_template(f"domain/dictionaries/医保编码规则_ICD与药品.md（{len(text)} 字，ICD-10 结构参照）")
    except Exception as e:
        note_template(f"内置诊断编码池（domain 字典不可用：{type(e).__name__}）")


# ---------------------------------------------------------------- 确定性 xlsx 写出

FIXED_DT = (1980, 1, 1, 0, 0, 0)


def deterministic_xlsx_bytes(wb) -> bytes:
    """openpyxl 保存后做确定性重写：固定条目顺序 + 固定时间戳 + 固定压缩参数。

    openpyxl 保存时会把 docProps/core.xml 的 dcterms:modified 刷成当前时间
    （无视属性设置），故重写时一并替换为固定值——否则产物跨运行不稳定。
    """
    import re

    buf = io.BytesIO()
    wb.save(buf)
    raw = buf.getvalue()
    fixed_modified = re.compile(
        rb"(<dcterms:modified[^>]*>)[^<]*(</dcterms:modified>)"
    )
    out = io.BytesIO()
    with zipfile.ZipFile(io.BytesIO(raw)) as src, zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as dst:
        for name in sorted(src.namelist()):
            data = src.read(name)
            if name == "docProps/core.xml":
                data = fixed_modified.sub(rb"\g<1>1980-01-01T00:00:00Z\g<2>", data)
            info = zipfile.ZipInfo(name, date_time=FIXED_DT)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o600 << 16
            dst.writestr(info, data)
    return out.getvalue()


# ---------------------------------------------------------------- 批量样本（fixtures/batch/，≥30 份）

def make_sample_rows(i: int, encoding: str) -> tuple[list[list[str]], list[str]]:
    """生成一份批量样本：返回（行数据, 标签）。i 为样本序号（1-based）。"""
    org = ORG_POOL[i % len(ORG_POOL)]
    phys = PHYS_POOL[i % len(PHYS_POOL)]
    diag = DIAG_POOL[i % len(DIAG_POOL)]
    reason = REASONS[i % len(REASONS)]
    purpose = PURPOSES[i % len(PURPOSES)]
    summary = SUMMARIES[i % len(SUMMARIES)]
    schedule = SCHEDULES[i % len(SCHEDULES)]
    received = RECEIVED[i % len(RECEIVED)]
    req = f"REQ-BATCH-{i:04d}"
    rpt = f"SAMPLE-RPT-{i:04d}"
    when = "2026-03-11"

    rows: list[list[str]] = []
    tags: list[str] = []
    # 1–3 条字典内检验项
    n_items = 1 + (i % 3)
    for k in range(n_items):
        name, code, unit, ref = LAB_DICT[(i + k) % len(LAB_DICT)]
        value = str(rng.randint(1, 400))
        rows.append([
            req if k == 0 else "", "", org if k == 0 else "", received if k == 0 else "",
            reason if k == 0 else "", purpose if k == 0 else "", schedule if k == 0 else "",
            summary if k == 0 else "", phys[0] if k == 0 else "", phys[1] if k == 0 else "",
            phys[2] if k == 0 else "", name, code, value, unit, ref, org, when, rpt,
            diag[0] if k == 0 else "", diag[1] if k == 0 else "",
            f"批量样本 {i:04d}（{encoding}）",
        ])
    if i % 7 == 0:
        tags.append("rare_char_org")
    return rows, tags


def write_batch_samples() -> list[Path]:
    BATCH.mkdir(parents=True, exist_ok=True)
    made: list[Path] = []
    # 20 份 csv（10 UTF-8 + 10 GB18030，交替）
    for i in range(1, 21):
        encoding = "UTF-8" if i % 2 else "GB18030"
        rows, _ = make_sample_rows(i, encoding)
        path = BATCH / f"batch_{i:04d}.csv"
        buf = io.StringIO()
        writer = csv.writer(buf, lineterminator="\r\n")
        writer.writerow(CSV_HEADERS)
        writer.writerows(rows)
        codec = "utf-8" if encoding == "UTF-8" else "gb18030"
        path.write_bytes(buf.getvalue().encode(codec))
        made.append(path)
    # 10 份 xlsx（确定性重写）
    try:
        from openpyxl import Workbook

        for i in range(21, 31):
            rows, _ = make_sample_rows(i, "UTF-8")
            wb = Workbook()
            ws = wb.active
            ws.title = "会诊申请"
            # 固定文档属性时间（确定性的一部分）
            wb.properties.created = datetime(1980, 1, 1)
            wb.properties.modified = datetime(1980, 1, 1)
            ws.append(CSV_HEADERS)
            for row in rows:
                ws.append(row)
            path = BATCH / f"batch_{i:04d}.xlsx"
            path.write_bytes(deterministic_xlsx_bytes(wb))
            made.append(path)
        note_template("openpyxl（批量 xlsx 写出）")
    except Exception as e:
        # 降级：xlsx 不可用 → 用 csv 补足数量（不静默跳过）
        print(f"[samples] openpyxl 不可用（{e}），批量 xlsx 降级为 csv 补齐", file=sys.stderr)
        for i in range(21, 31):
            rows, _ = make_sample_rows(i, "UTF-8")
            path = BATCH / f"batch_{i:04d}.csv"
            buf = io.StringIO()
            writer = csv.writer(buf, lineterminator="\r\n")
            writer.writerow(CSV_HEADERS)
            writer.writerows(rows)
            path.write_bytes(buf.getvalue().encode("utf-8"))
            made.append(path)
        note_template("内置 csv 兜底（xlsx 写出不可用）")
    return made


# ---------------------------------------------------------------- 压力集（tests/stress/，≥200 条）

def base_input(i: int) -> dict:
    org = ORG_POOL[i % len(ORG_POOL)]
    phys = PHYS_POOL[i % len(PHYS_POOL)]
    diag = DIAG_POOL[i % len(DIAG_POOL)]
    name, code, unit, ref = LAB_DICT[i % len(LAB_DICT)]
    return {
        "request_id": f"REQ-STRESS-{i:04d}",
        "region_patient_ref": f"RP-STRESS-{i:04d}",
        "source_org": org,
        "received_at": RECEIVED[i % len(RECEIVED)],
        "invitation": {
            "invitation_reason": REASONS[i % len(REASONS)],
            "purpose": PURPOSES[i % len(PURPOSES)],
            "schedule": SCHEDULES[i % len(SCHEDULES)],
            "record_summary": SUMMARIES[i % len(SUMMARIES)],
            "invited_physician": {"name": phys[0], "specialty": phys[1], "title": phys[2]},
        },
        "decision": None,
        "return_reason": None,
        "response_author": None,
        "author_role": None,
        "signature_present": None,
        "report_attached": None,
        "lab_items": [
            {
                "item_name": name, "item_code": code, "value": "96", "unit": unit,
                "ref_range": ref, "org": org, "performed_at": "2026-03-11",
                "report_no": f"SAMPLE-RPT-{i:04d}", "unit_split_applied": True,
            }
        ],
        "diagnosis_name": diag[0],
        "diagnosis_code": diag[1],
        "agreement_present": True,
        "realname_verified": True,
        "informed_consent": True,
        "source_format": "stress",
        "alias_resolution": [],
        "unit_conversion_applied": [],
    }


def apply_stress(inp: dict, tag: str, i: int) -> None:
    """按标签对输入做压力变形（只动输入侧，不产出任何期望答案）。"""
    if tag == "dirty_value":
        variants = [
            lambda x: x["invitation"].update({"purpose": "   "}),
            lambda x: x["invitation"]["invited_physician"].update({"title": ""}),
            lambda x: x["lab_items"][0].update({"value": "ＮＡＮ"}),
            lambda x: x.update({"received_at": "2026-13-45 99:99"}),
            lambda x: x["lab_items"][0].update({"unit": "？？"}),
            lambda x: x["invitation"].update({"schedule": None}),
        ]
        variants[i % len(variants)](inp)
    elif tag == "rare_char":
        ch = RARE_CHARS[i % len(RARE_CHARS)]
        inp["source_org"] = f"示例{ch}家镇{ch}卫生院"
        inp["invitation"]["invited_physician"]["name"] = f"示例{ch}医师"
        inp["lab_items"][0]["org"] = f"示例{ch}卫生院"
    elif tag == "overlong":
        inp["invitation"]["record_summary"] = ("患者反复胸闷气促，基层处理效果不佳，" * 40)[:600]
        inp["lab_items"][0]["item_name"] = ("超长检验项目名称测试" * 12)[:120]
    elif tag == "out_of_dict_item":
        name, code = OUT_OF_DICT_ITEMS[i % len(OUT_OF_DICT_ITEMS)]
        inp["lab_items"][0]["item_name"] = name
        inp["lab_items"][0]["item_code"] = code
        inp["lab_items"][0]["unit"] = rng.choice(["", "??", "自定义单位"])
    elif tag == "same_name_diff":
        n1, c1, u1, r1 = LAB_DICT[i % len(LAB_DICT)]
        n2, c2 = LAB_DICT[(i + 3) % len(LAB_DICT)][0], LAB_DICT[(i + 3) % len(LAB_DICT)][1]
        inp["lab_items"] = [
            {
                "item_name": n1, "item_code": c1, "value": "96", "unit": u1,
                "ref_range": r1, "org": inp["source_org"], "performed_at": "2026-03-11",
                "report_no": f"SAMPLE-RPT-{i:04d}", "unit_split_applied": True,
            },
            {
                "item_name": n1, "item_code": c2, "value": "23", "unit": "U/L",
                "ref_range": "0-40", "org": inp["source_org"], "performed_at": "2026-03-11",
                "report_no": f"SAMPLE-RPT-{i:04d}", "unit_split_applied": True,
            },
        ]
    elif tag == "missing_column":
        # JSON 形态的「缺列」= 标量字段整体缺失（null），检验列数与表头不符的语义
        inp["invitation"]["purpose"] = None
        inp["diagnosis_code"] = None
        if i % 2:
            inp["lab_items"] = []


TAG_PLAN = (
    [("dirty_value", 40), ("rare_char", 20), ("overlong", 20),
     ("out_of_dict_item", 40), ("same_name_diff", 40), ("missing_column", 40)]
)


def write_stress_cases() -> list[dict]:
    STRESS.mkdir(parents=True, exist_ok=True)
    cases: list[dict] = []
    idx = 1
    for tag, count in TAG_PLAN:
        for _ in range(count):
            inp = base_input(idx)
            apply_stress(inp, tag, idx)
            cases.append({
                "case_id": f"STRESS-{idx:04d}",
                "tags": [tag],
                "input": inp,
                "note": f"压力点：{tag}（不带期望答案）",
            })
            idx += 1
    # 打乱顺序（固定种子）避免按标签聚簇掩盖交叉退化
    rng.shuffle(cases)
    for n, c in enumerate(cases, start=1):
        c["case_id"] = f"STRESS-{n:04d}"
    (STRESS / "stress_cases.json").write_text(
        json.dumps({"stress_version": "1.0", "seed": SEED, "case_count": len(cases), "cases": cases},
                   ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
    )
    note_template("内置压力模板集（LAB_DICT / ORG_POOL / RARE_CHARS / 诊断编码池）")
    return cases


def write_stress_files() -> list[dict]:
    """文件形态压力样本：缺列 / 超长 / 脏行 / 生僻字 / 多表头变体（≥12 份）。"""
    STRESS_FILES.mkdir(parents=True, exist_ok=True)
    manifest: list[dict] = []

    def write_csv(name: str, headers: list[str], rows: list[list[str]], encoding: str) -> None:
        buf = io.StringIO()
        writer = csv.writer(buf, lineterminator="\r\n")
        writer.writerow(headers)
        writer.writerows(rows)
        (STRESS_FILES / name).write_bytes(buf.getvalue().encode(encoding))
        manifest.append({"file": f"files/{name}", "encoding": encoding})

    # F001–F003：缺列（分别缺 提供机构 / 报告号 / 任职资格）
    for j, drop in enumerate(["提供机构", "报告号", "任职资格"]):
        headers = [h for h in CSV_HEADERS if h != drop]
        row = ["REQ-STRESSF-0001", "RP-STRESSF-0001", "示例镇卫生院", "2026-03-12 08:00",
               "会诊事由", "会诊目的", "2026-03-13 上午", "病历摘要", "示例医师甲", "肾内科",
               "副主任医师", "血清肌酐", "LAB-CREA-01", "96", "umol/L", "44-133",
               "示例镇卫生院", "2026-03-11", "SAMPLE-RPT-0001", "慢性肾脏病", "N18.9", "缺列压力"]
        row = [v for h, v in zip(CSV_HEADERS, row) if h != drop]
        write_csv(f"stress_missing_{j+1:03d}.csv", headers, [row], "utf-8")

    # F004–F006：超长字段（摘要 800 字 / 项目名 200 字 / 机构名 120 字）
    long_rows = [
        ["请求编号", "区域患者主索引", "来源机构", "收到时间", "邀请事由", "目的", "时间安排",
         "病历摘要", "拟邀请医师", "拟邀请医师专业", "任职资格", "检验项目", "检验编码",
         "检验值", "单位", "参考区间", "提供机构", "检查检验时间", "报告号", "诊断名称", "诊断代码", "备注"],
    ]
    summary_long = ("患者病情复杂，基层多次处理效果不佳，" * 80)[:800]
    write_csv("stress_overlong_summary.csv", long_rows[0],
              [["REQ-STRESSF-0004", "RP-STRESSF-0004", "示例镇卫生院", "2026-03-12 08:00",
                "事由", "目的", "时间", summary_long, "示例医师甲", "肾内科", "副主任医师",
                "血清肌酐", "LAB-CREA-01", "96", "umol/L", "44-133", "示例镇卫生院",
                "2026-03-11", "SAMPLE-RPT-0004", "慢性肾脏病", "N18.9", "超长摘要压力"]], "utf-8")
    write_csv("stress_overlong_item.csv", long_rows[0],
              [["REQ-STRESSF-0005", "RP-STRESSF-0005", "示例镇卫生院", "2026-03-12 08:00",
                "事由", "目的", "时间", "摘要", "示例医师甲", "肾内科", "副主任医师",
                "超长检验项目名称" * 25, "LAB-OVER-01", "96", "umol/L", "44-133",
                "示例镇卫生院", "2026-03-11", "SAMPLE-RPT-0005", "慢性肾脏病", "N18.9", "超长项目名压力"]], "utf-8")
    write_csv("stress_overlong_org.csv", long_rows[0],
              [["REQ-STRESSF-0006", "RP-STRESSF-0006", "示例超长机构名称" * 15, "2026-03-12 08:00",
                "事由", "目的", "时间", "摘要", "示例医师甲", "肾内科", "副主任医师",
                "血清肌酐", "LAB-CREA-01", "96", "umol/L", "44-133", "示例超长机构名称" * 15,
                "2026-03-11", "SAMPLE-RPT-0006", "慢性肾脏病", "N18.9", "超长机构名压力"]], "utf-8")

    # F007–F009：脏行（空值行 / 列数不符行 / 全空行混排）
    dirty = [
        ["REQ-STRESSF-0007", "RP-STRESSF-0007", "示例镇卫生院", "2026-03-12 08:00",
         "事由", "目的", "时间", "摘要", "示例医师甲", "肾内科", "副主任医师",
         "血清肌酐", "LAB-CREA-01", "96", "umol/L", "44-133", "示例镇卫生院",
         "2026-03-11", "SAMPLE-RPT-0007", "慢性肾脏病", "N18.9", ""],
        ["", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", ""],
        ["REQ-STRESSF-0007", "RP-STRESSF-0007", "示例镇卫生院"],
        ["REQ-STRESSF-0007", "RP-STRESSF-0007", "示例镇卫生院", "2026-03-12 08:00",
         "事由", "目的", "时间", "摘要", "示例医师甲", "肾内科", "副主任医师",
         "谷丙转氨酶", "LAB-ALT-01", "23", "U/L", "0-40", "示例镇卫生院",
         "2026-03-11", "SAMPLE-RPT-0007", "慢性肾脏病", "N18.9", "脏行压力"],
    ]
    write_csv("stress_dirty_rows.csv", CSV_HEADERS, dirty, "utf-8")
    write_csv("stress_dirty_rows_gb.csv", CSV_HEADERS, dirty, "gb18030")

    # F010–F012：生僻字（GB18030 四字节字符 + 姓名机构生僻字）
    rare_rows = [
        ["REQ-STRESSF-0010", "RP-STRESSF-0010", f"示例{RARE_CHARS[0]}家镇卫生院", "2026-03-12 08:00",
         "事由", "目的", "时间", f"含生僻字{RARE_CHARS[2]}{RARE_CHARS[3]}的病历摘要",
         f"示例{RARE_CHARS[0]}医师", "肾内科", "副主任医师",
         "血清肌酐", "LAB-CREA-01", "96", "umol/L", "44-133", f"示例{RARE_CHARS[0]}家镇卫生院",
         "2026-03-11", "SAMPLE-RPT-0010", "慢性肾脏病", "N18.9", "生僻字压力"],
    ]
    write_csv("stress_rare_char.csv", CSV_HEADERS, rare_rows, "gb18030")
    write_csv("stress_rare_char_utf8.csv", CSV_HEADERS, rare_rows, "utf-8")
    # 分号分隔变体（分隔符探测压力）
    semi_headers = CSV_HEADERS
    semi_row = rare_rows[0]
    path = STRESS_FILES / "stress_semicolon.csv"
    buf = io.StringIO()
    writer = csv.writer(buf, lineterminator="\r\n", delimiter=";")
    writer.writerow(semi_headers)
    writer.writerow(semi_row)
    path.write_bytes(buf.getvalue().encode("utf-8"))
    manifest.append({"file": "files/stress_semicolon.csv", "encoding": "UTF-8"})

    # 多表头 xlsx 变体（标题行 + 分组行 + 表头行）
    try:
        from openpyxl import Workbook

        wb = Workbook()
        ws = wb.active
        ws.title = "压力"
        wb.properties.created = datetime(1980, 1, 1)
        wb.properties.modified = datetime(1980, 1, 1)
        ws.append([f"机构外（远程）会诊申请单 · 压力样本"] + [""] * 21)
        ws.append(["申请信息"] + [""] * 10 + ["检验信息"] + [""] * 5 + ["诊断信息", ""])
        ws.append(CSV_HEADERS)
        ws.append(rare_rows[0])
        (STRESS_FILES / "stress_multiheader.xlsx").write_bytes(deterministic_xlsx_bytes(wb))
        manifest.append({"file": "files/stress_multiheader.xlsx", "encoding": "UTF-8"})
        note_template("openpyxl（压力 xlsx 变体）")
    except Exception as e:
        print(f"[samples] openpyxl 不可用（{e}），压力 xlsx 变体降级跳过并记录", file=sys.stderr)
        manifest.append({"file": "files/stress_multiheader.xlsx", "encoding": "SKIPPED",
                         "reason": f"openpyxl 不可用：{e}"})
        note_template("内置压力模板（xlsx 变体不可用）")

    (STRESS / "files_manifest.json").write_text(
        json.dumps({"files": manifest}, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return manifest


# ---------------------------------------------------------------- MANIFEST 与自检

def sha256_of(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def write_manifest(batch: list[Path], cases: list[dict], files: list[dict]) -> None:
    entries = []
    for p in sorted(batch):
        entries.append({"path": str(p.relative_to(ROOT)).replace("\\", "/"), "sha256": sha256_of(p)})
    for p in sorted(STRESS_FILES.iterdir()):
        entries.append({"path": str(p.relative_to(ROOT)).replace("\\", "/"), "sha256": sha256_of(p)})
    entries.append({"path": "tests/stress/stress_cases.json", "sha256": sha256_of(STRESS / "stress_cases.json")})
    entries.append({"path": "tests/stress/files_manifest.json", "sha256": sha256_of(STRESS / "files_manifest.json")})
    (STRESS / "MANIFEST.sha256").write_text(
        json.dumps({"seed": SEED, "entries": entries}, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8")


def self_check(cases: list[dict], batch: list[Path], files: list[dict]) -> None:
    assert len(batch) >= 30, f"批量样本必须 ≥30 份，当前 {len(batch)}"
    assert len(cases) >= 200, f"压力集必须 ≥200 条，当前 {len(cases)}"
    assert len(files) >= 12, f"文件形态压力样本必须 ≥12 份，当前 {len(files)}"
    # 标签覆盖
    from collections import Counter
    tags = Counter(t for c in cases for t in c["tags"])
    for required in ["dirty_value", "rare_char", "overlong", "out_of_dict_item", "same_name_diff", "missing_column"]:
        assert tags[required] >= 20, f"标签 {required} 覆盖不足：{tags[required]}"
    # 压力集不带答案
    for c in cases:
        assert "expected_verdict" not in c and "expected_basis" not in c, \
            f"{c['case_id']} 不得携带期望答案（答案只在 tests/gold/）"
    # 批量样本可回读（csv 编码无损）
    for p in batch:
        if p.suffix == ".csv":
            raw = p.read_bytes()
            enc = "utf-8-sig" if raw.startswith(b"\xef\xbb\xbf") else "utf-8"
            try:
                text = raw.decode(enc)
            except UnicodeDecodeError:
                text = raw.decode("gb18030")
                enc = "gb18030"
            assert "\ufffd" not in text, f"{p.name} 解码出现替换符"
            note_template(f"批量样本回读校验（{p.name}，{enc}）")


def main() -> int:
    load_local_templates()
    batch = write_batch_samples()
    cases = write_stress_cases()
    files = write_stress_files()
    self_check(cases, batch, files)
    write_manifest(batch, cases, files)
    print(f"[samples] 批量样本 {len(batch)} 份 → fixtures/batch/")
    print(f"[samples] 压力集 {len(cases)} 条 → tests/stress/stress_cases.json")
    print(f"[samples] 文件形态压力样本 {len(files)} 份 → tests/stress/files/")
    print("[samples] 实际使用的模板清单（断网降级透明打印）：")
    for t in TEMPLATES_USED:
        print(f"  - {t}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())