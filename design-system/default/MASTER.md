# Design System Master · 跨机构会诊受理系统

> **LOGIC:** 页面级规则见 `design-system/pages/[page-name].md`；没有页面文件时严格遵守本文件。
>
> **唯一真源：`ui/tokens.css`。** 本文件里的令牌值与它保持一致，改样式只改 `ui/tokens.css`，
> 改完跑 `python3 scripts/sync_tokens.py` 重新同步 `design-system/default/`。
> 硬约束：`uis/UI_BASELINE.md`（冲突时以基线为准）。

---

**Project:** 跨机构会诊受理系统
**Category:** 临床协调台（桌面常驻客户端 / Tauri v2 + WebView 渲染本地静态前端）
**Token files:** `ui/tokens.css`（唯一真源）、`design-system/default/tokens.css` + `tokens.json`（同步副本）
**Design Dials:** Variance 3/10（克制） | Motion 3/10（只在三处） | Density 7/10（核查类高密度）

---

## Global Rules

### Color Palette

| 角色 | Hex | CSS 变量 | 场景 |
|------|-----|----------|------|
| 页面背景 | `#F7F8F8` | `--color-bg-page` | 主屏底色 |
| 卡片背景 | `#FFFFFF` | `--color-bg-card` | 受理侧栏、列表卡 |
| 主文字 | `#1A1F24` | `--color-text-primary` | 正文 |
| 次要文字 | `#5B6670` | `--color-text-secondary` | 说明、时间、来源 |
| 主色（机构识别色·深青） | `#0E5A66` | `--color-primary` | 主按钮、选中态、关键数据 |
| 危险 | `#B42318` | `--color-danger` | 阻断项、写回失败 |
| 警告 | `#B54708` | `--color-warning` | 待确认、临界、口径待确认 |
| 成功 | `#067647` | `--color-success` | 通过、已闭环、写回成功 |
| 信息 | `#175CD3` | `--color-info` | 提示、依据出处 |
| 降级（模型未参与） | `#5925DC` | `--color-degraded` | 紫条「模型未参与 · 映射项需人工确认」 |

**Color Notes:** 中性色与语义四色取自 `uis/UI_BASELINE.md` 原文；主色为深青（医院机构识别色常见），
与 `--color-info` 拉开色相，避免同屏混淆。语义色**不得挪用为装饰**；状态不靠颜色单独承载，
必须同时有图标或文字（WCAG 1.4.1）。禁止纯黑 `#000`、饱和原色、渐变页面背景、玻璃拟态。

### Typography

- **Font:** 中文系统字体栈 `-apple-system, BlinkMacSystemFont, "PingFang SC", "HarmonyOS Sans SC", "Source Han Sans SC", "Microsoft YaHei", system-ui, sans-serif`
- **Mono:** `ui-monospace, "SF Mono", Menlo, Consolas, monospace`（报告号、编码、接口路径）
- **禁止联网字体**：院内网通常出不去，不引 Google Fonts / Outfit / Work Sans。
- **字号阶梯**：`--text-2xs` 11px / `--text-xs` 12px / `--text-sm` 13px / `--text-base` 14px /
  `--text-lg` 16px / `--text-xl` 20px / `--text-2xl` 26px / `--text-3xl` 32px（CSS 里一律 rem）。
- **字重**：只用 400 / 500 / 600，700 以上在中文里会糊。
- **数字**：表格数值列、缺项数、耗时一律 `font-variant-numeric: tabular-nums`。

### Spacing Variables

*Density: 7/10 — 核查类高密度*

| Token | Value | Usage |
|-------|-------|-------|
| `--space-1` | `4px` | 图标与文字间距 |
| `--space-2` | `8px` | 相邻控件、紧凑单元格 |
| `--space-3` | `12px` | 表单行内间距 |
| `--space-4` | `16px` | 卡片内边距、常规区块间距 |
| `--space-5` | `20px` | 宽松卡片内边距 |
| `--space-6` | `24px` | 区块之间、页面左右留白 |
| `--space-8` | `32px` | 大区块之间 |
| `--space-10` | `40px` | 页面顶部留白 |

### Radius & Shadow

| Token | Value | Usage |
|-------|-------|-------|
| `--radius-sm` | `4px` | 标签、状态胶囊底 |
| `--radius-md` | `6px` | 按钮、输入框 |
| `--radius-lg` | `10px` | 卡片、受理侧栏面板 |
| `--shadow-card` | `0 1px 2px rgba(26,31,36,.06)` | 卡片轻分层 |
| `--shadow-overlay` | `0 4px 12px rgba(26,31,36,.12)` | 浮层、下拉、tooltip |
| `--shadow-modal` | `0 12px 32px rgba(26,31,36,.18)` | 模态框 |

### Motion

| Token | Value | Usage |
|-------|-------|-------|
| `--dur-1` | `120ms` | 按钮按下位移 1px、开关、勾选 |
| `--dur-2` | `180ms` | 悬停、展开、tooltip |
| `--dur-3` | `240ms` | 受理单面板进出、抽屉、弹窗 |
| `--dur-4` | `320ms` | 路由切换、视图过渡 |
| `--ease-enter` | `cubic-bezier(.2,.8,.2,1)` | 入场 |
| `--ease-exit` | `cubic-bezier(.4,0,1,1)` | 出场 |
| `--ease-move` | `ease-in-out` | 位移 |

**本产品只允许三处动效**：① 按钮按下位移 1px（120ms）② 受理单面板进出（240ms）
③ 路由切换（320ms）。**禁止**入场交错动画、装饰性循环动效、动 `width/height/top/left`（改 `transform` 与 `opacity`）。
超过 400ms 的操作给即时反馈，超过 2s 给进度条，超过 10s 给分步日志 —— 核查类产品一次跑几十秒，没有进度就像「死了」。

---

## Component Specs

### Buttons

高度三档 32 / 36 / 44，圆角 `--radius-md`。**每屏最多一个 primary**。

```css
.btn {
  height: 36px;
  padding: 0 var(--space-4);
  border-radius: var(--radius-md);
  border: var(--border-width) solid transparent;
  font-size: var(--text-base);
  font-weight: var(--weight-medium);
  cursor: pointer;
  transition: background-color var(--dur-2) var(--ease-move),
              box-shadow var(--dur-1) var(--ease-move),
              transform var(--dur-1) var(--ease-move);
}
.btn-primary { background: var(--color-primary); color: var(--color-on-primary); }
.btn-primary:hover { background: var(--color-primary-hover); }
.btn-primary:active {
  transform: translateY(1px);              /* 按下位移 1px */
  background: var(--color-primary-active);
  box-shadow: var(--shadow-card);
}
.btn-secondary {
  background: var(--color-bg-card);
  color: var(--color-text-primary);
  border-color: var(--color-border-strong);
}
.btn:disabled {
  background: var(--color-bg-subtle);
  color: var(--color-text-disabled);
  cursor: not-allowed;
  transform: none;
}
```

### 焦点可见（所有可交互元素）

```css
:focus-visible {
  outline: var(--focus-ring-width) solid var(--color-ring);
  outline-offset: var(--focus-ring-offset);
}
```

**不准** `outline: none` 了事；焦点环与相邻色对比度 ≥ 3:1。

### Cards

```css
.card {
  background: var(--color-bg-card);
  border: var(--border-width) solid var(--color-border);
  border-radius: var(--radius-lg);
  box-shadow: var(--shadow-card);
}
```

### Inputs

label 常驻在输入框上方（不用 placeholder 当 label）；错误提示就近显示在字段下方，写清「错在哪、怎么改」。

```css
.input {
  height: 36px;
  padding: 0 var(--space-3);
  border: var(--border-width) solid var(--color-border-strong);
  border-radius: var(--radius-md);
  font-size: var(--text-base);
  background: var(--color-bg-card);
}
.input:focus-visible { border-color: var(--color-ring); }
.input[aria-invalid="true"] { border-color: var(--color-danger); }
```

### Tables（核查类产品的主界面）

- 表头粘性固定（`position: sticky`），行高 `--table-row-height`
- 行悬停 `--color-bg-hover`，选中 `--color-bg-selected`
- 数值列右对齐 + `font-variant-numeric: tabular-nums`
- 长文本截断加 `title` 或可展开
- 空态给文案与下一步动作，不给一张空白页
- 超过 200 行分页或虚拟滚动

### 提示（toast）

同一时刻最多一个，4 秒自动消失；写操作成功显示回执号，失败给可读原因与重试入口；提示不遮挡主操作。

---

## Style Guidelines

**Style:** 克制的企业级中后台 —— 靠 hairline 与轻阴影分层，不靠大色块；信息密度高，装饰为零。

**Keywords:** 克制、数据密集、可核对、状态清晰、不用颜色讲故事。

**Page Pattern:** 受理台（两栏）—— 左列待受理列表（导航），右列受理单侧栏（**主角**）。
**不采用** Hero + Features + CTA 这类官网版式：这是协调员每天开着的桌面工具，不是落地页。

---

## Anti-Patterns (Do NOT Use)

- ❌ **Emoji 当图标** —— 一律用本地打包的 Lucide SVG（这是「像 demo」的最强信号）
- ❌ **裸色值 / 裸字号 / 裸间距** —— 除 `0` / `1px` / `100%` 外一律 `var(--token)`
- ❌ **联网字体**（Google Fonts / Outfit / Work Sans）—— 院内网出不去
- ❌ **缺少 cursor:pointer** —— 所有可点击元素都要有
- ❌ **布局抖动的 hover** —— 改 `transform` / `opacity`，不改 `width` / `height`
- ❌ **低对比度文字** —— 正文与按钮文字 ≥ 4.5:1
- ❌ **瞬间状态变化** —— 过渡 120–320ms，走令牌
- ❌ **不可见的焦点态** —— 必须 `:focus-visible`
- ❌ **两个同权重的按钮** —— 一屏一个主角
- ❌ **用动效掩盖加载慢** —— 核查类产品要给进度与分步日志

---

## 降级

```css
@media (prefers-reduced-motion: reduce) {
  :root { --dur-1: 0ms; --dur-2: 0ms; --dur-3: 0ms; --dur-4: 0ms; }
}
```

时长归零后仍保留透明度变化，保证状态切换可感知。降级块必须存在（`uis/UI_BASELINE.md` 硬约束）。
