# 跨机构会诊受理系统

> 上级医院会诊中心协调员把基层发来的一份机构外（远程）会诊申请拖进桌面小工具，30 秒内拿到按本院目录对齐的结构化受理单和一份**每条都带条款出处**的缺项清单，逐条确认后一键写回区域平台（受理 / 退回补件 / 催办重投 / 医生应答）。

本系统做的是**上级医院受理侧**的两件事：把基层交上来的一堆材料**归并成一张受理单**，把材料里**缺的东西逐条指出来并说清依据哪一条**。基层不用再打电话问「到底缺什么」。

---

## 适用场景 / 目标岗位

| 岗位 | 什么时候用 | 得到什么 |
|------|------------|----------|
| 上级医院会诊中心协调员 | 区域平台工作台弹出一件新的机构外会诊申请 | 一张按本院目录对齐的结构化受理单；一份逐条带条款出处的缺项清单；逐条确认后一键写回平台 |
| 上级医院专科医生 | 会诊窗口到点，需要先看病人跨机构的既往情况 | 按区域主索引召回的既往会诊片段，每条带来源机构与日期，可勾选引用进正式应答 |
| 医务科 / 回执运营岗 | 周复盘，想看清本周受理、退回、催办各多少 | 受理台账导出；状态归位；幂等的催办重投，不产生重复催办 |
| 基层全科医生 | 收到退回通知 | 一份可以直接粘贴进平台回执框的退回说明，每条缺项写明依据条款 |

---

## 能力要点

- **把「缺什么」变成有出处的清单**：每条缺项后面紧跟文号与条款原文那一句，点开就能看到依据，不翻文件、不问人。
- **跨机构写法差异自动归并**：同一项检验在基层写成「肌酐」「CREA」「血清肌酐(酶法)」，同一单位写成「umol/L」「μmol/L」，归并后落到本院目录的同一把钥匙；归并留痕，原写法可回溯。
- **宁可标「待人工确认」，也不悄悄改数**：单位不在字典里就拒识、不换算、不取近似值；参考区间缺年龄性别分组就不套默认分组。口径问题与材料缺项分开记，不混在一张表里。
- **退回理由自动成文**：协调员逐条确认后，缺项自动生成一段可直接粘进平台回执框的退回说明，基层不再打电话追问。
- **写回有幂等闸门**：每次写回带幂等键与请求体指纹，同一键不同内容显式报冲突不覆盖；旧一次的重投结果晚回来也不会擦掉新一次的受理状态。
- **模型不可达也能干活**：语义归并走院内模型端点，端点不通时退回规则版抽取，并在界面上明确标「模型未参与 · 映射项需人工确认」，此时写回保持禁用，绝不自动推进单据状态。
- **快且可复现（基准实测）**：同一批 10 份真实形态材料，本产品**确定性规则路径**端到端（拉取 → 规则版归并 → 判定 → 产物）实测中位约 **3–7 毫秒/份**（34–71 毫秒/批，本离线工位机 x86_64 Windows · rustc 1.99；**不含写回网络往返、不含模型调用**）；缺项一致率 **100%**（跨 5 跑判定条数完全一致）。人工基线约 **15 分钟/份**（立项 status_quo 口径，逐页看 + 手写退回理由，本环境未实测）；惊艳点「30 秒/批」为立项口径（**含模型语义归并 + 人工确认环节**，离线环境未实测）。详见 `reports/benchmark.md`（`cargo test --lib bench` 可复现）。

---

## 快速开始

### 依赖

- Rust ≥ 1.80（stable 工具链，edition 2021）
- Python ≥ 3.10（仅用于生成脱敏样例数据，不需要常驻）
- 无需 Node / 前端构建链：界面是 Tauri v2 + 本地静态资源，图标库本地打包

### 安装

```bash
git clone <本仓库>
cd cross-org-consult-intake

# 生成真实形态的脱敏样例（可重跑，输出字节一致；不发起网络调用）
python3 scripts/make_fixtures.py

# 安装依赖（首次较慢，会编译 reqwest / rusqlite / jsonschema）
cargo fetch
cargo build --release
```

### 配置

凭据一律从**环境变量**读，代码与配置文件里不出现明文凭据。

| 配置项 | 默认值 | 说明 |
|--------|--------|------|
| `REGIONAL_CONSULT_BASE_URL` | 无（必填） | 区域平台接口基址，如 `https://regional.example.org` |
| `REGIONAL_CONSULT_TOKEN` | 无（必填） | 区域平台访问令牌，作为 `Authorization: Bearer` 发送 |
| `MODEL_BASE_URL` | 无 | 院内自建 OpenAI-compatible 端点基址 |
| `MODEL_API_KEY` | 无 | 模型端点密钥 |
| `MODEL_NAME` | 无 | 模型名 |
| `MODEL_TIMEOUT_SECS` | `60` | 模型调用总超时（秒） |
| `MODEL_MAX_CORRECTION_RETRIES` | `2` | 模型输出不合 schema 时的纠正重试上限 |
| `CONSULT_STATE_DB` | `./data/consult.db` | 本地影子状态与审计链的 SQLite 路径 |
| `CONSULT_AUDIT_DIR` / `CONSULT_AUDIT_DB` | `./data/audit` / `./data/audit.db` | 模型调用审计（JSONL 分片 + SQLite 表） |
| `CONSULT_PENDING_QUEUE` | `./data/pending_queue.json` | 写回 / 催办失败时的显式挂起队列 |
| `CONSULT_VIEW_DSN` / `_USER` / `_PASSWORD` / `_NAME` / `_DIALECT` | 见 `.env.example` | 本院只读 SQL 视图取数（与口令分离配置） |
| `CONSULT_LAB_DICT` / `CONSULT_UNIT_DICT` / `CONSULT_REF_RANGE_DICT` / `CONSULT_DIAG_DICT` / `CONSULT_DEPT_CATALOG` / `CONSULT_BUSINESS_RULES` / `CONSULT_CONVERSION_DICT` | 无（内置替身兜底） | 院内字典 / 码表 / 规则配置（未配置时用内置替身并留痕） |

`.env.example` 提供样例值。**没有配凭据也能跑**：`intake` / `replay` / `export` / `doctor` 子命令完全离线，只读本地材料与影子状态库。

### 构建与验证

```bash
# 单元测试（核心库不依赖 GUI，无图形环境可完整运行）
cargo test --lib

# 端到端跑一份真实形态材料：一条命令产出受理单与缺项清单
cargo run --bin cli -- intake --input fixtures/basic_his_export.xlsx --out out/

# 产物落在 out/ 下，可直接打开核对
cat out/verdicts.csv
cat out/intake/REQ-SAMPLE-0001.md
```

### 主命令速查

```bash
# 读一份基层导出的 xlsx 会诊申请单 → 受理单 + 缺项清单
cargo run --bin cli -- intake --input fixtures/basic_his_export.xlsx --out out/

# 读一份 GB18030 编码的 csv 申请明细（生僻字不丢）
cargo run --bin cli -- intake --input fixtures/basic_his_export_gb18030.csv --out out/

# 看用法与退出码约定
cargo run --bin cli -- --help
```

---

## 命令 / API / 配置说明

### 关键配置项

见上文「快速开始 → 配置」表。所有凭据来自环境变量；未配置时相关子命令**显式报错并给出下一步**，不静默降级。

### CLI 子命令 / 接口端点

| 命令或路径 | 用途 | 关键参数 |
|------------|------|----------|
| `cli intake --input <文件> --out <目录>` | 读取一份基层会诊申请材料 → 归并 → 规则判定 → 落结构化受理单与缺项清单 | `--input`（`.xlsx` / `.csv` / `.hl7`）、`--out`（默认 `out/`） |
| `cli doctor` | 连通性自检：环境变量是否齐、区域平台与模型端点是否可达（**只输出脱敏结论，不打印凭据**） | 无（读环境变量） |
| `cli replay --input fixtures/<样例> --out <目录>` | 离线重放归并与判定（**不联网**），输出与界面一致的四类产物 | `--input`、`--out` |
| `cli export --out out/ledger.csv [--state <状态>] [--from <日期>] [--to <日期>]` | 导出受理台账（与界面口径一致），支持按状态与日期区间筛选 | `--out`、`--state`、`--from`、`--to` |
| `GET {base}/api/v1/consult-requests?status=pending` | 拉取待受理列表 | `Authorization: Bearer $REGIONAL_CONSULT_TOKEN` |
| `GET {base}/api/v1/consult-requests/{request_id}` | 拉取单件详情 | 同上 |
| `GET {base}/api/v1/consult-requests/{request_id}/attachments/{att_id}` | 拉取附件 | 同上 |
| `GET {base}/api/v1/consult-requests?patient_ref={ref}` | 按区域主索引召回既往机构外会诊 | 同上 |
| `POST {base}/api/v1/consult-requests/{request_id}/decisions` | **写回**：受理 / 退回补件 | 幂等头 `Idempotency-Key: {request_id}:{seq}` |
| `POST {base}/api/v1/consult-requests/{request_id}/reminders` | **写回**：催办 / 重投 | 同上 |
| `POST {base}/api/v1/consult-requests/{request_id}/response` | **写回**：医生应答 + 引用既往片段 | 同上 |

> 区域平台 REST 读写两路已落地（`src/platform/client.rs` 读侧 + `src/platform/writeback.rs` 写回 decisions + `src/platform/reminders.rs` 催办）；契约真源见 `docs/api-contract.md`。退出码约定：`0` 成功 / `2` 配置缺失 / `3` 上游不可达 / `4` 存在待处理问题（不产出产物）。

### 错误与降级

| 场景 | 表现 | 处理方式 |
|------|------|----------|
| 输入文件不存在 | 退出码 `2`，提示 `[E_CONFIG_MISSING]` | 显式报错，不静默跳过；运维可改用 `doctor` 子命令排查 |
| 文件打不开 / 不可达 | 退出码 `3`，提示 `[E_UNREACHABLE]` | 不返回空结果假装成功 |
| 表头认不出（无一行能对上已知表头名） | 退出码 `2`，提示 `[E_MALFORMED]` | 列出识别到的列名，请对照院内导出格式 |
| 编码非 UTF-8 且无法无损解码 | 退出码 `2`，提示 `[E_MALFORMED]` | 回退 GB18030 后仍有非法字节时显式报错，不出替换符 |
| 缺列 | 该列不落值（显示「缺失」），并在取数摘要里点名 | 缺哪列说哪列，不用默认值顶替 |
| 空值 | 显示「缺失」 | **绝不**填 `0` / 空串 / 当天日期 |
| 脏行（行列数不符） | 取数摘要逐行报出行号，该行排除 | 显式报出，不静默丢弃 |
| 受理单结构校验不过 | 退出码 `4`，打印带 JSON Pointer 的问题清单 | **不产出任何产物**，不落地、不写回 |
| 凭据失效（`401` / `403`） | 提示重新配置凭据 | **不重试** |
| 上游超时 / `5xx` / `429` | 退避重试 ≤3 次 | 仍败则显式挂起并保留待写回载荷，单据状态不变 |

### 对接现有系统

- **区域平台 REST**：出站 HTTPS，凭据来自 `REGIONAL_CONSULT_BASE_URL` / `REGIONAL_CONSULT_TOKEN`；写操作一律带 `Idempotency-Key`，同键同体返原回执，同键异体返回 `409`。
- **院内模型端点**：OpenAI-compatible 协议（`POST {base}/chat/completions`），`base_url` / `api_key` / `model` / `timeout` 全部配置化；业务层只依赖一个网关抽象，不绑定具体厂商。
- **本院只读 SQL 视图**：连接串与只读账号从环境变量读；**连不上、字段改名、权限不足、结果为空**是四件不同的事，分别报错，不混为一谈。
- **HL7 v2 `ORU^R01`**：段缺失定位到具体段号并拒识该报告；`OBX-6` 单位缺省时不换算、转人工确认。

> 正式对接规范见 `docs/api-contract.md`；契约替身只出现在 `tests/`，产品代码按真实协议实现。

---

## 典型场景

### 场景 1：协调员早班处理新到的机构外会诊申请

1. 区域平台工作台提示有一件待受理的机构外会诊申请，协调员把基层导出的 xlsx 拖进小工具。
2. 小工具按本院目录归并字段，跑规则判定，给出**结构化受理单**和**缺项清单**（每条带文号与条款原文）。
3. 协调员逐条确认缺项，确认完才解锁写回，一键把「退回补件」写回平台；退回说明已按确认结果成文，直接粘进回执框。

```bash
# 1) 读材料、跑判定、落产物
cargo run --bin cli -- intake --input fixtures/basic_his_export.xlsx --out out/
# 2) 看缺项清单（每行带依据出处）
cat out/verdicts.csv
# 3) 把受理单贴给协调员核对
cat out/intake/REQ-SAMPLE-0001.md
```

### 场景 2：基层补齐材料后重投

1. 基层按退回说明补了「技术职务任职资格」，重新导出材料。
2. 协调员重跑同一命令；同一条请求号在本地按幂等键归属，上一次的受理结果不被这次覆盖。
3. 缺项清单为空 → 解锁写回「受理」，平台回执号回填到本地影子状态与台账。

```bash
# 重投后重跑；幂等键保证不产生第二条受理记录
cargo run --bin cli -- intake --input fixtures/basic_his_export.xlsx --out out/
```

### 场景 3：基层导出的 csv 是 GB18030，姓名里有生僻字

1. 基层用 csv 投递，文件编码是 GB18030，机构名与医师名里带生僻字。
2. 取数层按 BOM → UTF-8 → GB18030 的顺序判定编码，并把**实际使用的编码**记进来源标记。
3. 生僻字无损进入受理单，基层看到自己提交的名字没有被改成方块或问号。

```bash
cargo run --bin cli -- intake --input fixtures/basic_his_export_gb18030.csv --out out/
# 取数摘要里会打印「实际编码：GB18030」
```

---

## 输出样例

### 缺项清单 `out/verdicts.csv`

```csv
rule_id,field_path,severity,basis_doc,basis_clause,basis_quote,message
R1,invitation.invited_physician.title,阻断,国卫医发〔2018〕25号《远程医疗服务管理规范（试行）》,(三)远程会诊 步骤 1「发出邀请」,邀请至少应当包括邀请事由、目的、时间安排、患者相关病历摘要、拟邀请医师的专业和技术职务任职资格,缺「拟邀请医师技术职务任职资格」——依据 国卫医发〔2018〕25号《远程医疗服务管理规范（试行）》 (三)远程会诊 步骤 1「发出邀请」：邀请至少应当包括邀请事由、目的、时间安排、患者相关病历摘要、拟邀请医师的专业和技术职务任职资格
```

### 结构化受理单 `out/intake/<request_id>.md`

```markdown
# 机构外（远程）会诊受理单

- 请求编号：REQ-SAMPLE-0001
- 区域患者主索引：RP-SAMPLE-0001
- 来源机构：示例镇卫生院

## 一、会诊邀请五要素

| 要素 | 取值 |
|---|---|
| 邀请事由 | 慢性肾脏病合并难治性高血压，需上级医院专科意见 |
| 目的 | 评估是否需调整为血液透析通路并指导用药 |
| 时间安排 | 2026-03-12 上午 09:30 |
| 病历摘要 | 患者男，62 岁，反复乏力 3 个月…… |
| 拟邀请医师专业 | 肾内科 |
| 拟邀请医师技术职务任职资格 | 缺失 |

## 五、缺项清单（逐条带依据）
……
```

### 取数摘要（终端输出）

```
== 取数 ==
来源格式：xlsx
跳过表头前行：1、2
未识别列（已忽略，不进受理单）：备注

== 受理结果 ==
请求编号：REQ-SAMPLE-0001
缺项条数：1
  · [R1] invitation.invited_physician.title —— (三)远程会诊 步骤 1「发出邀请」
    依据原文：邀请至少应当包括邀请事由、目的、时间安排、患者相关病历摘要、拟邀请医师的专业和技术职务任职资格
```

---

## 概念 / 实测对照

### 视觉目标

`docs/concepts/` 放**结构化视觉目标卡**（本环境不具备图像生成能力，**不伪造概念图**）。目标形态：

- **起始态**：左侧待受理申请列表占约 40% 宽，右列受理侧栏为空态——一句院内口吻的提示 + 下一步该做什么；托盘气泡显示待受理件数。
- **首个可用瞬间**：右列在 3 秒内填满——受理单字段分组展示，缺项块固定在结构化字段下方，每条缺项后面紧跟「依据」链接，点开就是条款原文那一句。
- **成形态**：协调员逐条处理完缺项后，「写回」按钮才由灰变亮；写回成功显示平台回执号，失败显示可读原因与重试入口。
- **视觉基调**：像 Linear 的克制——一条申请一屏到底，不堆卡片；本产品自己的那一下是**每条缺项后面紧跟它的条款出处**。

### 实测证据

`docs/screenshots/` 存放**真实运行截图**——生产前端 `ui/index.html` 在真实浏览器引擎（Microsoft Edge headless）中的渲染（受理台即 Tauri `frontendDist=../ui`，浏览器渲染的即受理台真实界面）：

| 截图 | 视口 | 形态 |
|---|---|---|
| ![主屏满数据 1440](docs/screenshots/main-1440.png) | 1440×900 | 主屏满数据：左列待受理列表 + 右列受理侧栏 + 缺项块（依据可展开）+ 写回闸门 |
| ![中档宽度 1024](docs/screenshots/main-1024.png) | 1024×768 | 中档宽度：列表与侧栏比例调整，主按钮不被遮挡 |
| ![窄档宽度 768](docs/screenshots/main-768.png) | 768×900 | 窄档宽度：布局不塌（响应式断点） |
| ![移动视口 390](docs/screenshots/main-390.png) | 390×844 | 移动视口：继承 ≤768 堆叠布局（四视口 1440/1024/768/390 齐备） |
| ![加载态](docs/screenshots/state-loading.png) | 1440×900 | 加载态：骨架屏 + 「正在拉取待受理…」 |
| ![空态](docs/screenshots/state-empty.png) | 1440×900 | 空态：「今天没有待受理的机构外会诊」+ 下一步提示 |
| ![错态](docs/screenshots/state-error.png) | 1440×900 | 错态：「平台连接失败」+ 重试 / 查看挂起队列 |
| ![降级态](docs/screenshots/state-degraded.png) | 1440×900 | 降级态：紫条「模型未参与 · 映射项需人工确认」+ 写回保持禁用 |

> **诚实标注**：上面的「视觉目标」是设计意图（结构化文字描述），下面的「实测证据」是真实运行产物。两者在视觉上**必然有差距**：目标描述的是托盘常驻 + 双栏受理台的最终形态，实测截图记录的是受理台前端的真实渲染。**Tauri 桌面壳本身（托盘 / 窗口 / 命令层）在本离线工位机无法完整编译运行**——vendor 缓存缺少 Tauri 的 macOS 专属传递依赖（objc2-\* 系列），且本机无图形会话；桌面壳代码 / 打包配置 / 图标 / 能力声明已就位（见 `src-tauri/README.md` 的「环境限制」），起窗自检与 MSI·dmg 打包为未实连范围（需有网 + 图形会话）。**不生成事后效果图抹平差距。**

---

## 架构与数据流

```
   ┌───────────────────────┐
   │ 基层 HIS 导出材料      │
   │  xlsx（多表头/合并）    │
   │  csv（GB18030）        │
   └───────────┬───────────┘
               │ 取数适配层 src/ingest
               │  · 多表头识别（跳过表头前行并记录行号）
               │  · 合并单元格向下填充
               │  · 编码探测 BOM→UTF-8→GB18030
               │  · 空值标「缺失」，脏行逐行报出
               ▼
   ┌───────────────────────┐
   │ IntakeForm 内部统一结构 │  ← 四路取数产出同一结构，逐字段相等
   └───────────┬───────────┘
               │
        ┌──────┴───────┐
        ▼              ▼
 ┌─────────────┐  ┌────────────────────┐
 │ 归并层       │  │ 判定层 src/judge    │
 │ 别名归并      │  │ 规则表驱动          │
 │ 单位语义归一  │  │ 每条判定带条款出处   │
 │ (模型 + 规则) │  │ R1 五要素 / R4 三元组│
 └──────┬──────┘  └─────────┬──────────┘
        │                   │
        └─────────┬─────────┘
                  ▼
   ┌───────────────────────┐
   │ 受理单 JSON Schema 强制 │  不转型 / 不丢字段 / 不填默认值
   └───────────┬───────────┘
               │ 不过 → 只回问题清单，不落地不写回
               ▼
   ┌───────────────────────┐
   │ 产物落盘 src/out        │
   │ out/verdicts.csv       │ → 逐条确认 → 写回载荷 missing_items[]
   │ out/intake/<id>.md     │ → 侧栏呈现 + 受理台账
   └───────────────────────┘
```

### 关键不变量

- **空值不填零**：缺失一律显示「缺失」，绝不填 `0` / 空串 / 当天日期。
- **不静默改数**：单位不在字典里就拒识不换算并转人工；参考区间缺分组不套默认分组；模型不可达时退回规则版抽取并标「模型未参与」。
- **判定必有依据**：没有条款出处的判定不进缺项清单（渲染前过滤并计数上报）。
- **不合规不落地**：受理单不过 schema 时只回带 JSON Pointer 的问题清单，不产出产物、不写回、不推进状态。
- **写回幂等**：写操作带 `Idempotency-Key` 与请求体指纹；同键同体返原回执，同键异体显式冲突不覆盖；旧一次的重投结果晚回来不会擦掉新一次的状态。
- **主索引对不上一个片段都不给**：既往召回按区域主索引过滤，不按姓名模糊匹配。

---

## 安全与合规边界

- 本系统**不做诊断、不给治疗建议、不生成诊疗意见**：只做材料齐不齐的判定与口径对齐，判定依据全部来自公开的规范条款原文。
- 模型只承担**跨机构语义归并**（项目别名、单位写法、自由文本→固定字段、科室目录匹配）；**不产缺项、不产诊疗意见、不自动写回、不推进单据状态**。
- 写回区域平台前**必须逐条人工确认**缺项；模型降级态（模型未参与）**额外**要求映射项逐条确认，写回保持禁用。
- 日志与审计链**不落患者可识别明细**：只记录字段名、结论码与依据引用；姓名、住院号、身份证样式串在入日志前脱敏。
- 凭据一律从环境变量读取，代码与配置文件里无明文凭据；不写回院内 HIS。

---

## 验收与自检

| 验收项 | 命令 | 期望结果 |
|--------|------|----------|
| 单元测试全绿 | `cargo test --lib` | 全部通过（核心库不依赖 GUI，无图形环境可完整运行） |
| 端到端竖切可复现 | `cargo run --bin cli -- intake --input fixtures/basic_his_export.xlsx --out out/` | 退出码 0，产出 `out/verdicts.csv` 与 `out/intake/REQ-SAMPLE-0001.md` |
| 缺项清单带依据 | `grep -c 'basis_quote' out/verdicts.csv` | ≥ 1（表头 + 至少一条判定） |
| 第一条判定是「拟邀请医师技术职务任职资格」 | `grep 'invited_physician.title' out/verdicts.csv` | 命中 1 行 |
| 依据条款可核对 | `grep -o '国卫医发〔2018〕25号' out/verdicts.csv \| head -1` | 输出该文号 |
| GB18030 生僻字无损 | `cargo run --bin cli -- intake --input fixtures/basic_his_export_gb18030.csv --out out/` | 摘要打印「实际编码：GB18030」，受理单里机构名含生僻字原文 |
| doctor 脱敏自检 | `cargo run --bin cli -- doctor` | 缺凭据时退出码 `2` 且**不打印凭据值**（只输出「已配置/未配置」） |
| replay 离线重放 | `cargo run --bin cli -- replay --input fixtures/basic_his_export.xlsx --out out/` | 不联网，产出与界面一致的四类产物，退出码 0 |
| export 台账导出 | `cargo run --bin cli -- export --out out/ledger.csv --state accepted` | 台账 CSV（状态中文，与界面口径一致），支持状态与日期筛选 |
| 基准测试可复现 | `cargo test --lib bench -- --nocapture` | 10 材料 ×5 跑，缺项一致率 100%，刷新 `reports/benchmark.md` |
| 样例可重跑且一致 | `python3 scripts/make_fixtures.py` | 两次运行产物字节一致，不发起网络调用 |
| UI 审计 0 error | `python3 cf_ui_ref.py --audit cross-org-consult-intake` | 全部通过（无裸色值、裸字号、emoji 图标） |
| 关注区块在位 | `test -f qrcode.jpg && grep -q '## 关注我们' README.md` | 退出码 0 |

---

## 项目结构

```
cross-org-consult-intake/
├── Cargo.toml                 # 依赖清单与库/二进制目标（核心库 consult_core + cli）
├── Cargo.lock                 # 锁定依赖版本（可复现构建）
├── .gitignore                 # 排除运行时数据与构建产物；不排除 qrcode.jpg / tests/gold / reports
├── .env.example               # 凭据位样例（真实凭据只从环境变量读，本文件无密钥）
├── qrcode.jpg                 # README 关注区块素材
├── README.md                  # 本文件：产品说明
├── scripts/
│   ├── make_fixtures.py       # 生成真实形态脱敏样例（可重跑、字节一致、不联网）
│   ├── make_samples.py        # 生成批量样例（fixtures/batch/）
│   ├── annotate_gold.py       # 金标准夹具标注辅助
│   ├── check_tokens.py        # 设计令牌一致性检查
│   ├── check_ui_skeleton.py   # UI 骨架检查
│   ├── sync_sprite.py         # Lucide 图标精灵同步
│   └── sync_tokens.py         # 令牌同步
├── fixtures/
│   ├── basic_his_export.xlsx        # 多表头 + 纵向合并单元格 + 空值脏行（xlsx 投递）
│   ├── basic_his_export_gb18030.csv # GB18030 编码，含生僻字（csv 投递）
│   ├── conformance_sample.xlsx/.hl7 # 四路一致性夹具（同一逻辑样本的两种形态）
│   └── batch/                       # 批量样例（30 份，csv/xlsx 混合格式）
├── src/                       # 核心库 consult_core（不依赖 GUI，cargo test 无图形环境可完整运行）
│   ├── lib.rs                 # 核心库入口（模块声明）
│   ├── bench.rs               # 基准测试（10 材料 ×5 跑端到端计时 + 缺项一致率 + reports/benchmark.md）
│   ├── ops.rs                 # 运维子命令纯逻辑（doctor 脱敏自检 / 台账 CSV / 状态筛选）
│   ├── pipeline.rs            # 管线串接（取数 → 归并 → 判定 → schema → 四类产物）+ 双引擎边界
│   ├── core/
│   │   ├── model.rs           # IntakeForm 内部统一结构（四路取数产出同一结构）
│   │   ├── basis.rs           # 依据常量（R1–R8 文号·条款·原文）+ R9/R10 待确认清单
│   │   ├── rules.rs           # 规则表 registry（R1–R10 条目，算子 + 字段路径约定）
│   │   ├── schema.rs          # 受理单 JSON Schema 与 mini 强制校验器（含 if/then）
│   │   └── state.rs           # 单据状态机（6 状态 + 7 条合法迁移表 + 纯判定）
│   ├── ingest/                # 取数适配层（四路：xlsx / csv / HL7 / SQL 视图）
│   │   ├── mod.rs             # 公共件：表头同义词、向下填充、值单位拆分、来源标记
│   │   ├── trait.rs           # IntakeSource trait + 按扩展名分派
│   │   ├── file_xlsx.rs       # xlsx（多表头 / 合并单元格 / 脏行；自写最小 ZIP+XML 读取）
│   │   ├── file_csv.rs        # csv（编码探测 BOM→UTF-8→GB18030 / 生僻字 / 分隔符；自写 RFC4180）
│   │   ├── hl7_oru.rs         # HL7 v2 ORU^R01（段缺失定位 / OBX 单位缺省转人工）
│   │   ├── local_view.rs      # 本院只读 SQL 视图（方言适配 / 只读连接）
│   │   └── errors.rs          # 取数错误五类 + 可重试性
│   ├── judge/                 # 判定层（规则表 DSL 驱动，每条判定带条款出处）
│   │   ├── engine.rs          # 公共入口 judge / judge_with_registry + Verdict/Severity
│   │   └── dsl.rs             # 规则表 DSL（算子注册表 + 解释器；只认数据不认具体规则）
│   ├── normalize/             # 归并层（模型只做归并；规则只产缺项——边界在 pipeline）
│   │   ├── dict.rs            # 检验项目字典（配置加载 + 内置替身兜底）
│   │   ├── alias.rs           # 别名识别 + 同名不同项消歧（不选，列候选与判别依据）
│   │   ├── units.rs           # 单位语义归一 + 换算算式（四元组留痕；表外拒识不猜）
│   │   ├── ref_range.rs       # 参考区间归一（表内四元组；表外/分组未确认原样保留）
│   │   ├── triple.rs          # 检验项三元组抽取（来源可追溯 + 时间归一 + 机构映射）
│   │   ├── coding.rs          # 诊断编码三层校验（结构 / 字典 / 业务）+ 双填检查
│   │   ├── narrative.rs       # 自由文本病历摘要 → 固定字段（模型归并 + 规则兜底）
│   │   ├── service_match.rs   # 适应症与科室目录语义比对（目录外显式拒识）+ 网关降级
│   │   └── stability.rs       # 归并稳定性门禁（温度 0 / 一致率 / 压力批跑 / 映射确认闸门）
│   ├── model/                 # ModelGateway（provider-neutral；业务层不引用厂商 SDK）
│   │   ├── gateway.rs         # trait + 配置面 + 错误八类分类 + 纠正重试编排
│   │   ├── openai_compat.rs   # OpenAI-compatible HTTP 协议实现（真实出站）
│   │   ├── structured.rs      # 结构化输出 schema 强制 + 问题清单（JSON Pointer）
│   │   ├── audit.rs           # 调用审计（JSONL 分片轮转 + SQLite 表 + 敏感字段脱敏）
│   │   └── degrade.rs         # 降级路径（模型不可达 → 规则版抽取 + 紫标 + 禁写回）
│   ├── platform/              # 区域平台对接层（真实 HTTPS 出站，凭据从环境变量读）
│   │   ├── client.rs          # RegionalConsultClient 读侧四端点 + 错误语义分级
│   │   ├── errors.rs          # 退避重试（≤3）+ 显式挂起队列
│   │   ├── writeback.rs       # 写回 decisions（幂等头 + 回执回填 + 确认闸门）
│   │   └── reminders.rs       # 催办重投 reminders（材料包 + 批量部分失败挂起 + 导出）
│   ├── store/                 # 本地状态库（SQLite 影子状态；平台是权威源）
│   │   ├── db.rs              # 影子状态 / 事件审计链 / 幂等键 / 模型审计 + v1→v2 迁移
│   │   ├── idempotency.rs     # 幂等键 + epoch 闸门（旧一次迟到结果丢弃 + 记事件）
│   │   └── confirmation.rs    # 缺项逐条确认状态机（确认 / 忽略必填理由）
│   ├── recall/
│   │   └── recall.rs          # 既往机构外会诊召回（主索引精确过滤；对不上一个片段都不给）
│   ├── out/
│   │   └── render.rs          # 四类产物渲染（缺项清单 CSV / 受理单 MD / 退回通知 / 台账）
│   └── bin/
│       └── cli.rs             # 运维 CLI（intake / doctor / replay / export + 退出码约定）
├── src-tauri/                 # 桌面壳（Tauri v2 托盘常驻 + 主窗口；命令层只调用 consult_core）
│   ├── Cargo.toml             # tauri 2 + consult_core（package 映射）
│   ├── build.rs               # tauri-build
│   ├── tauri.conf.json        # frontendDist=../ui；打包 MSI/NSIS + .app/.dmg
│   ├── capabilities/default.json # 主窗口与托盘能力
│   ├── icons/icon.png         # RGBA PNG 托盘图标
│   ├── src/main.rs            # 托盘 + 气泡待受理数 + 三 command（不含业务判定）
│   └── README.md              # 桌面壳约定 + 环境限制（离线不可完整编译，如实记录）
├── ui/                        # 本地静态前端（受理台界面；令牌 tokens.css 为唯一真源）
│   ├── index.html             # 受理台结构（左列列表 + 右列侧栏 + 四态 + 图标精灵）
│   ├── tokens.css             # 设计令牌唯一真源（颜色/字号/间距/动效/焦点/降级）
│   ├── app.css                # 组件样式（一律 var(--token)；粘性表头 / tabular-nums / toast / 紫条）
│   ├── app.js                 # 交互（数据驱动列表 + 分页 + 写回闸门联动 + 反馈提示）
│   ├── icons/lucide-sprite.svg # Lucide 线性图标精灵（本地打包，无 emoji）
│   └── README.md              # 前端说明
├── design-system/default/     # 设计系统令牌真源（MASTER.md / tokens.css / tokens.json）
├── docs/
│   ├── concepts/visual-target.md # 结构化视觉目标卡（不伪造概念图）
│   ├── screenshots/           # 真实运行截图（Edge headless 渲染生产前端；README 记录采集口径）
│   ├── api-contract.md        # 区域平台 REST 契约（端点 / 字段 / 错误码 / 幂等语义）
│   └── DESIGN.md              # 设计令牌说明
├── reports/
│   ├── benchmark.md           # 基准测试报告（耗时对照诚实分列 + 测量条件 + 复现入口）
│   ├── gold-matrix.md/.csv    # 金标准混淆矩阵报告（precision/recall/拒判率）
│   └── stability.md           # 归并稳定性报告（5 次一致率 + 确定性参数）
└── tests/
    ├── conformance.rs         # 四路一致性（同一逻辑样本逐字段相等 + 来源标记白名单）
    ├── gold_matrix.rs         # 金标准 60 例对拍（门槛断言 + 报告落盘）
    ├── regional_client.rs     # 区域平台契约替身测试（13+ 例，本地替身服务器）
    ├── openai_stub.rs         # OpenAI-compatible 协议兼容测试（本地契约替身）
    ├── writeback_stub.rs      # 写回/催办集成测试（POST 替身 + 闸门 + 幂等 + 挂起）
    ├── vendor_discipline.rs   # 纪律 grep（src/ 无厂商 SDK 依赖 / 无测试专用分支）
    ├── gold/                  # 金标准夹具（人工标注，参与通过判定）
    └── stress/                # 压力集（200 例生成数据 + 材料文件，不参与通过判定）
```

---

## License

MIT

---

## 关注我们

欢迎扫码关注公众号，获取项目更新与交流加群：

![关注我们](qrcode.jpg)