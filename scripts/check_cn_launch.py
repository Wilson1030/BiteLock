#!/usr/bin/env python3
"""Deterministic checks for the Chinese launch draft (launch/cn-launch.md).

Verifies structure, required install snippets, banned AI-flavored wording,
emoji absence, referenced assets, and the requested CJK character budget.
Exit code 0 means every assertion passed.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DOC = ROOT / "launch" / "cn-launch.md"

REPO_URL = "https://github.com/Wilson1030/BiteLock"
INSTALL = "npx bitelock init"

BANNED_PHRASES = [
    "赋能",
    "降本增效",
    "重塑",
    "颠覆",
    "一站式",
    "全链路",
    "痛点",
    "极致",
    "丝滑",
    "保驾护航",
    "强强联合",
    "开箱即用",
    "应运而生",
    "值得注意",
    "总而言之",
    "综上所述",
    "不仅",
    "你是否也曾",
    "让我们一起",
]

# Hype-heading shapes that make a post read like a press release.
BANNED_HEADING_PATTERNS = [
    r"三大核心亮点",
    r"核心亮点",
    r"产品亮点",
    r"功能亮点",
]

EMOJI_RE = re.compile(
    "["
    "\U0001f000-\U0001faff"
    "\u2600-\u27bf"
    "\u2b00-\u2bff"
    "\ufe0f"
    "\u203c\u2049"
    "\u2190-\u21ff"
    "\u2300-\u23ff"
    "]+"
)

CJK_RE = re.compile(r"[\u4e00-\u9fff]")
FENCE_RE = re.compile(r"```.*?```", re.S)
ASSET_RE = re.compile(r"assets/[A-Za-z0-9._/-]+")

failures: list[str] = []


def check(condition: bool, message: str) -> None:
    if not condition:
        failures.append(message)


def cjk_count(chunk: str) -> int:
    return len(CJK_RE.findall(FENCE_RE.sub("", chunk)))


def main() -> int:
    check(DOC.is_file(), f"missing deliverable: {DOC}")
    if not DOC.is_file():
        print("\n".join(f"FAIL: {m}" for m in failures))
        return 1

    text = DOC.read_text(encoding="utf-8")

    check("## 版本一" in text, "version one heading missing")
    check("## 版本二" in text, "version two heading missing")
    check("V2EX" in text, "version one must name the V2EX channel")
    check("Linux.do" in text, "version one must name the Linux.do channel")
    check("即刻" in text, "version two must name the 即刻 channel")
    check(text.count(REPO_URL) >= 2, "repo URL must appear in both drafts")
    check(text.count(INSTALL) >= 2, "install command must appear in both drafts")
    check("assets/demo.gif" in text, "version one hint must reference assets/demo.gif")
    check(
        "assets/demo.mp4" in text or "assets/dispatch-demo.mp4" in text,
        "version two hint must reference a demo video",
    )

    for phrase in BANNED_PHRASES:
        check(phrase not in text, f"banned AI-flavored phrase present: {phrase}")

    for pattern in BANNED_HEADING_PATTERNS:
        check(
            re.search(pattern, text) is None,
            f"banned hype heading present: {pattern}",
        )

    emoji_hits = sorted(set(EMOJI_RE.findall(text)))
    check(not emoji_hits, f"emoji present: {emoji_hits}")

    for asset in sorted(set(ASSET_RE.findall(text))):
        check((ROOT / asset).is_file(), f"referenced asset missing on disk: {asset}")

    v1_heading = text.index("## 版本一")
    v1_start = text.index("### 正文", v1_heading)
    v1_end = text.index("## 版本二", v1_start)
    v1_body = text[v1_start + len("### 正文"): v1_end]
    v2_start = text.rindex("### 正文")
    v2_body = text[v2_start + len("### 正文"):]

    v1_cjk = cjk_count(v1_body)
    v2_cjk = cjk_count(v2_body)
    check(350 <= v1_cjk <= 450, f"version one body CJK count out of range: {v1_cjk} (want 350-450)")
    check(140 <= v2_cjk <= 180, f"version two body CJK count out of range: {v2_cjk} (want 140-180)")

    # Concrete repo facts that must not drift from README.md.
    for fact in ["4.14 MiB", "12/12", "0 误报", "v0.2.0"]:
        check(fact in text, f"missing repo fact: {fact}")

    print(f"version one body: {v1_cjk} CJK chars")
    print(f"version two body: {v2_cjk} CJK chars")
    print(f"assets referenced: {len(set(ASSET_RE.findall(text)))}")
    if failures:
        for message in failures:
            print(f"FAIL: {message}")
        return 1
    print("PASS: launch/cn-launch.md meets all checks")
    return 0


if __name__ == "__main__":
    sys.exit(main())
