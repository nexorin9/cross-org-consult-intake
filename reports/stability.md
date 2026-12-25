# 归并稳定性报告（reports/stability.md）

> 任务 34 门禁：同一份材料重复跑 5 次，映射结果字段级一致率 ≥ 95%。
> 修改 `MERGE_SYSTEM_PROMPT` / 温度 / 输入排序归一必须重跑本报告并在 progress.txt 留痕。

## 一致率

| 指标 | 值 | 门槛 | 判定 |
|---|---|---|---|
| 5 次字段级一致率 | 1.0000 | ≥ 0.95 | ✅ 达标 |

## 确定性参数（写进请求体可核对）

- 温度：`0.0`（`merge_request_params` 断言）
- top_p：`1.0`
- system prompt：`MERGE_SYSTEM_PROMPT`（常量，改动即破坏门禁）
- 输入排序归一：对象键递归排序（字段顺序不影响结果，测试断言）

## 逐跑证据（字段 → 结论）

### 第 1 跑

- alias:血清肌酐(酶法)=LAB-CREA-01
- coding:已映射
- narr:invitation.purpose=规则兜底
- narr:invitation.schedule=规则兜底
- ref:57-97=未归一
- svc:肾内科
- triple:血清肌酐(酶法)=齐
- unit:UMOL/L=umol/L

### 第 2 跑

- alias:血清肌酐(酶法)=LAB-CREA-01
- coding:已映射
- narr:invitation.purpose=规则兜底
- narr:invitation.schedule=规则兜底
- ref:57-97=未归一
- svc:肾内科
- triple:血清肌酐(酶法)=齐
- unit:UMOL/L=umol/L

### 第 3 跑

- alias:血清肌酐(酶法)=LAB-CREA-01
- coding:已映射
- narr:invitation.purpose=规则兜底
- narr:invitation.schedule=规则兜底
- ref:57-97=未归一
- svc:肾内科
- triple:血清肌酐(酶法)=齐
- unit:UMOL/L=umol/L

### 第 4 跑

- alias:血清肌酐(酶法)=LAB-CREA-01
- coding:已映射
- narr:invitation.purpose=规则兜底
- narr:invitation.schedule=规则兜底
- ref:57-97=未归一
- svc:肾内科
- triple:血清肌酐(酶法)=齐
- unit:UMOL/L=umol/L

### 第 5 跑

- alias:血清肌酐(酶法)=LAB-CREA-01
- coding:已映射
- narr:invitation.purpose=规则兜底
- narr:invitation.schedule=规则兜底
- ref:57-97=未归一
- svc:肾内科
- triple:血清肌酐(酶法)=齐
- unit:UMOL/L=umol/L

