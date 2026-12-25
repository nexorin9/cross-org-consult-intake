#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""金标准夹具标注装配器（任务 5）。

**纪律**：本脚本不是规则生成器。60 例的 `expected_verdict` / `expected_basis` /
`expected_manual` 全部为**逐例手写标注**（标注依据 = round 根 `spec.md` §6 判定
规则表与 basis.rs 落档的条款原文），脚本只负责把标注序列化成机器可读的
`tests/gold/gold_cases.json`（确定性输出，可重跑、字节一致）。

判定内核（任务 6）跑对拍时**只读** gold_cases.json；本脚本不 import 任何
Rust 侧实现、不调用判定逻辑——避免「规则自产答案」的自证循环。

## 样本来源（如实声明）

任务设计要求「3 家基层卫生院去标识化真实导出 + 上级会诊中心协调员 2 人互标」。
本轮执行环境**无真实导出、无人工标注员**，故按产品允许的测试数据层替身口径执行：

- 输入侧：以 `fixtures/basic_his_export.xlsx` / `basic_his_export_gb18030.csv`
  的真实形态字段为模板，逐例手写取值（脱敏：机构名/人名/编号均为「示例」占位，
  不含真实批次号/效期/住院号）；
- 标注侧：每例的期望判定由标注人（本轮 = 执行 Agent，按 spec.md §6 条款逐例
  手写）给出；`expected_basis` 回溯到条款出处；
- 互标流程与一致率门槛（抽 10 例 ≥ 0.8，否则退回重标）记录在
  `tests/gold/README.md`，作为真实数据接入时的执行清单。

负样本构成（32/60 = 53.3% ≥ 50%）：

| 类别 | 例数 | 期望 |
|---|---|---|
| 缺三元组 {org, performed_at, report_no} | 6 | R4 缺项判定 |
| 诊断只填名称未填代码 | 5 | R5 缺项判定 |
| 缺拟邀请医师职称与任职资格 | 3 | R1 缺项判定 |
| 同名不同检验项 | 8 | 人工确认标记（same_name_different_item） |
| 单位缺失或字典外不可换算 | 6 | 人工确认标记（unit_missing / unit_unconvertible） |
| 参考区间反写 | 4 | 人工确认标记（ref_range_not_normalized） |

正样本 28 例：完整合格件，期望零缺项、零人工标记。
"""

from __future__ import annotations

import json
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "tests" / "gold" / "gold_cases.json"

# ---------------------------------------------------------------- 条款常量（与 src/core/basis.rs 一致）

CLAUSE_R1 = "(三)远程会诊 步骤 1「发出邀请」"
CLAUSE_R4 = "(三)(五) 资料采集（参照原卫生部《远程医疗管理规范（试行）》第十五至十八条）"
CLAUSE_R5 = "附件 §5 应用要点（编码三层校验：结构 / 字典 / 业务）"
DOC_25 = "国卫医发〔2018〕25号《远程医疗服务管理规范（试行）》"
DOC_8 = "国卫医发〔2018〕8号《医疗质量安全核心制度要点》"
DOC_55 = "医保发〔2019〕55号《医疗保障定点医疗机构等信息业务编码规则和方法》附件"

# ---------------------------------------------------------------- 干净底版（正样本模板，脱敏占位）

def lab(name, code, value, unit, ref, org, when, rpt, split=True):
    return {
        "item_name": name,
        "item_code": code,
        "value": value,
        "unit": unit,
        "ref_range": ref,
        "org": org,
        "performed_at": when,
        "report_no": rpt,
        "unit_split_applied": split,
    }


def clean_input(req_id, patient_ref, org="示例镇卫生院", reason="慢性肾脏病合并难治性高血压，需上级医院专科意见",
                purpose="评估是否需调整为血液透析通路并指导用药", schedule="2026-03-12 上午 09:30",
                summary="患者男，62 岁，反复乏力 3 个月，血压最高 180/100 mmHg，肾功能指标持续异常，基层已启动转诊评估。",
                physician="示例医师甲", specialty="肾内科", title="副主任医师",
                decision=None, return_reason=None,
                lab_items=None, diagnosis=("慢性肾脏病", "N18.9"),
                source_format="xlsx"):
    if lab_items is None:
        lab_items = [
            lab("血清肌酐", "LAB-CREA-01", "96", "umol/L", "44-133", org, "2026-03-11", "SAMPLE-RPT-0001"),
            lab("谷丙转氨酶", "LAB-ALT-01", "23", "U/L", "0-40", org, "2026-03-11", "SAMPLE-RPT-0001"),
        ]
    return {
        "request_id": req_id,
        "region_patient_ref": patient_ref,
        "source_org": org,
        "received_at": "2026-03-12 08:00",
        "invitation": {
            "invitation_reason": reason,
            "purpose": purpose,
            "schedule": schedule,
            "record_summary": summary,
            "invited_physician": {"name": physician, "specialty": specialty, "title": title},
        },
        "decision": decision,
        "return_reason": return_reason,
        "response_author": None,
        "author_role": None,
        "signature_present": None,
        "report_attached": None,
        "lab_items": lab_items,
        "diagnosis_name": diagnosis[0],
        "diagnosis_code": diagnosis[1],
        "agreement_present": True,
        "realname_verified": True,
        "informed_consent": True,
        "source_format": source_format,
        "alias_resolution": [],
        "unit_conversion_applied": [],
    }


def verdict(rule, path, doc, clause):
    return {"rule_id": rule, "field_path": path, "basis_doc": doc, "basis_clause": clause}


def basis(rule, doc, clause):
    return {"rule_id": rule, "basis_doc": doc, "basis_clause": clause}


# ---------------------------------------------------------------- 60 例手写标注

CASES: list[dict] = []


def add(case_id, is_negative, category, input_, expected, expected_manual, note):
    CASES.append({
        "case_id": case_id,
        "input": input_,
        "expected_verdict": expected,
        "expected_basis": [basis(e["rule_id"], e["basis_doc"], e["basis_clause"]) for e in expected],
        "expected_manual": expected_manual,
        "is_negative": is_negative,
        "source": f"脱敏替身 · 手写标注 · 类别={category}",
        "note": note,
    })


# ---- 正样本 28 例（GOLD-001 … GOLD-028）：完整合格件 ----

ORG_POOL = ["示例镇卫生院", "示例县隗家镇卫生院", "示例街道社区卫生服务中心", "示例县第二人民医院"]
PHYS_POOL = [("示例医师甲", "肾内科", "副主任医师"), ("示例乜医师", "心血管内科", "主任医师"),
             ("示例医师丙", "呼吸内科", "主治医师"), ("示例医师丁", "内分泌科", "副主任医师")]
DIAG_POOL = [("慢性肾脏病", "N18.9"), ("冠状动脉粥样硬化性心脏病", "I25.1"),
             ("2型糖尿病", "E11.9"), ("高血压心脏病", "I11.0")]

for i in range(1, 29):
    req = f"REQ-GOLD-{i:04d}"
    org = ORG_POOL[i % len(ORG_POOL)]
    phys = PHYS_POOL[i % len(PHYS_POOL)]
    diag = DIAG_POOL[i % len(DIAG_POOL)]
    # 8 例带已受理决定（decision=accept），其余为待决定（null）
    decision = "accept" if i % 4 == 0 else None
    # 部分正样本检验项带参考区间缺失（null）——缺区间不是 R1–R8 缺项，
    # 也不触发 R10 人工标记（无区间可归一），用于覆盖「空值不填零」口径
    items = [
        lab("血清肌酐", "LAB-CREA-01", "96", "umol/L", "44-133" if i % 3 else None, org, "2026-03-11", f"SAMPLE-RPT-{i:04d}"),
        lab("谷丙转氨酶", "LAB-ALT-01", "23", "U/L", "0-40", org, "2026-03-11", f"SAMPLE-RPT-{i:04d}"),
    ]
    if i % 5 == 0:
        items.append(lab("肌酸激酶", "LAB-CK-01", "186", "U/L", "0-200", org, "2026-03-11", f"SAMPLE-RPT-{i:04d}"))
    add(
        f"GOLD-{i:03d}", False, "正样本（完整合格件）",
        clean_input(req, f"RP-GOLD-{i:04d}", org=org, physician=phys[0], specialty=phys[1], title=phys[2],
                    decision=decision, lab_items=items, diagnosis=diag),
        [], [],
        f"第 {i} 例正样本：五要素齐、三元组齐、诊断双填、准入三件套齐；decision={'accept' if decision else 'null（待决定，受理侧合法状态）'}",
    )

# ---- 负样本 A：缺三元组 6 例（GOLD-029 … GOLD-034）→ R4 ----

# 029 缺 org
inp = clean_input("REQ-GOLD-0029", "RP-GOLD-0029",
                  lab_items=[lab("血清肌酐", "LAB-CREA-01", "96", "umol/L", "44-133", None, "2026-03-11", "SAMPLE-RPT-0029")])
add("GOLD-029", True, "缺三元组", inp,
    [verdict("R4", "lab_items[0].org", DOC_25, CLAUSE_R4)], [],
    "检验项缺「提供机构」：缺哪项报哪项，不笼统写检验资料不全")

# 030 缺 performed_at
inp = clean_input("REQ-GOLD-0030", "RP-GOLD-0030",
                  lab_items=[lab("谷丙转氨酶", "LAB-ALT-01", "23", "U/L", "0-40", "示例镇卫生院", None, "SAMPLE-RPT-0030")])
add("GOLD-030", True, "缺三元组", inp,
    [verdict("R4", "lab_items[0].performed_at", DOC_25, CLAUSE_R4)], [],
    "检验项缺「检查检验时间」")

# 031 缺 report_no
inp = clean_input("REQ-GOLD-0031", "RP-GOLD-0031",
                  lab_items=[lab("血清肌酐", "LAB-CREA-01", "96", "umol/L", "44-133", "示例镇卫生院", "2026-03-11", None)])
add("GOLD-031", True, "缺三元组", inp,
    [verdict("R4", "lab_items[0].report_no", DOC_25, CLAUSE_R4)], [],
    "检验项缺「报告号」")

# 032 双项：第一项齐、第二项缺 org+report_no
inp = clean_input("REQ-GOLD-0032", "RP-GOLD-0032",
                  lab_items=[
                      lab("血清肌酐", "LAB-CREA-01", "96", "umol/L", "44-133", "示例镇卫生院", "2026-03-11", "SAMPLE-RPT-0032"),
                      lab("肌酸激酶", "LAB-CK-01", "186", "U/L", "0-200", None, "2026-03-11", None),
                  ])
add("GOLD-032", True, "缺三元组", inp,
    [verdict("R4", "lab_items[1].org", DOC_25, CLAUSE_R4),
     verdict("R4", "lab_items[1].report_no", DOC_25, CLAUSE_R4)], [],
    "第二项缺两项：缺项条数与缺项字段一一对应")

# 033 整份材料无检验项（不按空集合通过）
inp = clean_input("REQ-GOLD-0033", "RP-GOLD-0033", lab_items=[])
add("GOLD-033", True, "缺三元组", inp,
    [verdict("R4", "lab_items", DOC_25, CLAUSE_R4)], [],
    "无任何检查检验资料：产出一条 R4 缺项，不按空集合通过")

# 034 单项三元组全缺
inp = clean_input("REQ-GOLD-0034", "RP-GOLD-0034",
                  lab_items=[lab("血清肌酐", "LAB-CREA-01", "96", "umol/L", "44-133", None, None, None)])
add("GOLD-034", True, "缺三元组", inp,
    [verdict("R4", "lab_items[0].org", DOC_25, CLAUSE_R4),
     verdict("R4", "lab_items[0].performed_at", DOC_25, CLAUSE_R4),
     verdict("R4", "lab_items[0].report_no", DOC_25, CLAUSE_R4)], [],
    "三元组全缺：三条独立缺项")

# ---- 负样本 B：诊断只填名称未填代码 5 例（GOLD-035 … GOLD-039）→ R5 ----

for j, (name, _code) in enumerate([("慢性肾脏病", None), ("冠状动脉粥样硬化性心脏病", None),
                                   ("2型糖尿病", None), ("高血压心脏病", None), ("脑梗死后遗症", None)]):
    req_no = 35 + j
    inp = clean_input(f"REQ-GOLD-{req_no:04d}", f"RP-GOLD-{req_no:04d}", diagnosis=(name, None))
    add(f"GOLD-{req_no:03d}", True, "诊断只填名称未填代码", inp,
        [verdict("R5", "diagnosis_code", DOC_55, CLAUSE_R5)], [],
        f"诊断「{name}」只填名称未填代码：R5 前置双填检查")

# ---- 负样本 C：缺拟邀请医师职称与任职资格 3 例（GOLD-040 … GOLD-042）→ R1 ----

# 040 仅缺 title
inp = clean_input("REQ-GOLD-0040", "RP-GOLD-0040", title=None)
add("GOLD-040", True, "缺拟邀请医师职称与任职资格", inp,
    [verdict("R1", "invitation.invited_physician.title", DOC_25, CLAUSE_R1)], [],
    "五要素缺「技术职务任职资格」：与任务 1 竖切同型")

# 041 缺 title + purpose（多条 R1）
inp = clean_input("REQ-GOLD-0041", "RP-GOLD-0041", title=None, purpose=None)
add("GOLD-041", True, "缺拟邀请医师职称与任职资格", inp,
    [verdict("R1", "invitation.purpose", DOC_25, CLAUSE_R1),
     verdict("R1", "invitation.invited_physician.title", DOC_25, CLAUSE_R1)], [],
    "五要素缺两项：缺项条数与缺失字段一一对应（按字段路径稳定排序）")

# 042 缺 title + record_summary（多条 R1）
inp = clean_input("REQ-GOLD-0042", "RP-GOLD-0042", title=None, summary=None)
add("GOLD-042", True, "缺拟邀请医师职称与任职资格", inp,
    [verdict("R1", "invitation.record_summary", DOC_25, CLAUSE_R1),
     verdict("R1", "invitation.invited_physician.title", DOC_25, CLAUSE_R1)], [],
    "五要素缺两项：病历摘要与任职资格")

# ---- 负样本 D：同名不同检验项 8 例（GOLD-043 … GOLD-050）→ 人工确认标记 ----

SAME_NAME_PAIRS = [
    ("血清肌酐", "LAB-CREA-ENZ", "血清肌酐(酶法)", "LAB-CREA-RATE", "酶法与速率法同名不同方法"),
    ("谷丙转氨酶", "LAB-ALT-01", "谷丙转氨酶", "LAB-ALT-IFCC", "同名不同检测平台"),
    ("肌酸激酶", "LAB-CK-01", "肌酸激酶", "LAB-CK-MB", "同名不同亚型口径"),
    ("空腹血糖", "LAB-GLU-01", "空腹血糖", "LAB-GLU-HEX", "同名不同方法学"),
    ("血清肌酐", "LAB-CREA-01", "血清肌酐", "LAB-CREA-02", "同名不同机构项目编码"),
    ("糖化血红蛋白", "LAB-HBA1C-01", "糖化血红蛋白", "LAB-HBA1C-02", "同名不同参考口径"),
    ("低密度脂蛋白", "LAB-LDL-01", "低密度脂蛋白胆固醇", "LAB-LDL-D", "近似同名需消歧"),
    ("尿酸", "LAB-UA-01", "尿酸", "LAB-UA-02", "同名不同稀释倍数"),
]
for j, (n1, c1, n2, c2, why) in enumerate(SAME_NAME_PAIRS):
    req_no = 43 + j
    org = "示例镇卫生院"
    inp = clean_input(f"REQ-GOLD-{req_no:04d}", f"RP-GOLD-{req_no:04d}",
                      lab_items=[
                          lab(n1, c1, "96", "umol/L", "44-133", org, "2026-03-11", f"SAMPLE-RPT-{req_no:04d}"),
                          lab(n2, c2, "23", "U/L", "0-40", org, "2026-03-11", f"SAMPLE-RPT-{req_no:04d}"),
                      ])
    add(f"GOLD-{req_no:03d}", True, "同名不同检验项", inp,
        [], ["same_name_different_item"],
        f"{why}：候选多于一个 → 归并层不选，标「需人工确认」并列出候选（任务 10）；规则层无缺项")

# ---- 负样本 E：单位缺失或字典外不可换算 6 例（GOLD-051 … GOLD-056）→ 人工确认标记 ----

UNIT_CASES = [
    ("GOLD-051", "unit_missing", lab("血清肌酐", "LAB-CREA-01", "96", None, "44-133", "示例镇卫生院", "2026-03-11", "SAMPLE-RPT-0051", split=None),
     "单位列缺失且值内无单位可拆：标「值单位待人工确认」，不按默认单位补齐"),
    ("GOLD-052", "unit_missing", lab("谷丙转氨酶", "LAB-ALT-01", "23 U/L", None, "0-40", "示例镇卫生院", "2026-03-11", "SAMPLE-RPT-0052", split=None),
     "值单位同格但未拆分成功（模拟取数层拆不动的情形）：单位保持缺失并标待人工确认"),
    ("GOLD-053", "unit_unconvertible", lab("肌酸激酶", "LAB-CK-01", "186", "KU/L", "0-200", "示例镇卫生院", "2026-03-11", "SAMPLE-RPT-0053"),
     "单位 KU/L 在院内换算字典外：拒识不换算、转人工（任务 27），不取近似值"),
    ("GOLD-054", "unit_unconvertible", lab("血清肌酐", "LAB-CREA-01", "1.1", "mg/dl", "44-133", "示例镇卫生院", "2026-03-11", "SAMPLE-RPT-0054"),
     "mg/dl 需换算为 umol/L 但字典未登记配对：宁可标待人工确认，不悄悄改数"),
    ("GOLD-055", "unit_unconvertible", lab("促甲状腺激素", "LAB-TSH-01", "2.5", "U/G", "0-4.2", "示例镇卫生院", "2026-03-11", "SAMPLE-RPT-0055"),
     "U/G 字典外单位：保留原值并标「单位不可换算 · 需人工确认」"),
    ("GOLD-056", "unit_unconvertible", lab("血清肌酐", "LAB-CREA-01", "96", "nmol/L·h", "44-133", "示例镇卫生院", "2026-03-11", "SAMPLE-RPT-0056"),
     "生造单位写法：字典外一律拒识，不静默替换"),
]
for case_id, manual_token, item, note in UNIT_CASES:
    req_no = case_id[-3:]
    inp = clean_input(f"REQ-GOLD-{req_no}", f"RP-GOLD-{req_no}", lab_items=[item])
    add(case_id, True, "单位缺失或字典外不可换算", inp,
        [], [manual_token], note)

# ---- 负样本 F：参考区间反写 4 例（GOLD-057 … GOLD-060）→ 人工确认标记 ----

REF_CASES = [
    ("GOLD-057", "<0.4 或 >7.0", "反写区间不做区间拆分（任务 28 明令）：原样保留并标「未归一」"),
    ("GOLD-058", "200-0", "上下限反写：不按语义猜，保留原值标未归一"),
    ("GOLD-059", ">5.1", "单侧上限：无下限语义，原样保留标未归一"),
    ("GOLD-060", "<3.5", "单侧下限：无上限语义，原样保留标未归一"),
]
for case_id, ref, note in REF_CASES:
    req_no = case_id[-3:]
    item = lab("血清肌酐", "LAB-CREA-01", "96", "umol/L", ref, "示例镇卫生院", "2026-03-11", f"SAMPLE-RPT-{req_no}")
    inp = clean_input(f"REQ-GOLD-{req_no}", f"RP-GOLD-{req_no}", lab_items=[item])
    add(case_id, True, "参考区间反写", inp,
        [], ["ref_range_not_normalized"], note)

# ---------------------------------------------------------------- 标注自检（一致性检查，非规则计算）

def self_check() -> None:
    total = len(CASES)
    neg = sum(1 for c in CASES if c["is_negative"])
    pos = total - neg
    assert total == 60, f"金标准必须 60 例，当前 {total}"
    assert pos == 28 and neg == 32, f"正负例构成应为 28/32，当前 {pos}/{neg}"
    assert neg / total >= 0.5, "负样本占比必须 ≥ 50%"

    # 类别计数
    from collections import Counter
    cats = Counter(c["source"].split("类别=")[1] for c in CASES if c["is_negative"])
    assert cats["缺三元组"] == 6, cats
    assert cats["诊断只填名称未填代码"] == 5, cats
    assert cats["缺拟邀请医师职称与任职资格"] == 3, cats
    assert cats["同名不同检验项"] == 8, cats
    assert cats["单位缺失或字典外不可换算"] == 6, cats
    assert cats["参考区间反写"] == 4, cats

    # 期望判定只允许 R1 / R4 / R5（本批金标准覆盖的缺陷族），依据条款必须回溯到落档出处
    clause_map = {
        "R1": (DOC_25, CLAUSE_R1),
        "R4": (DOC_25, CLAUSE_R4),
        "R5": (DOC_55, CLAUSE_R5),
    }
    ids = [c["case_id"] for c in CASES]
    assert len(set(ids)) == 60, "case_id 必须唯一"
    for c in CASES:
        for e in c["expected_verdict"]:
            assert e["rule_id"] in clause_map, f"{c['case_id']} 出现未覆盖规则 {e['rule_id']}"
            doc, clause = clause_map[e["rule_id"]]
            assert e["basis_doc"] == doc and e["basis_clause"] == clause, \
                f"{c['case_id']} 的 expected_basis 与条款落档不一致"
        # expected_basis 与 expected_verdict 逐条对齐
        assert len(c["expected_basis"]) == len(c["expected_verdict"])
        for b, e in zip(c["expected_basis"], c["expected_verdict"]):
            assert b["rule_id"] == e["rule_id"]
        # 正样本必须零期望
        if not c["is_negative"]:
            assert c["expected_verdict"] == [] and c["expected_manual"] == [], \
                f"正样本 {c['case_id']} 不得带期望判定"
        # input 必须是完整 IntakeForm 形状（schema 全键在位）
        for key in ("request_id", "region_patient_ref", "source_org", "received_at", "invitation",
                    "decision", "return_reason", "response_author", "author_role", "signature_present",
                    "report_attached", "lab_items", "diagnosis_name", "diagnosis_code",
                    "agreement_present", "realname_verified", "informed_consent", "source_format",
                    "alias_resolution", "unit_conversion_applied"):
            assert key in c["input"], f"{c['case_id']} 缺字段 {key}"
        for item in c["input"]["lab_items"]:
            for key in ("item_name", "item_code", "value", "unit", "ref_range",
                        "org", "performed_at", "report_no", "unit_split_applied"):
                assert key in item, f"{c['case_id']} 检验项缺字段 {key}"

    # 人工标记词汇表封闭
    allowed_manual = {"same_name_different_item", "unit_missing", "unit_unconvertible", "ref_range_not_normalized"}
    for c in CASES:
        assert set(c["expected_manual"]) <= allowed_manual, c["case_id"]


def main() -> int:
    self_check()
    OUT.parent.mkdir(parents=True, exist_ok=True)
    payload = {"gold_version": "1.0", "case_count": len(CASES), "cases": CASES}
    OUT.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"金标准落盘：{OUT.relative_to(ROOT)}（{len(CASES)} 例，自检全过）")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())