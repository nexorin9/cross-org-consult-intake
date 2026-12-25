#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""生成真实形态的取数样例（可重跑，输出一致）。

两种现场形态：

1. ``fixtures/basic_his_export.xlsx``
   基层 HIS 导出的会诊申请单：**多表头**（标题行 + 分组行 + 真实表头行）、
   **纵向合并单元格**（单值列压住多行）、检验项每行一条、末尾混着**空值脏行**。
   其中「技术职务任职资格」一列留空 —— 这是竖切要跑出来的第一条带依据的缺项。

2. ``fixtures/basic_his_export_gb18030.csv``
   基层导出的明细 csv，**GB18030 编码**，姓名与机构名里带生僻字（乜 / 隗），
   备注里另放一个四字节 GB18030 字符，用于回归「解码不出现替换符」。

3. ``fixtures/conformance_sample.xlsx`` + ``fixtures/conformance_sample.hl7``（任务 24）
   四路取数一致性样例的 xlsx 与 HL7 v2 ``ORU^R01`` 两种形态：**同一逻辑内容**
   （REQ-CONF-0001 / RP-CONF-0001 / 示例镇卫生院 / 两条检验项 / 五要素与诊断与
   收到时间均缺失——ORU^R01 结构不承载邀请五要素与诊断，一致性比对以四路都能
   承载的信息内容为样例； richer 形态由 basic 夹具各自回归覆盖）。
   xlsx 做确定性重写（openpyxl 保存时会刷新 dcterms:modified，必须固定），
   重复跑输出字节一致。

脚本不发起任何网络调用，重复跑输出字节一致。
"""

from __future__ import annotations

import csv
import io
import os
import re
import zipfile
from pathlib import Path
from datetime import datetime

from openpyxl import Workbook
from openpyxl.styles import Alignment, Font

ROOT = Path(__file__).resolve().parent.parent
FIXTURES = ROOT / "fixtures"

XLSX_HEADERS = [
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
]

# 单值列（纵向合并压住 4~6 行）；检验列每行一条
SCALAR_COLS = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 17, 18]

ROW4 = {
    1: "REQ-SAMPLE-0001",
    2: "RP-SAMPLE-0001",
    3: "示例镇卫生院",
    4: "慢性肾脏病合并难治性高血压，需上级医院专科意见",
    5: "评估是否需调整为血液透析通路并指导用药",
    6: "2026-03-12 上午 09:30",
    7: "患者男，62 岁，反复乏力 3 个月，血压最高 180/100 mmHg，肾功能指标持续异常，基层已启动转诊评估。",
    8: "示例医师甲",
    9: "肾内科",
    10: None,  # 技术职务任职资格留空 —— 竖切的判定对象
    11: "血清肌酐",
    12: "96 umol/L",  # 值与单位同格，取数层需拆分
    13: None,
    14: "示例镇卫生院",
    15: "2026-03-11",
    16: "SAMPLE-RPT-0001",
    17: "慢性肾脏病",
    18: "N18.9",
}

ROW5 = {
    11: "丙氨酸氨基转移酶",
    12: "23",
    13: "U/L",
    14: "示例镇卫生院",
    15: "2026-03-11",
    16: "SAMPLE-RPT-0001",
}

ROW6 = {}  # 全空 → 脏行


def build_xlsx(path: Path) -> None:
    wb = Workbook()
    ws = wb.active
    ws.title = "会诊申请"

    ws.merge_cells(start_row=1, start_column=1, end_row=1, end_column=18)
    ws.cell(row=1, column=1, value="机构外（远程）会诊申请单 · 示例镇卫生院")
    ws.cell(row=1, column=1).font = Font(bold=True, size=14)
    ws.cell(row=1, column=1).alignment = Alignment(horizontal="center")

    groups = [(1, 3, "申请信息"), (4, 10, "邀请信息"), (11, 16, "检验信息"), (17, 18, "诊断信息")]
    for start, end, label in groups:
        ws.merge_cells(start_row=2, start_column=start, end_row=2, end_column=end)
        cell = ws.cell(row=2, column=start, value=label)
        cell.font = Font(bold=True)
        cell.alignment = Alignment(horizontal="center")

    for idx, name in enumerate(XLSX_HEADERS, start=1):
        cell = ws.cell(row=3, column=idx, value=name)
        cell.font = Font(bold=True)
        cell.alignment = Alignment(horizontal="center", wrap_text=True)

    for row_no, row in ((4, ROW4), (5, ROW5), (6, ROW6)):
        for col, value in row.items():
            if value is None:
                continue
            ws.cell(row=row_no, column=col, value=value)

    # 单值列纵向合并（合并区只在上格有值，取数层需向下填充）
    for col in SCALAR_COLS:
        ws.merge_cells(start_row=4, start_column=col, end_row=6, end_column=col)

    widths = {
        "A": 20, "B": 20, "C": 18, "D": 34, "E": 30, "F": 20, "G": 46, "H": 14,
        "I": 14, "J": 20, "K": 20, "L": 14, "M": 10, "N": 18, "O": 16, "P": 20,
        "Q": 20, "R": 14,
    }
    for col, width in widths.items():
        ws.column_dimensions[col].width = width

    # 确定性重写（openpyxl 保存会刷新 dcterms:modified 与 zip 时间戳）
    path.write_bytes(deterministic_xlsx_bytes(wb))


CSV_HEADERS = [
    "请求编号", "区域患者主索引", "来源机构", "收到时间", "邀请事由", "目的",
    "时间安排", "病历摘要", "拟邀请医师", "拟邀请医师专业", "任职资格",
    "检验项目", "检验值", "单位", "参考区间", "提供机构", "检查检验时间",
    "报告号", "诊断名称", "诊断代码", "备注",
]

CSV_ROWS = [
    [
        "REQ-SAMPLE-0002", "RP-SAMPLE-0002", "示例县隗家镇卫生院", "2026-03-12 08:40",
        "胸闷伴活动后气促 3 个月，需上级专科评估", "评估是否需调整抗凝方案",
        "2026-03-13 下午", "患者女，71 岁，反复胸闷 3 个月，活动后加重，含生僻字回归样例（龘）。",
        "示例乜医师", "心血管内科", "主任医师",
        "肌酸激酶", "186", "U/L", "0-200", "示例县隗家镇卫生院", "2026-03-11",
        "SAMPLE-RPT-0002", "冠状动脉粥样硬化性心脏病", "I25.1",
        "四字节 GB18030 字符回归：𰻝",
    ],
    [
        "", "", "", "", "", "", "", "", "", "", "",
        "肌酸激酶同工酶", "28", "U/L", "0-25", "示例县隗家镇卫生院", "2026-03-11",
        "SAMPLE-RPT-0002", "", "",
        "",
    ],
]


def build_csv(path: Path) -> None:
    buf = io.StringIO()
    writer = csv.writer(buf, lineterminator="\r\n")
    writer.writerow(CSV_HEADERS)
    writer.writerows(CSV_ROWS)
    # 以 GB18030 落盘 —— 这是基层导出的真实编码
    path.write_bytes(buf.getvalue().encode("gb18030"))


# ---------------------------------------------------------------- 任务 24：四路一致性样例

# 一致性样例的逻辑内容（四路共用语义；缺失字段以空值表达）
CONF_HEADER = XLSX_HEADERS  # 18 列（与 basic 夹具同构）
CONF_ROWS = [
    # 请求编号 主索引 来源机构 事由 目的 时间 摘要 医师 专业 资格 项目 值 单位 提供机构 时间 报告号 诊断名 诊断码
    ["REQ-CONF-0001", "RP-CONF-0001", "示例镇卫生院", "", "", "", "", "", "", "",
     "血清肌酐", "96", "umol/L", "示例镇卫生院", "2026-03-11", "RPT-CONF-0001", "", ""],
    ["", "", "", "", "", "", "", "", "", "",
     "丙氨酸氨基转移酶", "23", "U/L", "示例镇卫生院", "2026-03-11", "RPT-CONF-0001", "", ""],
]

# HL7 v2 ORU^R01（段终止符 \r，HL7 惯例；OBX 14 字段——OBX-14 观察时间）
CONF_HL7 = (
    "MSH|^~\\&|示例镇卫生院|EXAMPLE_TOWN|区域平台|REGIONAL|20260312080000||ORU^R01|REQ-CONF-0001|P|2.5\r"
    "PID|1||RP-CONF-0001||示例患者^脱敏|||M\r"
    "OBR|1|RPT-CONF-0001||血清肌酐\r"
    "OBX|1|NM|血清肌酐||96|umol/L|||F|||||20260311000000\r"
    "OBX|2|NM|丙氨酸氨基转移酶||23|U/L|||F|||||20260311000000\r"
)


def deterministic_xlsx_bytes(wb: Workbook) -> bytes:
    """openpyxl 保存后确定性重写（固定条目顺序 + 时间戳 + core.xml 时间属性）。

    openpyxl 保存时会把 core.xml 的 dcterms:created / dcterms:modified 刷成当前
    时间（created 未显式设置时同样如此），故两者一并替换为固定值。
    """
    buf = io.BytesIO()
    wb.save(buf)
    raw = buf.getvalue()
    fixed = re.compile(rb"(<dcterms:(?:created|modified)[^>]*>)[^<]*(</dcterms:(?:created|modified)>)")
    out = io.BytesIO()
    with zipfile.ZipFile(io.BytesIO(raw)) as src, zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as dst:
        for name in sorted(src.namelist()):
            data = src.read(name)
            if name == "docProps/core.xml":
                data = fixed.sub(rb"\g<1>1980-01-01T00:00:00Z\g<2>", data)
            info = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o600 << 16
            dst.writestr(info, data)
    return out.getvalue()


def build_conformance_fixtures() -> None:
    # xlsx：单表头 + 两数据行（无合并单元格——一致性样例聚焦结构对齐）
    wb = Workbook()
    ws = wb.active
    ws.title = "会诊申请"
    wb.properties.created = datetime(1980, 1, 1)
    wb.properties.modified = datetime(1980, 1, 1)
    ws.append(CONF_HEADER)
    for row in CONF_ROWS:
        ws.append(row)
    (FIXTURES / "conformance_sample.xlsx").write_bytes(deterministic_xlsx_bytes(wb))
    # HL7：\r 段终止符、UTF-8
    (FIXTURES / "conformance_sample.hl7").write_bytes(CONF_HL7.encode("utf-8"))


def main() -> None:
    FIXTURES.mkdir(parents=True, exist_ok=True)
    xlsx = FIXTURES / "basic_his_export.xlsx"
    csv_path = FIXTURES / "basic_his_export_gb18030.csv"
    build_xlsx(xlsx)
    build_csv(csv_path)
    build_conformance_fixtures()
    for p in (xlsx, csv_path):
        print(f"生成 {p.relative_to(ROOT)}（{p.stat().st_size} 字节）")
    for name in ("conformance_sample.xlsx", "conformance_sample.hl7"):
        p = FIXTURES / name
        print(f"生成 {p.relative_to(ROOT)}（{p.stat().st_size} 字节）")


if __name__ == "__main__":
    main()
