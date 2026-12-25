#!/usr/bin/env python3
"""把 index.html 里内联的图标精灵抽出成独立随包文件 ui/icons/lucide-sprite.svg。

为什么内联：Tauri v2 的 WebView 在 asset:// 协议下不允许 <use> 跨文档引用外部 SVG，
外链精灵会静默失效（图标位置空白且无报错）。所以运行期用的是 index.html 内联的
<symbol> 精灵；本脚本把同一份精灵另存为独立文件，供复用与核对，两份必须保持一致。

用法：python3 scripts/sync_sprite.py          # 生成 / 覆盖独立精灵文件
      python3 scripts/sync_sprite.py --check  # 只比对，不写文件；有差异则退出码 1
"""
from __future__ import annotations

import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
HTML = ROOT / "ui" / "index.html"
SPRITE = ROOT / "ui" / "icons" / "lucide-sprite.svg"

BLOCK_RE = re.compile(r'<svg class="icon-sprite".*?</svg>', re.S)
SYMBOL_RE = re.compile(r'<symbol\s+id="([^"]+)"[^>]*>', re.S)

HEADER = """<!-- 图标精灵（本地打包的 Lucide 线性图标，24x24 / stroke 2 / round cap）。
     本文件由 scripts/sync_sprite.py 从 ui/index.html 抽取生成，请勿手改；
     运行时界面用的是 index.html 内的联精灵，本文件供复用与核对。 -->
"""


def extract(html: str) -> str:
    m = BLOCK_RE.search(html)
    if not m:
        raise SystemExit("index.html 里找不到内联图标精灵块")
    return m.group(0)


def main() -> int:
    html = HTML.read_text(encoding="utf-8")
    block = extract(html)
    target = HEADER + block.replace('<svg class="icon-sprite"', '<svg class="icon-sprite" xmlns="http://www.w3.org/2000/svg"')

    if "--check" in sys.argv:
        if not SPRITE.is_file():
            print(f"[FAIL] 缺少独立精灵文件 {SPRITE.relative_to(ROOT)}")
            return 1
        cur = SPRITE.read_text(encoding="utf-8")
        a = set(SYMBOL_RE.findall(block))
        b = set(SYMBOL_RE.findall(cur))
        if a != b:
            only_a = sorted(a - b)
            only_b = sorted(b - a)
            print(f"[FAIL] 精灵不一致：仅 index.html 有 {only_a}；仅独立文件有 {only_b}")
            return 1
        print(f"[PASS] 图标精灵一致（{len(a)} 个 symbol）")
        return 0

    SPRITE.parent.mkdir(parents=True, exist_ok=True)
    SPRITE.write_text(target, encoding="utf-8")
    print(f"已写出 {SPRITE.relative_to(ROOT)}（{len(SYMBOL_RE.findall(block))} 个 symbol）")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
