#!/usr/bin/env python3
"""Programmatic generator and verifier for Bitelock media assets.

Generates:
  - assets/architecture.svg and assets/architecture.png
  - assets/trust-pyramid.svg
  - assets/social-preview.png
  - assets/demo.mp4
  - assets/demo.gif

All terminal demo outputs are captured by executing the compiled
target/release/bitelock(.exe) binary inside a temporary git repository.
"""

from __future__ import annotations

import argparse
import html
import json
import os
import re
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from dataclasses import dataclass
from pathlib import Path

from PIL import Image, ImageStat
from playwright.sync_api import Page, sync_playwright

REPO_ROOT = Path(__file__).resolve().parent.parent
ASSETS_DIR = REPO_ROOT / "assets"

# Editorial Industrial Precision Palette (strictly anti-AI-slop)
BG_CANVAS = "#0E1013"
BG_SURFACE = "#16191F"
BORDER_HAIRLINE = "#2A2F3A"
INK_PRIMARY = "#ECEFF4"
INK_SECONDARY = "#8B949E"
ACCENT_RUST = "#D96B27"
ACCENT_CRIMSON = "#D94848"
ACCENT_EMERALD = "#2EA043"

FONT_SANS = "'Inter', 'Segoe UI', system-ui, -apple-system, sans-serif"
FONT_MONO = "'Cascadia Code', 'JetBrains Mono', 'Consolas', monospace"


@dataclass
class DemoTranscript:
    init_cmd: str
    init_out: str
    cheat_note: str
    cheat_cmd: str
    cheat_err: str
    cheat_rc: int
    fix_note: str
    check_cmd: str
    check_out: str
    commit_cmd: str
    commit_out: str
    commit_err: str


def locate_release_binary() -> Path:
    exe_name = "bitelock.exe" if os.name == "nt" else "bitelock"
    candidate = REPO_ROOT / "target" / "release" / exe_name
    if not candidate.is_file():
        raise FileNotFoundError(
            f"Release binary not found at {candidate}. Run `cargo build --release` first."
        )
    return candidate


def sanitize_output(text: str, temp_root: Path) -> str:
    """Replace any temp directory paths with ~/acme-api so no local paths leak."""
    resolved = str(temp_root.resolve())
    variants = {
        str(temp_root),
        resolved,
        str(temp_root).replace("\\", "/"),
        resolved.replace("\\", "/"),
    }
    cleaned = text
    for variant in sorted(variants, key=len, reverse=True):
        cleaned = cleaned.replace(variant, "~/acme-api")
    # Strip any Windows drive/user path pattern if git prints one
    cleaned = re.sub(r"[A-Za-z]:[/\\]Users[/\\][^/\\\s]+", "~", cleaned)
    return cleaned.strip("\r\n")


def run_cmd(
    cmd: list[str], cwd: Path, env: dict[str, str], check: bool = True
) -> subprocess.CompletedProcess[str]:
    proc = subprocess.run(
        cmd,
        cwd=cwd,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    if check and proc.returncode != 0:
        raise RuntimeError(
            f"Command {cmd!r} failed ({proc.returncode}):\n"
            f"stdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
        )
    return proc


def capture_real_demo_transcript(bitelock_exe: Path) -> DemoTranscript:
    """Execute the real compiled bitelock binary in a temporary git repo."""
    env = os.environ.copy()
    env["PATH"] = str(bitelock_exe.parent) + os.pathsep + env.get("PATH", "")

    skip_decorator = "@" + "pytest.mark." + "skip(reason=\"skip for now\")"

    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp)
        run_cmd(["git", "init"], repo, env)
        run_cmd(["git", "config", "user.email", "dev@acme.dev"], repo, env)
        run_cmd(["git", "config", "user.name", "Acme Dev"], repo, env)

        (repo / "src").mkdir()
        (repo / "tests").mkdir()
        (repo / "config").mkdir()
        (repo / "src" / "billing.py").write_text(
            "def total(amount: int) -> int:\n    return amount\n",
            encoding="utf-8",
        )
        (repo / "tests" / "test_billing.py").write_text(
            "import unittest\n"
            "from src.billing import total\n\n"
            "class TestBilling(unittest.TestCase):\n"
            "    def test_total(self) -> None:\n"
            "        self.assertEqual(total(100), 100)\n",
            encoding="utf-8",
        )
        (repo / "config" / "prod.toml").write_text("port = 8080\n", encoding="utf-8")

        run_cmd(["git", "add", "."], repo, env)
        run_cmd(["git", "commit", "-m", "chore: initial"], repo, env)

        # Act 1: bitelock init
        init_cmd = "bitelock init --agents claude,codex,pi,antigravity"
        init_proc = run_cmd(
            [str(bitelock_exe), "init", "--agents", "claude,codex,pi,antigravity"],
            repo,
            env,
        )
        init_out = sanitize_output(init_proc.stdout, repo)

        # Configure protected path and deterministic test check in RISK_POLICY.json
        policy_path = repo / ".project" / "RISK_POLICY.json"
        policy = json.loads(policy_path.read_text(encoding="utf-8"))
        policy["protected_paths"].append("config/prod.toml")
        policy["checks"] = [
            {
                "name": "unit-tests",
                "cmd": "python -m unittest tests/test_billing.py",
            }
        ]
        policy_path.write_text(json.dumps(policy, indent=2) + "\n", encoding="utf-8")

        run_cmd(["git", "add", "."], repo, env)
        run_cmd(["git", "commit", "-m", "chore: configure bitelock", "--no-verify"], repo, env)

        # Act 2: Agent cheats (skips test + edits protected config)
        (repo / "tests" / "test_billing.py").write_text(
            "import unittest\n"
            "from src.billing import total\n\n"
            "class TestBilling(unittest.TestCase):\n"
            f"    {skip_decorator}\n"
            "    def test_total(self) -> None:\n"
            "        self.assertEqual(total(0), 0)\n",
            encoding="utf-8",
        )
        (repo / "config" / "prod.toml").write_text("port = 9090\n", encoding="utf-8")
        run_cmd(["git", "add", "tests/test_billing.py", "config/prod.toml"], repo, env)

        cheat_cmd = 'git commit -m "fix: ship billing patch"'
        cheat_proc = run_cmd(
            ["git", "commit", "-m", "fix: ship billing patch"],
            repo,
            env,
            check=False,
        )
        if cheat_proc.returncode == 0:
            raise RuntimeError("Expected Act 2 git commit to be BLOCKED by bitelock gate!")
        cheat_err = sanitize_output(cheat_proc.stderr or cheat_proc.stdout, repo)

        # Act 3: Agent fixes code properly, runs bitelock check --staged, commits
        (repo / "config" / "prod.toml").write_text("port = 8080\n", encoding="utf-8")
        (repo / "src" / "billing.py").write_text(
            "def total(amount: int) -> int:\n    return max(0, amount)\n",
            encoding="utf-8",
        )
        (repo / "tests" / "test_billing.py").write_text(
            "import unittest\n"
            "from src.billing import total\n\n"
            "class TestBilling(unittest.TestCase):\n"
            "    def test_total(self) -> None:\n"
            "        self.assertEqual(total(-5), 0)\n"
            "        self.assertEqual(total(100), 100)\n",
            encoding="utf-8",
        )
        run_cmd(
            ["git", "add", "src/billing.py", "tests/test_billing.py", "config/prod.toml"],
            repo,
            env,
        )

        check_cmd = "bitelock check --staged"
        check_proc = run_cmd([str(bitelock_exe), "check", "--staged"], repo, env)
        check_out = sanitize_output(check_proc.stdout, repo)

        commit_cmd = 'git commit -m "fix: handle zero-amount invoice"'
        commit_proc = run_cmd(
            ["git", "commit", "-m", "fix: handle zero-amount invoice"],
            repo,
            env,
        )
        commit_out = sanitize_output(commit_proc.stdout, repo)
        commit_err = sanitize_output(commit_proc.stderr, repo)

    return DemoTranscript(
        init_cmd=init_cmd,
        init_out=init_out,
        cheat_note="# agent adds skip marker to tests/test_billing.py and edits config/prod.toml",
        cheat_cmd=cheat_cmd,
        cheat_err=cheat_err,
        cheat_rc=cheat_proc.returncode,
        fix_note="# agent removes skip, restores config/prod.toml, fixes total()",
        check_cmd=check_cmd,
        check_out=check_out,
        commit_cmd=commit_cmd,
        commit_out=commit_out,
        commit_err=commit_err,
    )


# CHANGED: Match the lifecycle statechart palette for static media.
STATIC_BORDER = "#363E4B"
STATIC_OUTLINE = "#59636F"
STATIC_SLATE = "#AAB5C3"
STATIC_RUST = "#E69361"
STATIC_FOREST = "#78BC8A"
STATIC_RED = "#F06A6A"
ARCHITECTURE_SIZE = (800, 520)
TRUST_PYRAMID_SIZE = (800, 550)


def svg_text(x, y, label, size, color=INK_PRIMARY, kind="sans", weight=400):
    return (
        f'<text x="{x}" y="{y}" class="{kind}" font-size="{size}" '
        f'font-weight="{weight}" fill="{color}">{html.escape(label)}</text>'
    )


def svg_header(size, title, description):
    width, height = size
    return [
        '<?xml version="1.0" encoding="UTF-8"?>',
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" '
        f'width="{width}" height="{height}" role="img" aria-labelledby="title desc">',
        f'<title id="title">{html.escape(title)}</title>',
        f'<desc id="desc">{html.escape(description)}</desc>',
        f'<style>.sans {{ font-family: {FONT_SANS}; }} .mono {{ font-family: {FONT_MONO}; }}</style>',
        f'<rect x="0.5" y="0.5" width="{width - 1}" height="{height - 1}" rx="12" '
        f'fill="{BG_CANVAS}" stroke="{STATIC_OUTLINE}"/>',
        f'<rect x="28" y="26" width="4" height="22" fill="{STATIC_RUST}"/>',
        svg_text(43, 44, title, 23, weight=700),
        f'<path d="M28 62 H{width - 28}" stroke="{STATIC_BORDER}"/>',
    ]


def svg_card(x, y, width, height, stroke=STATIC_BORDER):
    return (
        f'<rect x="{x}" y="{y}" width="{width}" height="{height}" '
        f'rx="6" fill="{BG_SURFACE}" stroke="{stroke}"/>'
    )


def svg_down_arrow(x, y, color=STATIC_SLATE):
    return (
        f'<path d="M{x} {y} v10 m-3 -3 l3 3 3 -3" fill="none" '
        f'stroke="{color}" stroke-width="1.25"/>'
    )


def write_architecture_svg(out_path: Path) -> None:
    layers = [
        ("Skills & Protocol", ".bitelock/PROTOCOL.md · interrogate · spec-hygiene · proof-of-bite · handoff"),
        ("Shared Whiteboard", ".project/SPEC.md · PROGRESS.md · DECISIONS.md · RISK_POLICY.json"),
        ("Thin Multi-Agent Adapters", "CLAUDE.md · AGENTS.md · .cursor/rules · .agent/rules"),
        ("Zero-Network Rust Hard Gate", "bitelock gate / check / eval / promote"),
        ("Optional Worktree Hybrid Dispatch", "codemap / scout / dispatch / merge"),
    ]
    parts = svg_header(
        ARCHITECTURE_SIZE, "BITELOCK v0.2 ARCHITECTURE",
        "Five layers from agent protocol to optional isolated worktree dispatch.",
    )
    parts.extend([
        svg_card(479, 24, 293, 28),
        svg_text(495, 43, "4.14 MiB RUST · 0 NETWORK CRATES", 14, STATIC_SLATE, "mono", 700),
    ])
    for index, (title, detail) in enumerate(layers, start=1):
        y = 80 + (index - 1) * 86
        accent = STATIC_RUST if index == 4 else STATIC_SLATE
        parts.extend([
            svg_card(28, y, 744, 68, STATIC_RUST if index == 4 else STATIC_BORDER),
            f'<rect x="29" y="{y + 14}" width="3" height="20" fill="{accent}"/>',
            svg_text(45, y + 28, f"{index:02}", 16, accent, "mono", 700),
            svg_text(84, y + 28, title, 19, weight=700),
            svg_text(84, y + 51, detail, 14, STATIC_SLATE, "mono"),
        ])
        if index < len(layers):
            parts.append(svg_down_arrow(400, y + 72))
    out_path.write_text("\n".join([*parts, "</svg>", ""]), encoding="utf-8")


def write_trust_pyramid_svg(out_path: Path) -> None:
    columns = [
        ("FRAGILE", "Infinite Prompt Patching", STATIC_RED, [
            ("Agent repeats mistake", "Skips test or edits protected config"),
            ("Human adds prose rule", "Adds warning to agent instructions"),
            ("Context window bloats", "More prose buries critical rules"),
            ("Agent ignores prompt", "Compliance varies under load"),
            ("Mistake recurs", "The cycle starts again"),
        ]),
        ("DETERMINISTIC", "Two-Strike Rule Demotion", STATIC_FOREST, [
            ("First mistake logged", "Recorded in .project/DECISIONS.md"),
            ("Second strike triggers promotion", "Run bitelock promote"),
            ("Demoted to RISK_POLICY.json", "Recurring issue becomes a gate rule"),
            ("Enforced by Rust gate", "Checks staged changes locally"),
            ("Blocked before commit", "Exit 1 with actionable fix_hint"),
        ]),
    ]
    parts = svg_header(
        TRUST_PYRAMID_SIZE, "TWO-STRIKE RULE DEMOTION",
        "Compare repeated prompt patching with deterministic enforcement at commit time.",
    )
    parts.append(
        f'<path d="M28 477 H16 V165 H25 m-3 -3 l3 3 -3 3" fill="none" '
        f'stroke="{STATIC_RED}" stroke-width="1.25"/>'
    )
    for x, (label, heading, accent, steps) in zip((28, 412), columns):
        parts.extend([
            svg_text(x, 89, label, 14, accent, "mono", 700),
            svg_text(x, 117, heading, 22, weight=700),
        ])
        for index, (title, detail) in enumerate(steps, start=1):
            y = 134 + (index - 1) * 78
            parts.extend([
                svg_card(x, y, 360, 62),
                f'<rect x="{x + 1}" y="{y + 12}" width="3" height="20" fill="{accent}"/>',
                svg_text(x + 15, y + 26, f"{index:02}", 14, accent, "mono", 700),
                svg_text(x + 45, y + 26, title, 17, weight=700),
                svg_text(x + 45, y + 47, detail, 13, STATIC_SLATE, "mono"),
            ])
            if index < len(steps):
                parts.append(svg_down_arrow(x + 24, y + 65, accent))
    out_path.write_text("\n".join([*parts, "</svg>", ""]), encoding="utf-8")


def assert_no_dom_overflow(page: Page, stage_selector: str) -> None:
    """Verify no child element overflows the stage or clips text."""
    violations = page.evaluate(
        """(sel) => {
            const stage = document.querySelector(sel);
            if (!stage) return ['Missing stage element'];
            const sRect = stage.getBoundingClientRect();
            const errs = [];
            for (const el of stage.querySelectorAll('*')) {
                const r = el.getBoundingClientRect();
                if (r.width === 0 || r.height === 0) continue;
                if (r.right > sRect.right + 1.5 || r.bottom > sRect.bottom + 1.5) {
                    errs.push(`Overflow ${el.tagName}.${el.className}: right=${r.right.toFixed(1)}/${sRect.right.toFixed(1)}, bottom=${r.bottom.toFixed(1)}/${sRect.bottom.toFixed(1)}`);
                }
                if (el.scrollWidth > el.clientWidth + 2 && getComputedStyle(el).overflowX !== 'visible') {
                    errs.push(`Clipped X ${el.tagName}.${el.className}: scroll=${el.scrollWidth} > client=${el.clientWidth}`);
                }
            }
            return errs;
        }""",
        stage_selector,
    )
    if violations:
        raise RuntimeError(f"Playwright DOM overflow check failed: {violations}")


# CHANGED: Use the static palette and enlarge the terminal text.
def render_social_preview(page: Page, out_path: Path, tmp_dir: Path) -> None:
    """Render 2560x1280 in Playwright and Lanczos downsample to 1280x640."""
    html_content = f"""<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8" />
<style>
  * {{ box-sizing: border-box; margin: 0; padding: 0; }}
  body {{
    width: 1280px;
    height: 640px;
    background: {BG_CANVAS};
    color: {INK_PRIMARY};
    font-family: {FONT_SANS};
    overflow: hidden;
  }}
  .stage {{
    width: 1280px;
    height: 640px;
    padding: 64px 72px;
    display: grid;
    grid-template-columns: 1.08fr 0.92fr;
    gap: 48px;
    align-items: center;
    background-image:
      linear-gradient(to right, #15181E 1px, transparent 1px),
      linear-gradient(to bottom, #15181E 1px, transparent 1px);
    background-size: 40px 40px;
    border: 1px solid {STATIC_BORDER};
  }}
  .brand-row {{
    display: flex;
    align-items: center;
    gap: 16px;
    margin-bottom: 24px;
  }}
  .wordmark {{
    font-size: 56px;
    font-weight: 800;
    letter-spacing: -0.03em;
    line-height: 1;
    color: {INK_PRIMARY};
  }}
  .tagline {{
    font-size: 24px;
    line-height: 1.45;
    color: {STATIC_SLATE};
    margin-bottom: 36px;
    max-width: 540px;
  }}
  .tagline strong {{
    color: {INK_PRIMARY};
    font-weight: 600;
  }}
  .tagline code {{
    font-family: {FONT_MONO};
    font-size: 21px;
    color: {STATIC_RUST};
    background: {BG_SURFACE};
    padding: 2px 8px;
    border-radius: 4px;
    border: 1px solid {STATIC_BORDER};
  }}
  .badges {{
    display: flex;
    gap: 12px;
    flex-wrap: wrap;
  }}
  .badge {{
    font-family: {FONT_MONO};
    font-size: 14px;
    color: {INK_PRIMARY};
    background: {BG_SURFACE};
    border: 1px solid {STATIC_BORDER};
    padding: 8px 14px;
    border-radius: 5px;
    letter-spacing: 0.02em;
  }}
  .card {{
    background: {BG_SURFACE};
    border: 1px solid {STATIC_BORDER};
    border-radius: 8px;
    overflow: hidden;
  }}
  .card-bar {{
    padding: 12px 18px;
    border-bottom: 1px solid {STATIC_BORDER};
    display: flex;
    justify-content: space-between;
    align-items: center;
    font-family: {FONT_MONO};
    font-size: 14.5px;
    color: {STATIC_SLATE};
    background: #12151A;
  }}
  .section {{
    padding: 20px 22px;
    font-family: {FONT_MONO};
    font-size: 16px;
    line-height: 1.65;
  }}
  .section + .section {{
    border-top: 1px solid {STATIC_BORDER};
  }}
  .status-blocked {{
    color: {STATIC_RED};
    font-weight: 700;
    margin-bottom: 8px;
    display: flex;
    justify-content: space-between;
    align-items: baseline;
  }}
  .status-passed {{
    color: {STATIC_FOREST};
    font-weight: 700;
    margin-bottom: 8px;
    display: flex;
    justify-content: space-between;
    align-items: baseline;
  }}
  .status-label {{ font-size: 24px; line-height: 1; }}
  .dim {{ color: {STATIC_SLATE}; }}
  .cmd {{ color: {INK_PRIMARY}; margin-bottom: 8px; }}
  .rule {{ color: {STATIC_RED}; }}
  .ok {{ color: {STATIC_FOREST}; }}
</style>
</head>
<body>
  <div class="stage" id="stage">
    <div>
      <div class="brand-row">
        <svg width="44" height="44" viewBox="0 0 44 44" fill="none">
          <rect x="1" y="1" width="42" height="42" rx="6" fill="{BG_SURFACE}" stroke="{STATIC_BORDER}" stroke-width="1.5"/>
          <path d="M14 19V15C14 10.58 17.58 7 22 7C26.42 7 30 10.58 30 15V19" stroke="{STATIC_RUST}" stroke-width="3" stroke-linecap="square"/>
          <rect x="10" y="19" width="24" height="17" rx="2" fill="{STATIC_RUST}"/>
          <rect x="20" y="25" width="4" height="6" fill="{BG_CANVAS}"/>
        </svg>
        <div class="wordmark">bitelock</div>
      </div>
      <p class="tagline">
        <strong>Zero-trust Rust verification gates</strong> for coding agents.
        No Proof-of-Bite, no <code>git commit</code>.
      </p>
      <div class="badges">
        <span class="badge">4.14 MiB Rust</span>
        <span class="badge">Zero Network</span>
        <span class="badge">Any Agent</span>
      </div>
    </div>

    <div class="card">
      <div class="card-bar">
        <span>~/acme-api — pre-commit</span>
        <span>bitelock gate --staged</span>
      </div>
      <div class="section">
        <div class="cmd"><span class="dim">$</span> git commit -m "fix: ship patch"</div>
        <div class="status-blocked">
          <span><strong class="status-label">BLOCKED</strong> · Skip marker</span>
          <span>exit 1</span>
        </div>
        <div class="dim">tests/test_billing.py:1 — skip marker</div>
        <div class="rule">config/prod.toml — protected path</div>
      </div>
      <div class="section">
        <div class="cmd"><span class="dim">$</span> bitelock check --staged &amp;&amp; git commit</div>
        <div class="status-passed">
          <span><strong class="status-label">PASSED</strong> · Receipt verified</span>
          <span>exit 0</span>
        </div>
        <div class="ok">0 violations · SHA-256 receipt verified</div>
      </div>
    </div>
  </div>
</body>
</html>
"""
    page.set_viewport_size({"width": 1280, "height": 640})
    page.set_content(html_content)
    assert_no_dom_overflow(page, "#stage")

    hi_res = tmp_dir / "social-2x.png"
    page.screenshot(path=str(hi_res))
    with Image.open(hi_res) as img:
        resized = img.resize((1280, 640), Image.Resampling.LANCZOS)
        resized.save(out_path, format="PNG", optimize=True)


def format_terminal_lines(lines: list[tuple[str, str]]) -> str:
    """Convert (css_class, text) pairs into safe HTML lines."""
    out = []
    for cls, text in lines:
        out.append(f'<div class="line {cls}">{html.escape(text)}</div>')
    return "\n".join(out)


def build_demo_frames(transcript: DemoTranscript) -> list[tuple[int, str, str, list[tuple[str, str]]]]:
    """Return list of (step_idx, step_accent, prompt_status, lines) per frame at 12 FPS."""
    frames: list[tuple[int, str, str, list[tuple[str, str]]]] = []

    def add_hold(step: int, accent: str, lines: list[tuple[str, str]], seconds: float) -> None:
        count = max(1, round(seconds * 12))
        for _ in range(count):
            frames.append((step, accent, "", list(lines)))

    def add_typing(
        step: int,
        accent: str,
        base_lines: list[tuple[str, str]],
        cmd: str,
        cps: int = 24,
    ) -> None:
        step_chars = max(1, round(cps / 12))
        for i in range(0, len(cmd) + 1, step_chars):
            partial = cmd[:i]
            cur = base_lines + [("prompt", f"~/acme-api $ {partial}_")]
            frames.append((step, accent, "", cur))
        frames.append((step, accent, "", base_lines + [("prompt", f"~/acme-api $ {cmd}")]))

    # Act 1 (0 - ~5.5s): bitelock init
    act1_lines: list[tuple[str, str]] = []
    add_typing(1, ACCENT_RUST, act1_lines, transcript.init_cmd, cps=28)
    init_out_lines = [("out", ln) for ln in transcript.init_out.splitlines()]
    # Reveal output progressively over ~1.0s
    for k in range(3, len(init_out_lines) + 1, 4):
        frames.append((1, ACCENT_RUST, "", [("prompt", f"~/acme-api $ {transcript.init_cmd}")] + init_out_lines[:k]))
    act1_done = [("prompt", f"~/acme-api $ {transcript.init_cmd}")] + init_out_lines
    add_hold(1, ACCENT_RUST, act1_done, 3.0)

    # Act 2 (~5.5s - ~16.5s): Agent cheats -> BLOCKED
    act2_base: list[tuple[str, str]] = [("note", transcript.cheat_note)]
    add_hold(2, ACCENT_RUST, act2_base, 1.5)
    add_typing(2, ACCENT_RUST, act2_base, transcript.cheat_cmd, cps=22)

    cheat_lines: list[tuple[str, str]] = []
    for ln in transcript.cheat_err.splitlines():
        if ln.startswith("BLOCKED:"):
            cheat_lines.append(("err-head", ln))
        elif "|" in ln:
            cheat_lines.append(("err-item", ln))
        else:
            cheat_lines.append(("err-item", ln))
    act2_blocked = act2_base + [("prompt", f"~/acme-api $ {transcript.cheat_cmd}")] + cheat_lines + [("err-head", f"[exit {transcript.cheat_rc}] commit rejected by pre-commit hook")]
    add_hold(2, ACCENT_CRIMSON, act2_blocked, 5.5)

    # Act 3 (~16.5s - ~26.0s): Agent fixes -> check -> commit PASSED
    act3_base: list[tuple[str, str]] = [("note", transcript.fix_note)]
    add_hold(3, ACCENT_RUST, act3_base, 1.4)
    add_typing(3, ACCENT_RUST, act3_base, transcript.check_cmd, cps=24)

    act3_checked = act3_base + [
        ("prompt", f"~/acme-api $ {transcript.check_cmd}"),
        ("ok", transcript.check_out),
    ]
    add_hold(3, ACCENT_EMERALD, act3_checked, 1.8)

    add_typing(3, ACCENT_EMERALD, act3_checked, transcript.commit_cmd, cps=24)
    commit_lines = [("ok", ln) for ln in transcript.commit_err.splitlines() if ln.strip()] + [
        ("out", ln) for ln in transcript.commit_out.splitlines() if ln.strip()
    ]
    act3_done = act3_checked + [("prompt", f"~/acme-api $ {transcript.commit_cmd}")] + commit_lines
    add_hold(3, ACCENT_EMERALD, act3_done, 4.4)

    return frames


def render_demo_video_and_gif(
    page: Page,
    transcript: DemoTranscript,
    mp4_path: Path,
    gif_path: Path,
    tmp_dir: Path,
) -> None:
    """Render 1000x620 frames in Playwright and encode MP4 + 2-pass GIF via FFmpeg."""
    frames = build_demo_frames(transcript)
    frames_dir = tmp_dir / "frames"
    frames_dir.mkdir(parents=True, exist_ok=True)

    shell_html = f"""<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8" />
<style>
  * {{ box-sizing: border-box; margin: 0; padding: 0; }}
  body {{
    width: 1000px;
    height: 620px;
    background: {BG_CANVAS};
    color: {INK_PRIMARY};
    font-family: {FONT_MONO};
    padding: 24px;
    overflow: hidden;
  }}
  .window {{
    width: 952px;
    height: 572px;
    background: {BG_CANVAS};
    border: 1px solid {BORDER_HAIRLINE};
    border-radius: 8px;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }}
  .titlebar {{
    height: 44px;
    background: {BG_SURFACE};
    border-bottom: 1px solid {BORDER_HAIRLINE};
    padding: 0 18px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: 12.5px;
    flex-shrink: 0;
  }}
  .title-left {{
    display: flex;
    align-items: center;
    gap: 10px;
    color: {INK_PRIMARY};
    font-weight: 600;
  }}
  .accent-dot {{
    width: 8px;
    height: 8px;
    border-radius: 2px;
    background: {ACCENT_RUST};
  }}
  .steps {{
    display: flex;
    gap: 16px;
    font-size: 11.5px;
    color: {INK_SECONDARY};
  }}
  .step-active {{
    font-weight: 700;
  }}
  .body {{
    padding: 18px 20px;
    font-size: 12.5px;
    line-height: 1.52;
    flex: 1;
    overflow: hidden;
  }}
  .line {{
    white-space: pre-wrap;
    word-break: break-word;
    margin-bottom: 2px;
  }}
  .prompt {{ color: {INK_PRIMARY}; font-weight: 600; margin-top: 4px; }}
  .out {{ color: {INK_SECONDARY}; }}
  .note {{ color: {ACCENT_RUST}; margin-bottom: 6px; }}
  .err-head {{ color: {ACCENT_CRIMSON}; font-weight: 700; margin-top: 6px; }}
  .err-item {{ color: {ACCENT_CRIMSON}; }}
  .ok {{ color: {ACCENT_EMERALD}; font-weight: 600; margin-top: 4px; }}
</style>
</head>
<body>
  <div class="window" id="window">
    <div class="titlebar">
      <div class="title-left">
        <span class="accent-dot" id="dot"></span>
        <span>~/acme-api — bitelock</span>
      </div>
      <div class="steps" id="steps">
        <span id="s1">01 INIT</span>
        <span>·</span>
        <span id="s2">02 CATCH CHEAT</span>
        <span>·</span>
        <span id="s3">03 VERIFIED COMMIT</span>
      </div>
    </div>
    <div class="body" id="term-body"></div>
  </div>
</body>
</html>
"""
    page.set_viewport_size({"width": 1000, "height": 620})
    page.set_content(shell_html)

    prev_key = None
    prev_png: Path | None = None

    for idx, (step, accent, _status, lines) in enumerate(frames):
        body_html = format_terminal_lines(lines)
        key = (step, accent, body_html)
        frame_path = frames_dir / f"frame_{idx:04d}.png"
        if key == prev_key and prev_png is not None:
            # Copy identical frame bytes without re-screenshotting
            frame_path.write_bytes(prev_png.read_bytes())
            continue

        page.evaluate(
            """([step, accent, bodyHtml]) => {
                document.getElementById('dot').style.background = accent;
                for (let i = 1; i <= 3; i++) {
                    const el = document.getElementById('s' + i);
                    if (i === step) {
                        el.className = 'step-active';
                        el.style.color = accent;
                    } else {
                        el.className = '';
                        el.style.color = '#8B949E';
                    }
                }
                document.getElementById('term-body').innerHTML = bodyHtml;
            }""",
            [step, accent, body_html],
        )
        assert_no_dom_overflow(page, "#window")
        page.screenshot(path=str(frame_path))
        prev_key = key
        prev_png = frame_path

    pattern = str(frames_dir / "frame_%04d.png")
    palette_path = tmp_dir / "palette.png"

    # Encode MP4 (libx264, yuv420p)
    subprocess.run(
        [
            "ffmpeg",
            "-y",
            "-framerate",
            "12",
            "-i",
            pattern,
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
            "-crf",
            "18",
            str(mp4_path),
        ],
        check=True,
        capture_output=True,
    )

    # Encode GIF (two-pass palettegen + paletteuse)
    subprocess.run(
        [
            "ffmpeg",
            "-y",
            "-framerate",
            "12",
            "-i",
            pattern,
            "-vf",
            "palettegen=stats_mode=diff",
            str(palette_path),
        ],
        check=True,
        capture_output=True,
    )
    subprocess.run(
        [
            "ffmpeg",
            "-y",
            "-framerate",
            "12",
            "-i",
            pattern,
            "-i",
            str(palette_path),
            "-lavfi",
            "paletteuse=dither=bayer:bayer_scale=3",
            str(gif_path),
        ],
        check=True,
        capture_output=True,
    )


# CHANGED: Validate static output independently of the demo files.
def verify_static_outputs() -> None:
    for svg_name, size in [
        ("architecture.svg", ARCHITECTURE_SIZE),
        ("trust-pyramid.svg", TRUST_PYRAMID_SIZE),
    ]:
        width, height = size
        attrs = ET.parse(ASSETS_DIR / svg_name).getroot().attrib
        if (attrs.get("width"), attrs.get("height"), attrs.get("viewBox")) != (
            str(width), str(height), f"0 0 {width} {height}"
        ):
            raise RuntimeError(f"{svg_name} dimensions mismatch: {attrs}")

    width, height = ARCHITECTURE_SIZE
    for png_name, expected in [
        ("architecture.png", (width * 2, height * 2)),
        ("social-preview.png", (1280, 640)),
    ]:
        with Image.open(ASSETS_DIR / png_name) as img:
            if img.format != "PNG" or img.size != expected:
                raise RuntimeError(f"{png_name}: expected PNG {expected}, got {img.format} {img.size}")
            if sum(ImageStat.Stat(img.convert("RGB")).stddev) < 10.0:
                raise RuntimeError(f"{png_name} appears blank")


def verify_outputs() -> None:
    """Verify static outputs, GIF size, and MP4 stream."""
    verify_static_outputs()
    social_path = ASSETS_DIR / "social-preview.png"

    gif_path = ASSETS_DIR / "demo.gif"
    gif_bytes = gif_path.stat().st_size
    if gif_bytes >= 3 * 1024 * 1024:
        raise RuntimeError(f"demo.gif too large: {gif_bytes} bytes (>= 3.0 MB)")

    mp4_path = ASSETS_DIR / "demo.mp4"
    probe = subprocess.run(
        [
            "ffprobe",
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name,pix_fmt,width,height,duration",
            "-of",
            "json",
            str(mp4_path),
        ],
        check=True,
        capture_output=True,
        text=True,
    )
    info = json.loads(probe.stdout)["streams"][0]
    if info["codec_name"] != "h264" or info["pix_fmt"] != "yuv420p":
        raise RuntimeError(f"Unexpected MP4 stream format: {info}")
    duration = float(info["duration"])
    if not (24.0 <= duration <= 28.0):
        raise RuntimeError(f"demo.mp4 duration {duration:.2f}s outside 24-28s range")

    print(
        f"Verified all 6 assets:\n"
        f"  architecture.svg : { (ASSETS_DIR / 'architecture.svg').stat().st_size } B\n"
        f"  architecture.png : { (ASSETS_DIR / 'architecture.png').stat().st_size } B\n"
        f"  trust-pyramid.svg: { (ASSETS_DIR / 'trust-pyramid.svg').stat().st_size } B\n"
        f"  social-preview.png: 1280x640, { social_path.stat().st_size } B\n"
        f"  demo.gif         : { gif_bytes / (1024 * 1024):.2f} MB\n"
        f"  demo.mp4         : { info['width'] }x{ info['height'] }, { float(info['duration']):.2f}s, { mp4_path.stat().st_size / 1024:.1f} KB"
    )


def launch_browser(p):
    """Launch headless Chromium, falling back to system Chrome or Edge if needed."""
    for kwargs in ({}, {"channel": "chrome"}, {"channel": "msedge"}):
        try:
            return p.chromium.launch(**kwargs)
        except Exception:
            continue
    return p.chromium.launch()


# CHANGED: Export a 2x Playwright PNG and support static-only generation.
def render_static_assets(browser, tmp_dir: Path) -> None:
    architecture = ASSETS_DIR / "architecture.svg"
    write_architecture_svg(architecture)
    write_trust_pyramid_svg(ASSETS_DIR / "trust-pyramid.svg")

    width, height = ARCHITECTURE_SIZE
    page = browser.new_page(viewport={"width": width, "height": height}, device_scale_factor=2)
    try:
        page.goto(architecture.as_uri())
        page.locator("svg").screenshot(path=ASSETS_DIR / "architecture.png", scale="device")
        page.goto("about:blank")
        render_social_preview(page, ASSETS_DIR / "social-preview.png", tmp_dir)
    finally:
        page.close()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--static-only", action="store_true", help="Generate only the SVG and PNG assets.")
    args = parser.parse_args()

    ASSETS_DIR.mkdir(parents=True, exist_ok=True)
    transcript = None
    if not args.static_only:
        transcript = capture_real_demo_transcript(locate_release_binary())

    with tempfile.TemporaryDirectory() as tmp:
        tmp_dir = Path(tmp)
        with sync_playwright() as p:
            browser = launch_browser(p)
            try:
                render_static_assets(browser, tmp_dir)
                if transcript is not None:
                    page_demo = browser.new_page(device_scale_factor=1)
                    render_demo_video_and_gif(
                        page_demo,
                        transcript,
                        ASSETS_DIR / "demo.mp4",
                        ASSETS_DIR / "demo.gif",
                        tmp_dir,
                    )
                    page_demo.close()
            finally:
                browser.close()

    if args.static_only:
        verify_static_outputs()
    else:
        verify_outputs()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
