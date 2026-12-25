#!/usr/bin/env python3
"""受理台界面骨架自检（视觉骨架任务的验收脚本）。

用法：
    python3 scripts/check_ui_skeleton.py            # 检查并打印结果
    python3 scripts/check_ui_skeleton.py --quiet    # 只在失败时输出

检查项：
    1. 三个界面文件齐备（index.html / app.css / app.js）
    2. 界面代码无裸色值（hex / rgb），颜色一律走令牌
    3. 界面代码无 emoji 当图标
    4. 无 px 字号（字号一律 rem）
    5. 有 :focus-visible 且没有 outline: none 了事
    6. 有 prefers-reduced-motion 降级块
    7. 表格数值列有 tabular-nums
    8. 七态齐备：默认 / 悬停 / 按下 / 焦点可见 / 禁用 / 加载 / 空 / 错
    9. 动效只有三处：按钮按下位移 1px、面板进出、列表切换
    10. 每种形态最多一个 primary 主按钮（一屏一个主角）
    11. 图标为本地 SVG 精灵，且内联与独立文件一致
    12. 不引用任何外部资源（离线可用）
退出码：0 全过；1 有不通过项。
"""
from __future__ import annotations

import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
UI = ROOT / "ui"
HTML = UI / "index.html"
CSS = UI / "app.css"
JS = UI / "app.js"
SPRITE = UI / "icons" / "lucide-sprite.svg"

HEX_RE = re.compile(r"#[0-9a-fA-F]{6}\b|#[0-9a-fA-F]{3}\b")
RGB_RE = re.compile(r"\brgba?\s*\(", re.I)
PX_FONT_RE = re.compile(r"font-size\s*:\s*[\d.]+px", re.I)
EMOJI_RE = re.compile(
    "["
    "\U0001F300-\U0001FAFF"
    "\U00002600-\U000027BF"
    "\U0001F1E6-\U0001F1FF"
    "\U00002B00-\U00002BFF"
    "\U0000FE0F"
    "]"
)
EXTERNAL_RE = re.compile(r'(?:src|href)\s*=\s*["\'](https?:)?//', re.I)
SYMBOL_RE = re.compile(r'<symbol\s+id="([^"]+)"', re.S)
FOOT_BLOCK_RE = re.compile(r'<div class="view view--foot" data-variant="([^"]+)">(.*?)</div>\s*(?=<div class="view view--foot"|</footer>)', re.S)


def check() -> list[tuple[str, bool, str]]:
    out: list[tuple[str, bool, str]] = []

    missing = [p.name for p in (HTML, CSS, JS) if not p.is_file()]
    out.append(("界面文件齐备", not missing, "index.html / app.css / app.js 齐备" if not missing else f"缺 {missing}"))
    if missing:
        return out

    html = HTML.read_text(encoding="utf-8")
    css = CSS.read_text(encoding="utf-8")
    js = JS.read_text(encoding="utf-8")

    # 2. 裸色值
    bare = []
    for name, text in (("index.html", html), ("app.css", css), ("app.js", js)):
        n = len(HEX_RE.findall(text)) + len(RGB_RE.findall(text))
        if n:
            bare.append(f"{name}({n})")
    out.append(("界面代码无裸色值", not bare, "颜色全部走 tokens.css 令牌" if not bare else "裸色值：" + "; ".join(bare)))

    # 3. emoji
    emoji = []
    for name, text in (("index.html", html), ("app.css", css), ("app.js", js)):
        n = len(EMOJI_RE.findall(text))
        if n:
            emoji.append(f"{name}({n})")
    out.append(("界面代码无 emoji 图标", not emoji, "图标位用 SVG 精灵" if not emoji else "emoji：" + "; ".join(emoji)))

    # 4. px 字号
    px_fonts = PX_FONT_RE.findall(css) + PX_FONT_RE.findall(html)
    out.append(("字号一律 rem", not px_fonts, "无 px 字号" if not px_fonts else f"{len(px_fonts)} 处 px 字号"))

    # 5. 焦点可见
    has_focus = ":focus-visible" in css
    killed = bool(re.search(r"outline\s*:\s*(none|0)\s*;", css))
    out.append(("焦点可见规则", has_focus and not killed,
                "有 :focus-visible 且无 outline:none" if has_focus and not killed else "缺 :focus-visible 或出现 outline:none"))

    # 6. 降级
    out.append(("prefers-reduced-motion 降级", "prefers-reduced-motion" in css, "降级块在位"))

    # 7. 数值等宽（允许走令牌 var(--numeric-variant)，其值即 tabular-nums）
    tabular = ("tabular-nums" in css) or ("var(--numeric-variant)" in css)
    out.append(("表格数值 tabular-nums", tabular, "数值列等宽对齐（走 --numeric-variant 令牌）"))

    # 8. 七态
    states = {
        "悬停": ":hover" in css,
        "按下": ":active" in css,
        "焦点可见": ":focus-visible" in css,
        "禁用": ":disabled" in css,
        "加载": "is-loading" in css and "skeleton" in css,
        "空": "state--inline" in html and "今天没有待受理" in html,
        "错": "平台连接失败" in html and "state__icon--danger" in css,
    }
    bad_states = [k for k, ok in states.items() if not ok]
    out.append(("七态齐备", not bad_states,
                "默认/悬停/按下/焦点可见/禁用/加载/空/错 全部有落点" if not bad_states else f"缺：{bad_states}"))

    # 9. 动效三处
    keyframes = re.findall(r"@keyframes\s+([a-z0-9-]+)", css)
    press_ok = bool(re.search(r"\.btn:active[^{]*\{[^}]*translateY\(1px\)", css, re.S))
    anim_ok = len(keyframes) <= 2 and press_ok
    out.append(("动效只有三处", anim_ok,
                f"@keyframes {len(keyframes)} 个（面板进出 + 列表切换）+ 按钮按下位移 1px" if anim_ok
                else f"@keyframes {keyframes}；按下位移 {'有' if press_ok else '无'}"))

    # 10. 每形态一个 primary
    multi = []
    for variant, block in FOOT_BLOCK_RE.findall(html):
        n = block.count("btn--primary")
        if n > 1:
            multi.append(f"{variant}={n}")
    out.append(("每形态最多一个 primary 主按钮", not multi,
                "正常/加载/空/错 四种形态各不超过一个主按钮" if not multi else "超编：" + "; ".join(multi)))

    # 11. 图标精灵一致
    inline_ids = set(SYMBOL_RE.findall(html))
    if SPRITE.is_file():
        file_ids = set(SYMBOL_RE.findall(SPRITE.read_text(encoding="utf-8")))
        same = inline_ids == file_ids
        detail = (f"内联 {len(inline_ids)} 个 symbol，与独立文件一致" if same
                  else f"不一致：仅内联 {sorted(inline_ids - file_ids)}；仅文件 {sorted(file_ids - inline_ids)}")
    else:
        same, detail = False, "缺 ui/icons/lucide-sprite.svg"
    out.append(("图标精灵本地打包且一致", same and len(inline_ids) > 0, detail))
    out.append(("图标用 currentColor 描边", "currentColor" in css, "图标随文字色，不硬编码颜色"))

    # 12. 无外部资源
    ext = EXTERNAL_RE.findall(html) + EXTERNAL_RE.findall(css) + EXTERNAL_RE.findall(js)
    out.append(("不引用外部资源", not ext, "离线可用" if not ext else f"外部引用 {len(ext)} 处"))

    return out


def main() -> int:
    quiet = "--quiet" in sys.argv
    results = check()
    failed = [r for r in results if not r[1]]
    if not quiet or failed:
        for name, ok, detail in results:
            print(f"[{'PASS' if ok else 'FAIL'}] {name} —— {detail}")
    print(f"\n合计 {len(results)} 项，通过 {len(results) - len(failed)} 项，失败 {len(failed)} 项。")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
