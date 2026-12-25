# 区域平台 REST 对接规范（api-contract）

> 本文件是**正式对接规范**：端点、请求参数、响应字段、错误码语义、幂等语义。
> 产品代码 `src/platform/client.rs`（`RegionalConsultClient`）按本规范真实出站
> （reqwest + rustls）；**契约替身只出现在 `tests/`**（`tests/regional_client.rs`）。
> 凭据一律从环境变量读取，代码与配置文件无硬编码。

## 1. 认证与配置

| 项 | 值 | 说明 |
|---|---|---|
| 基址 | `$REGIONAL_CONSULT_BASE_URL` | 区域平台 HTTPS 基址（样例见 `.env.example`） |
| 凭据 | `$REGIONAL_CONSULT_TOKEN` | `Authorization: Bearer <token>`；只从环境变量读，不落盘 |
| 超时 | `$REGIONAL_CONSULT_TIMEOUT_SECS` | 单请求超时（秒），默认 30 |

配置缺失 → 显式 `E_CONFIG_MISSING` 错误，不出站、不静默兜底。

## 2. 读侧端点（任务 20 已实现）

### 2.1 待受理列表

```
GET {base}/api/v1/consult-requests?status=pending
```

响应 `200`：

```json
{
  "requests": [
    {
      "request_id": "REQ-…",          // 区域平台主键（必填非空）
      "region_patient_ref": "RP-…",   // 区域患者主索引（认人用；匹配不上即拒识转人工）
      "source_org": "…",              // 来源机构
      "received_at": "YYYY-MM-DD HH:mm" // 平台收到时间
    }
  ]
}
```

### 2.2 单件详情

```
GET {base}/api/v1/consult-requests/{request_id}
```

响应 `200`：在列表条目字段之上增加：

| 字段 | 类型 | 说明 |
|---|---|---|
| `invitation` | object | 五要素：`invitation_reason` / `purpose` / `schedule` / `record_summary` / `invited_physician{name, specialty, title}` |
| `decision` | string\|null | `accept` / `return_for_completion` / `null`（尚未决定） |
| `return_reason` | string\|null | 退回理由（decision=return 时必填非空） |
| `response` | object\|null | 应答侧：`author` / `author_role` / `signature_present` / `report_attached` |
| `lab_items` | array | 检验项：`item_name` / `item_code` / `value` / `unit` / `ref_range` / `org` / `performed_at` / `report_no` |
| `diagnosis` | object | `name` 与 `code` **并填**（R5） |
| `admission` | object | 机构外准入三件套：`agreement_present` / `realname_verified` / `informed_consent`（R7） |
| `attachments` | array | 附件元数据：`att_id` / `kind`（agreement/realname/consent/lab_report/other）/ `source_org` / `received_at` / `size_bytes` |

所有可缺字段以 `null` 显式在位（**缺键与空值是两种语义**：缺键 = 平台未提供该字段；
`null` = 提供了但无值）。客户端不做类型转型、不填默认值（与受理单 schema 语义一致）。

### 2.3 附件

```
GET {base}/api/v1/consult-requests/{request_id}/attachments/{att_id}
```

响应 `200`：附件元数据 + `content_base64`（附件内容，base64；列表与摘要接口不携带）。

### 2.4 既往机构外会诊召回

```
GET {base}/api/v1/consult-requests?patient_ref={ref}
```

响应 `200`：同 2.1 列表包络。**既往为空（`requests: []`）是合法结果，不是错误**；
读失败与读不到必须区分（见 §4）。主索引匹配不上 → 一个片段都不给（绝不模糊匹配，
召回语义见任务 55）。

## 3. 写侧端点（任务 52 / 54 实现；契约先落盘）

### 3.1 受理 / 退回补件（主路径）

```
POST {base}/api/v1/consult-requests/{request_id}/decisions
Idempotency-Key: {request_id}:{seq}
Content-Type: application/json
```

请求体：

```json
{
  "decision": "accept | return_for_completion",
  "return_reason": "退回时必填（可粘贴回执框口径）",
  "missing_items": [
    {
      "rule_id": "R1",
      "field_path": "invitation.invited_physician.title",
      "severity": "blocking",
      "basis_doc": "国卫医发〔2018〕25号《远程医疗服务管理规范（试行）》",
      "basis_clause": "(三)远程会诊 步骤 1「发出邀请」",
      "status": "confirmed | ignored",
      "ignore_reason": "ignored 时必填"
    }
  ],
  "intake_snapshot": { /* 受理单 JSON（过 schema 强制） */ }
}
```

响应 `200`：

```json
{
  "receipt_id": "RCPT-…",
  "request_id": "REQ-…",
  "decision": "accept",
  "received_at": "YYYY-MM-DD HH:mm:ss"
}
```

**幂等语义**：

- 同 `Idempotency-Key` **同请求体**（body hash 一致）→ 平台返**原回执**，不产生第二条；
- 同 `Idempotency-Key` **不同请求体** → `409`，**既有回执未被覆盖**（所有权见证式冲突）；
- 本地记 key + body hash（任务 13 幂等键表 / 任务 51 epoch 闸门）。

### 3.2 催办 / 重投

```
POST {base}/api/v1/consult-requests/{request_id}/reminders
Idempotency-Key: {request_id}:{seq}
```

请求体：`{"action": "urge | resubmit", "note": "…", "resubmit_payload": {…已补齐的缺项 + 缺项对照表…}}`。
批量重投的部分失败逐单记录：成功单推进状态，失败单进挂起队列保留 payload（任务 54）。

### 3.3 医生应答

```
POST {base}/api/v1/consult-requests/{request_id}/response
Idempotency-Key: {request_id}:{seq}
```

请求体：`{"author": "…", "author_role": "…", "opinion": "…", "signature_present": true,
"report_att_ids": ["ATT-…"], "referenced_snippet_ids": ["SNIP-…"]}`（引用片段来自任务 55 召回）。

## 4. 错误码语义（读侧 + 写侧通用）

所有非 `2xx` 响应带错误体：

```json
{"error": {"code": "…", "message": "…", "request_id": "…", "att_id": "…"}}
```

| HTTP | code | 客户端分类 | 重试策略 |
|---|---|---|---|
| 401 / 403 | `UNAUTHORIZED` / `FORBIDDEN` | `PlatformError::Unauthorized` | **不重试**；提示重配 `REGIONAL_CONSULT_TOKEN` |
| 404 | `NOT_FOUND` | `PlatformError::NotFound{kind, id}` | 不重试；**指名缺失的 request_id / att_id**（错误体 id 优先，路径兜底） |
| 409 | `IDEMPOTENCY_CONFLICT` | `PlatformError::Conflict` | 不重试；不覆盖既有记录，冲突原因可读 |
| 400 / 422 | `INVALID_REQUEST` / `SCHEMA_MISMATCH` | `PlatformError::InvalidResponse` | 不重试；字段不合 schema / 请求体不合契约 |
| 429 | `RATE_LIMITED` | `PlatformError::Unreachable` | 指数退避 ≤3 次（任务 21），仍败显式挂起 |
| 5xx | `UNAVAILABLE` / `INTERNAL` | `PlatformError::Unreachable` | 指数退避 ≤3 次，仍败**显式挂起**（保留原始请求与 payload，**不改单据状态**） |
| 超时 / DNS / TLS | — | `PlatformError::Unreachable` | 同上 |

**错误信息纪律**：只带 `request_id` / 端点 / 尝试次数 / 状态码 / 响应摘要（截断 200 字符），
**不含患者可识别明细**（姓名 / 主索引 / 住院号等不进日志与错误文案）。

## 5. 状态权威性

平台是单据状态的**权威源**；本地只存影子状态（任务 13），写回成功后才推进
（任务 50 状态机 / 任务 52 回执回填）。影子与平台不一致时以平台为准并记一条
对账事件。