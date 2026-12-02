#!/usr/bin/env python3
# CHANGED: Generate and verify the v0.2 lifecycle statechart.
"""Render the lifecycle SVG with the Python standard library."""

from hashlib import sha256
from html import escape
from pathlib import Path
from xml.etree import ElementTree as ET


OUTPUT = Path(__file__).resolve().parents[1] / "assets/lifecycle-statechart.svg"
VIEW_BOX = "0 0 800 1200"
INK = "#ECEFF4"
SLATE = "#AAB5C3"
RUST = "#E69361"
FOREST = "#78BC8A"


def text(x, y, label, color=INK, size=15, kind="sans", weight=400):
    return (
        f'<text x="{x}" y="{y}" class="{kind}" font-size="{size}" '
        f'font-weight="{weight}" fill="{color}">{escape(label)}</text>'
    )


def card(x, y, width, height, title, lines, accent=SLATE):
    return [
        f'<rect x="{x}" y="{y}" width="{width}" height="{height}" '
        'rx="6" fill="#16191F" stroke="#363E4B"/>',
        f'<rect x="{x + 1}" y="{y + 12}" width="3" height="20" fill="{accent}"/>',
        text(x + 16, y + 27, title, accent, size=16, kind="mono", weight=700),
        *(text(x + 16, y + 51 + 20 * index, line) for index, line in enumerate(lines)),
    ]


def arrow(path, accent="slate"):
    return (
        f'<path d="{path}" class="{accent}" fill="none" stroke-width="1.5" '
        f'marker-end="url(#{accent}-tip)"/>'
    )


def dispatch():
    return [
        text(28, 90, "bitelock dispatch", size=16, kind="mono", weight=700),
        *card(28, 104, 424, 83, "PREPARING", (
            "Clean base, pinned policy, disjoint scope_files",
            "RepoLock held; prepare the owned worktree and ref",
        )),
        *card(497, 104, 275, 103, "Interrupted dispatch", (
            "doctor --fix verifies stale",
            "PREPARING or RUNNING ownership",
            "and marks BLOCKED after cleanup",
        )),
        arrow("M240 187 V220"),
        *card(28, 220, 424, 103, "RUNNING", (
            "Isolated git worktree · start with attempt 1",
            "Bounded Unix process group / Windows Job Object",
            "Recheck worktree identity and policy before staging",
        )),
        arrow("M240 323 V364"),
        text(253, 349, "worker exit 0", SLATE, 13),
        *card(28, 364, 424, 92, "Staged verification", (
            "eval → check --staged → gate --staged",
            "Require unchanged tree, diff and policy at each step",
        )),
        arrow("M452 292 H497", "rust"),
        arrow("M452 398 H497", "rust"),
        *card(497, 270, 275, 147, "Self-heal", (
            "Retryable attempt 1 failure",
            "Require confirmed process cleanup",
            "Compact JSON ≤ 16 KiB",
            "BITELOCK_FEEDBACK",
            "max_self_heal_retries = 1 (default)",
        ), RUST),
        arrow("M628 270 V240 H452", "rust"),
        text(516, 228, "attempt 2 retry", RUST, 13),
        arrow("M240 456 V497", "forest"),
        text(253, 482, "checks pass", FOREST, 13),
        arrow("M452 442 H567 V497", "rust"),
        text(579, 459, "terminal slot failure", RUST, 13),
        *card(28, 497, 424, 90, "READY_TO_MERGE", (
            "Supervisor commits verified staged tree",
            "Persist atomic v1 binding JSON",
        ), FOREST),
        *card(497, 497, 275, 123, "BLOCKED", (
            "On setup or terminal attempt failure",
            "Stop launching queued tasks",
            "Settle active processes",
            "Clean inactive worktrees; keep logs",
        ), RUST),
    ]


def merge_and_recovery():
    return [
        arrow("M240 587 V644", "forest"),
        text(28, 665, "bitelock merge [--all | --task TXX]", size=16, kind="mono", weight=700),
        *card(28, 678, 424, 145, "Prepare integration under RepoLock", (
            "Strict preflight: base, policy, bindings, scopes, receipts",
            "Scratch worktree: git merge --no-ff --no-commit",
            "Combined eval → check --staged → gate --staged",
            "Persist integration_oid and selected_task_ids",
            "Revalidate destination and worker refs",
        )),
        arrow("M240 823 V854"),
        *card(28, 854, 424, 87, "git merge --ff-only", (
            "Publish exact integration_oid under RepoLock",
            "Verify published ref and tree",
        ), FOREST),
        arrow("M240 941 V963", "forest"),
        text(253, 956, "task and scratch cleaned", FOREST, 13),
        arrow("M452 884 H634 V963", "rust"),
        text(646, 947, "cleanup fails", RUST, 13),
        *card(28, 963, 424, 68, "MERGED", (
            "Owned task worktree and ref cleaned",
        ), FOREST),
        *card(497, 963, 275, 68, "CLEANUP_PENDING", (
            "Integration already published",
        ), RUST),
        # CHANGED: Task recovery can finish while managed scratch residue remains.
        arrow("M634 1031 V1051", "rust"),
        *card(368, 1051, 404, 129, "bitelock doctor --fix", (
            "Verify published OID; clean owned task worktree/ref",
            "Record MERGED; scratch cleanup is best-effort",
            "Scratch residue: doctor.merge.scratch_leftover",
            "Safe to rerun without re-merging",
        )),
        arrow("M368 1116 H240 V1031", "forest"),
        text(249, 1105, "task cleanup verified", FOREST, 12),
        *card(497, 678, 275, 145, "Interrupted publication", (
            "READY_TO_MERGE with intent:",
            "doctor --fix reconciles a verified",
            "published OID; clears intent if base",
            "is unchanged and worktree intact;",
            "blocks after verified stale cleanup",
        ), SLATE),
    ]


def render():
    body = [
        '<defs>',
        '<style>',
        ".sans { font-family: 'Inter', 'Segoe UI', system-ui, sans-serif; }",
        ".mono { font-family: 'Cascadia Code', 'Consolas', monospace; }",
        f'.slate {{ stroke: {SLATE}; }} .rust {{ stroke: {RUST}; }} .forest {{ stroke: {FOREST}; }}',
        '</style>',
    ]
    for name, color in (("slate", SLATE), ("rust", RUST), ("forest", FOREST)):
        body.extend([
            f'<marker id="{name}-tip" viewBox="0 0 8 8" markerWidth="8" markerHeight="8" '
            'refX="8" refY="4" markerUnits="userSpaceOnUse" orient="auto">',
            f'<path d="M0 0 L8 4 L0 8 Z" fill="{color}"/>',
            '</marker>',
        ])
    body.extend([
        '</defs>',
        '<title id="chart-title">BITELOCK v0.2 LIFECYCLE</title>',
        '<desc id="chart-desc">Dispatch, staged verification, bounded retry, merge and crash recovery.</desc>',
        '<rect x="0.5" y="0.5" width="799" height="1199" rx="12" fill="#0E1013" stroke="#59636F"/>',
        f'<rect x="28" y="26" width="4" height="22" fill="{RUST}"/>',
        text(43, 44, "BITELOCK v0.2 LIFECYCLE", size=23, weight=700),
        '<path d="M28 62 H772 M28 627 H218 M262 627 H772" stroke="#363E4B"/>',
        *dispatch(),
        *merge_and_recovery(),
    ])
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{VIEW_BOX}" '
        'width="800" height="1200" role="img" aria-labelledby="chart-title chart-desc">\n'
        + "\n".join(f"  {line}" for line in body)
        + "\n</svg>\n"
    ).encode("utf-8")


def main():
    svg = render()
    if svg != render():
        raise RuntimeError("Repeated renders differ")
    ns = "{http://www.w3.org/2000/svg}"
    root = ET.fromstring(svg)
    if root.tag != ns + "svg" or root.get("viewBox") != VIEW_BOX:
        raise ValueError("Invalid lifecycle SVG root or viewBox")
    if OUTPUT.exists() and OUTPUT.read_bytes() == svg:
        print(f"{OUTPUT.name}: verified XML; existing bytes match repeated renders")
    else:
        OUTPUT.write_bytes(svg)
        print(f"{OUTPUT.name}: verified XML; wrote deterministic bytes")
    print(f"SHA-256 {sha256(svg).hexdigest()}")


if __name__ == "__main__":
    main()
