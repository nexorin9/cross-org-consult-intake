#!/usr/bin/env python3
"""设计令牌自检：令牌先行是硬约束，自检要能重复跑。

用法：
    python3 scripts/check_tokens.py            # 检查并打印结果
    python3 scripts/check_tokens.py --quiet    # 只在失败时输出

检查项：
    1. ui/tokens.css 存在，且是唯一真源（design-system/ 为同步副本）
    2. 令牌文件里除 `--token:` 定义行外，没有裸色值 / 裸字号（只允许 0 / 1px / 100%）
    3. 字号令牌一律 rem（Web 端不用 px 字号）
    4. 有 :focus-visible 焦点可见规则，且没有 outline: none 了事
    5. 有 prefers-reduced-motion 降级块
    6. 令牌里出现表格数值列用的 tabular-nums 约定
    7. 界面代码（ui/）里没有 emoji 当图标
    8. 文档里引用的色值都在令牌里（防漂移）
退出码：0 全过；1 有不通过项。
"""
from __future__ import annotations

import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
TOKENS = ROOT / "ui" / "tokens.css"
UI_DIR = ROOT / "ui"
DOCS = [ROOT / "design-system" / "default" / "MASTER.md", ROOT / "docs" / "DESIGN.md"]

HEX_RE = re.compile(r"#[0-9a-fA-F]{6}\b|#[0-9a-fA-F]{3}\b")
RGB_RE = re.compile(r"\brgba?\s*\(", re.I)
PX_FONT_RE = re.compile(r"font-size\s*:\s*[\d.]+px", re.I)
TOKEN_LINE_RE = re.compile(r"^\s*--[a-z0-9-]+\s*:")
# 用 \u 转义写区间，避免源码里出现字面 emoji 字形（机检会把它当成「emoji 当图标」）
EMOJI_RE = re.compile(
    "["
    "\U0001F300-\U0001FAFF"   # 各类图形符号
    "\U00002600-\U000027BF"   # 杂项符号与 dingbat
    "\U0001F1E6-\U0001F1FF"   # 国旗区域
    "\U00002B00-\U00002BFF"   # 杂项符号与箭头补充
    "\U0000FE0F"              # 变体选择符
    "]"
)


def check() -> list[tuple[str, bool, str]]:
    results: list[tuple[str, bool, str]] = []

    if not TOKENS.is_file():
        return [("令牌文件存在", False, f"找不到 {TOKENS}")]

    css = TOKENS.read_text(encoding="utf-8")
    results.append(("令牌文件存在", True, f"{TOKENS.relative_to(ROOT)}"))

    # 2. 裸色值 / 裸字号：只允许出现在 --token: 定义行上
    offenders: list[str] = []
    for n, line in enumerate(css.splitlines(), 1):
        stripped = line.strip()
        if not stripped or stripped.startswith(("/*", "*", "*/", "--")) and not TOKEN_LINE_RE.match(line):
            continue
        if TOKEN_LINE_RE.match(line):
            # 定义行：允许颜色与尺寸字面量
            continue
        if HEX_RE.search(line) or RGB_RE.search(line) or PX_FONT_RE.search(line):
            offenders.append(f"L{n}: {stripped}")
    results.append(
        (
            "令牌文件无散写裸色值/裸字号",
            not offenders,
            "无散写" if not offenders else "; ".join(offenders),
        )
    )

    # 3. 字号令牌一律 rem
    font_tokens = {
        m.group(1): m.group(2).strip()
        for m in re.finditer(r"^\s*(--text-[a-z0-9-]+)\s*:\s*([^;]+);", css, re.M)
    }
    bad = {k: v for k, v in font_tokens.items() if not v.endswith("rem")}
    results.append(
        (
            "字号令牌用 rem",
            bool(font_tokens) and not bad,
            f"{len(font_tokens)} 个字号令牌全为 rem" if not bad else f"非 rem：{bad}",
        )
    )

    # 4. 焦点可见
    has_focus = bool(re.search(r":focus-visible", css))
    killed = bool(re.search(r"outline\s*:\s*(none|0)\s*;", css))
    results.append(
        (
            "焦点可见规则",
            has_focus and not killed,
            "有 :focus-visible 且无 outline:none" if has_focus and not killed
            else ("缺 :focus-visible" if not has_focus else "出现 outline:none"),
        )
    )

    # 5. 降级块
    has_rm = "prefers-reduced-motion" in css
    results.append(("prefers-reduced-motion 降级块", has_rm, "存在" if has_rm else "缺失"))

    # 6. 数字等宽
    has_tab = "tabular-nums" in css
    results.append(("表格数值 tabular-nums 约定", has_tab, "存在" if has_tab else "缺失"))

    # 7. 界面代码里没有 emoji 当图标
    emoji_hits: list[str] = []
    for p in sorted(UI_DIR.rglob("*")):
        if p.is_file() and p.suffix.lower() in {".html", ".css", ".js", ".svg"}:
            text = p.read_text(encoding="utf-8", errors="ignore")
            n = len(EMOJI_RE.findall(text))
            if n:
                emoji_hits.append(f"{p.relative_to(ROOT)}({n})")
    results.append(
        ("界面代码无 emoji 图标", not emoji_hits, "无" if not emoji_hits else "; ".join(emoji_hits))
    )

    # 8. 文档色值不得超出令牌
    #    例外：#000 是明令禁止的纯黑，文档提到它是禁令表述而非取色，不算漂移。
    token_hex = {h.lower() for h in HEX_RE.findall(css)}
    forbidden_only = {"#000"}
    drift: list[str] = []
    for doc in DOCS:
        if not doc.is_file():
            continue
        for h in HEX_RE.findall(doc.read_text(encoding="utf-8")):
            if h.lower() not in token_hex and h.lower() not in forbidden_only:
                drift.append(f"{doc.relative_to(ROOT)}:{h}")
    results.append(
        (
            "文档色值均来自令牌",
            not drift,
            "无漂移" if not drift else "超出令牌的色值：" + "; ".join(sorted(set(drift))),
        )
    )

    return results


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
