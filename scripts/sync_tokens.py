#!/usr/bin/env python3
"""把 ui/tokens.css（唯一真源）同步到 design-system/default/。

用法：python3 scripts/sync_tokens.py
产出：design-system/default/tokens.css（加来源说明的副本）
       design-system/default/tokens.json（同名同值镜像）
任何令牌改动只改 ui/tokens.css，然后跑本脚本。
"""
import json
import pathlib
import re

ROOT = pathlib.Path(__file__).resolve().parent.parent
CSS = ROOT / "ui" / "tokens.css"
DS = ROOT / "design-system" / "default"

HEADER = ("/* 同步自唯一真源 ui/tokens.css（已按 uis/UI_BASELINE.md 改写）。\n"
          "   改样式请改 ui/tokens.css，本文件由 scripts/sync_tokens.py 重新生成。 */\n")


def kind(val: str) -> str:
    if val.startswith("#") or val.startswith("rgb"):
        return "color"
    if val.endswith("ms"):
        return "duration"
    if re.fullmatch(r"[\d.]+(rem|px)", val):
        return "dimension"
    if re.fullmatch(r"[\d.]+", val):
        return "number"
    return "other"


def main() -> None:
    css = CSS.read_text(encoding="utf-8")
    DS.mkdir(parents=True, exist_ok=True)
    (DS / "tokens.css").write_text(HEADER + css[css.index(":root {"):], encoding="utf-8")

    tokens = {m.group(1): m.group(2).strip()
              for m in re.finditer(r"^\s*(--[a-z0-9-]+)\s*:\s*([^;]+);", css, re.M)}
    out = {
        "$schema": "https://design-tokens.github.io/community-group/format/",
        "name": "cross-org-consult-intake",
        "canonicalSource": "ui/tokens.css",
        "note": "本文件由 ui/tokens.css 镜像生成，唯一真源是 ui/tokens.css；手改无效。",
        "tokens": {k: {"$value": v, "$type": kind(v)} for k, v in tokens.items()},
    }
    (DS / "tokens.json").write_text(json.dumps(out, ensure_ascii=False, indent=2) + "\n",
                                    encoding="utf-8")
    print(f"已同步 {len(tokens)} 个令牌 → {DS}")


if __name__ == "__main__":
    main()
