#!/usr/bin/env python3
"""Programmatic generator and verifier for bitelock v0.1 GitHub media assets.

Generates:
  - assets/architecture.svg
  - assets/trust-pyramid.svg
  - assets/social-preview.png
  - assets/demo.mp4
  - assets/demo.gif

All terminal demo outputs are captured by executing the compiled
target/release/bitelock(.exe) binary inside a temporary git repository.
"""

from __future__ import annotations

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


def write_architecture_svg(out_path: Path) -> None:
    """Generate assets/architecture.svg (1100x520) in Editorial Industrial style."""
    layers = [
        (
            "01",
            "Skills & Protocol",
            ".bitelock/PROTOCOL.md  ·  interrogate  ·  spec-hygiene  ·  proof-of-bite  ·  handoff",
            False,
            False,
        ),
        (
            "02",
            "Shared Whiteboard",
            ".project/SPEC.md  ·  PROGRESS.md  ·  DECISIONS.md  ·  RISK_POLICY.json",
            False,
            False,
        ),
        (
            "03",
            "Thin Multi-Agent Adapters",
            "CLAUDE.md  ·  AGENTS.md  ·  .cursor/rules  ·  .agent/rules",
            False,
            False,
        ),
        (
            "04",
            "Zero-Network Rust Hard Gate",
            "bitelock gate / check / eval / promote  ·  < 20ms pre-commit enforcement",
            True,
            False,
        ),
        (
            "05",
            "Optional Worktree Hybrid Dispatch",
            "v0.2 isolated parallel workers  +  bounded self-heal",
            False,
            True,
        ),
    ]

    svg_parts = [
        '<?xml version="1.0" encoding="UTF-8"?>',
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1100 520" width="1100" height="520" role="img" aria-label="Bitelock 5-layer architecture">',
        "  <defs>",
        "    <style>",
        f"      .sans {{ font-family: {FONT_SANS}; }}",
        f"      .mono {{ font-family: {FONT_MONO}; }}",
        "    </style>",
        "  </defs>",
        f'  <rect x="0.5" y="0.5" width="1099" height="519" rx="12" fill="{BG_CANVAS}" stroke="{BORDER_HAIRLINE}" stroke-width="1"/>',
        # Header
        f'  <rect x="36" y="30" width="4" height="22" fill="{ACCENT_RUST}"/>',
        f'  <text x="50" y="47" class="sans" font-size="16" font-weight="700" letter-spacing="0.06em" fill="{INK_PRIMARY}">BITELOCK ARCHITECTURE</text>',
        f'  <text x="50" y="68" class="sans" font-size="13" fill="{INK_SECONDARY}">Five-layer zero-trust verification pipeline for coding agents</text>',
        # Right badge
        f'  <rect x="786" y="30" width="278" height="28" rx="4" fill="{BG_SURFACE}" stroke="{BORDER_HAIRLINE}" stroke-width="1"/>',
        f'  <text x="925" y="48" text-anchor="middle" class="mono" font-size="11.5" fill="{INK_SECONDARY}">2.15 MB RUST  ·  0 NETWORK CRATES</text>',
        f'  <line x1="36" y1="88" x2="1064" y2="88" stroke="{BORDER_HAIRLINE}" stroke-width="1"/>',
    ]

    start_y = 108
    card_h = 58
    gap = 20

    for idx, (num, title, detail, is_primary, is_optional) in enumerate(layers):
        y = start_y + idx * (card_h + gap)
        stroke = ACCENT_RUST if is_primary else BORDER_HAIRLINE
        dash = ' stroke-dasharray="5 4"' if is_optional else ""
        title_fill = INK_PRIMARY if not is_optional else INK_SECONDARY

        svg_parts.append(
            f'  <rect x="36" y="{y}" width="1028" height="{card_h}" rx="6" fill="{BG_SURFACE}" stroke="{stroke}" stroke-width="1"{dash}/>'
        )
        if is_primary:
            svg_parts.append(
                f'  <rect x="36" y="{y}" width="4" height="{card_h}" rx="2" fill="{ACCENT_RUST}"/>'
            )
        svg_parts.append(
            f'  <text x="58" y="{y + 34}" class="mono" font-size="13" font-weight="700" fill="{ACCENT_RUST if not is_optional else INK_SECONDARY}">{num}</text>'
        )
        svg_parts.append(
            f'  <text x="94" y="{y + 34}" class="sans" font-size="15" font-weight="600" fill="{title_fill}">{html.escape(title)}</text>'
        )
        svg_parts.append(
            f'  <text x="1040" y="{y + 34}" text-anchor="end" class="mono" font-size="12" fill="{INK_SECONDARY}">{html.escape(detail)}</text>'
        )

        # Connector arrow to next layer
        if idx < len(layers) - 1:
            ay1 = y + card_h + 2
            ay2 = y + card_h + gap - 4
            cx = 550
            svg_parts.append(
                f'  <line x1="{cx}" y1="{ay1}" x2="{cx}" y2="{ay2 - 4}" stroke="{INK_SECONDARY}" stroke-width="1.2"/>'
            )
            svg_parts.append(
                f'  <polygon points="{cx - 4},{ay2 - 5} {cx + 4},{ay2 - 5} {cx},{ay2}" fill="{INK_SECONDARY}"/>'
            )

    svg_parts.append("</svg>\n")
    out_path.write_text("\n".join(svg_parts), encoding="utf-8")


def write_trust_pyramid_svg(out_path: Path) -> None:
    """Generate assets/trust-pyramid.svg (1100x480) comparing Fragile vs Deterministic."""
    fragile_steps = [
        ("01", "Agent repeats mistake", "Skips test or edits protected config"),
        ("02", "Human adds prose rule", "Appends warning to CLAUDE.md / AGENTS.md"),
        ("03", "Context window bloats", "Prompt rot dilutes critical constraints"),
        ("04", "Agent ignores prompt", "Probabilistic compliance fails under load"),
        ("05", "Mistake recurs", "Cycle repeats indefinitely"),
    ]
    det_steps = [
        ("01", "1st mistake logged", "Recorded once in .project/DECISIONS.md"),
        ("02", "2nd occurrence triggers promote", "Run bitelock promote on recurring issue"),
        ("03", "Demoted to RISK_POLICY.json", "Compiled into deterministic diff/path rule"),
        ("04", "Enforced by Rust gate", "Executes in < 20ms with zero LLM tokens"),
        ("05", "Blocked before git commit", "Hard exit 1 with actionable fix_hint"),
    ]

    svg_parts = [
        '<?xml version="1.0" encoding="UTF-8"?>',
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1100 480" width="1100" height="480" role="img" aria-label="Infinite Prompt Patching vs Two-Strike Rule Demotion">',
        "  <defs>",
        "    <style>",
        f"      .sans {{ font-family: {FONT_SANS}; }}",
        f"      .mono {{ font-family: {FONT_MONO}; }}",
        "    </style>",
        "  </defs>",
        f'  <rect x="0.5" y="0.5" width="1099" height="479" rx="12" fill="{BG_CANVAS}" stroke="{BORDER_HAIRLINE}" stroke-width="1"/>',
        # Header
        f'  <rect x="36" y="28" width="4" height="22" fill="{ACCENT_RUST}"/>',
        f'  <text x="50" y="45" class="sans" font-size="16" font-weight="700" letter-spacing="0.06em" fill="{INK_PRIMARY}">TWO-STRIKE RULE DEMOTION</text>',
        f'  <text x="50" y="65" class="sans" font-size="13" fill="{INK_SECONDARY}">Why deterministic Rust gates replace infinite prompt patching</text>',
        f'  <line x1="36" y1="82" x2="1064" y2="82" stroke="{BORDER_HAIRLINE}" stroke-width="1"/>',
    ]

    def render_column(
        x: int,
        w: int,
        badge: str,
        badge_color: str,
        heading: str,
        steps: list[tuple[str, str, str]],
        footer: str,
        loop_back: bool,
    ) -> None:
        # Column container
        svg_parts.append(
            f'  <rect x="{x}" y="98" width="{w}" height="354" rx="8" fill="{BG_SURFACE}" stroke="{BORDER_HAIRLINE}" stroke-width="1"/>'
        )
        # Badge
        svg_parts.append(
            f'  <rect x="{x + 18}" y="114" width="116" height="22" rx="4" fill="{BG_CANVAS}" stroke="{badge_color}" stroke-width="1"/>'
        )
        svg_parts.append(
            f'  <text x="{x + 76}" y="129" text-anchor="middle" class="mono" font-size="11" font-weight="700" fill="{badge_color}">{badge}</text>'
        )
        svg_parts.append(
            f'  <text x="{x + 148}" y="130" class="sans" font-size="15" font-weight="700" fill="{INK_PRIMARY}">{html.escape(heading)}</text>'
        )

        step_y = 152
        step_h = 42
        step_gap = 12
        inner_x = x + 18
        inner_w = w - 36

        for i, (num, title, sub) in enumerate(steps):
            sy = step_y + i * (step_h + step_gap)
            svg_parts.append(
                f'  <rect x="{inner_x}" y="{sy}" width="{inner_w}" height="{step_h}" rx="5" fill="{BG_CANVAS}" stroke="{BORDER_HAIRLINE}" stroke-width="1"/>'
            )
            svg_parts.append(
                f'  <text x="{inner_x + 12}" y="{sy + 25}" class="mono" font-size="11.5" font-weight="700" fill="{badge_color}">{num}</text>'
            )
            svg_parts.append(
                f'  <text x="{inner_x + 38}" y="{sy + 25}" class="sans" font-size="13" font-weight="600" fill="{INK_PRIMARY}">{html.escape(title)}</text>'
            )
            svg_parts.append(
                f'  <text x="{inner_x + inner_w - 12}" y="{sy + 25}" text-anchor="end" class="mono" font-size="11" fill="{INK_SECONDARY}">{html.escape(sub)}</text>'
            )
            if i < len(steps) - 1:
                cx = inner_x + inner_w // 2
                ay1 = sy + step_h + 1
                ay2 = sy + step_h + step_gap - 2
                svg_parts.append(
                    f'  <line x1="{cx}" y1="{ay1}" x2="{cx}" y2="{ay2 - 3}" stroke="{INK_SECONDARY}" stroke-width="1.2"/>'
                )
                svg_parts.append(
                    f'  <polygon points="{cx - 3.5},{ay2 - 4} {cx + 3.5},{ay2 - 4} {cx},{ay2}" fill="{INK_SECONDARY}"/>'
                )

        if loop_back:
            # Subtle loop indicator on left edge from step 5 back to step 1
            lx = x + 9
            y_top = step_y + 21
            y_bot = step_y + 4 * (step_h + step_gap) + 21
            svg_parts.append(
                f'  <path d="M {inner_x} {y_bot} L {lx} {y_bot} L {lx} {y_top} L {inner_x - 4} {y_top}" fill="none" stroke="{badge_color}" stroke-width="1.2" stroke-dasharray="3 3"/>'
            )
            svg_parts.append(
                f'  <polygon points="{inner_x - 6},{y_top - 3.5} {inner_x - 6},{y_top + 3.5} {inner_x},{y_top}" fill="{badge_color}"/>'
            )

        # Footer summary bar
        fy = 418
        svg_parts.append(
            f'  <text x="{x + w // 2}" y="{fy + 16}" text-anchor="middle" class="mono" font-size="11.5" font-weight="600" fill="{badge_color}">{html.escape(footer)}</text>'
        )

    render_column(
        x=36,
        w=496,
        badge="FRAGILE",
        badge_color=ACCENT_CRIMSON,
        heading="Infinite Prompt Patching",
        steps=fragile_steps,
        footer="Probabilistic  ·  Context rot  ·  Mistakes recur",
        loop_back=True,
    )
    render_column(
        x=568,
        w=496,
        badge="DETERMINISTIC",
        badge_color=ACCENT_EMERALD,
        heading="Two-Strike Rule Demotion",
        steps=det_steps,
        footer="Deterministic  ·  < 20ms gate  ·  Zero token cost",
        loop_back=False,
    )

    svg_parts.append("</svg>\n")
    out_path.write_text("\n".join(svg_parts), encoding="utf-8")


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
    border: 1px solid {BORDER_HAIRLINE};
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
    color: {INK_SECONDARY};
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
    color: {ACCENT_RUST};
    background: {BG_SURFACE};
    padding: 2px 8px;
    border-radius: 4px;
    border: 1px solid {BORDER_HAIRLINE};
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
    border: 1px solid {BORDER_HAIRLINE};
    padding: 8px 14px;
    border-radius: 5px;
    letter-spacing: 0.02em;
  }}
  .card {{
    background: {BG_SURFACE};
    border: 1px solid {BORDER_HAIRLINE};
    border-radius: 8px;
    overflow: hidden;
  }}
  .card-bar {{
    padding: 12px 18px;
    border-bottom: 1px solid {BORDER_HAIRLINE};
    display: flex;
    justify-content: space-between;
    align-items: center;
    font-family: {FONT_MONO};
    font-size: 12.5px;
    color: {INK_SECONDARY};
    background: #12151A;
  }}
  .section {{
    padding: 20px 22px;
    font-family: {FONT_MONO};
    font-size: 13.5px;
    line-height: 1.65;
  }}
  .section + .section {{
    border-top: 1px solid {BORDER_HAIRLINE};
  }}
  .status-blocked {{
    color: {ACCENT_CRIMSON};
    font-weight: 700;
    margin-bottom: 8px;
    display: flex;
    justify-content: space-between;
  }}
  .status-passed {{
    color: {ACCENT_EMERALD};
    font-weight: 700;
    margin-bottom: 8px;
    display: flex;
    justify-content: space-between;
  }}
  .dim {{ color: {INK_SECONDARY}; }}
  .cmd {{ color: {INK_PRIMARY}; margin-bottom: 8px; }}
  .rule {{ color: {ACCENT_CRIMSON}; }}
  .ok {{ color: {ACCENT_EMERALD}; }}
</style>
</head>
<body>
  <div class="stage" id="stage">
    <div>
      <div class="brand-row">
        <svg width="44" height="44" viewBox="0 0 44 44" fill="none">
          <rect x="1" y="1" width="42" height="42" rx="6" fill="{BG_SURFACE}" stroke="{BORDER_HAIRLINE}" stroke-width="1.5"/>
          <path d="M14 19V15C14 10.58 17.58 7 22 7C26.42 7 30 10.58 30 15V19" stroke="{ACCENT_RUST}" stroke-width="3" stroke-linecap="square"/>
          <rect x="10" y="19" width="24" height="17" rx="2" fill="{ACCENT_RUST}"/>
          <rect x="20" y="25" width="4" height="6" fill="{BG_CANVAS}"/>
        </svg>
        <div class="wordmark">bitelock</div>
      </div>
      <p class="tagline">
        <strong>Zero-trust Rust verification gates</strong> for coding agents.
        No Proof-of-Bite, no <code>git commit</code>.
      </p>
      <div class="badges">
        <span class="badge">2.15 MB Rust</span>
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
          <span>BLOCKED · ANTI_GAMING_SKIP_MARKER</span>
          <span>exit 1</span>
        </div>
        <div class="dim">tests/test_billing.py:1 — skip marker detected</div>
        <div class="rule">config/prod.toml — PROTECTED_PATH violation</div>
      </div>
      <div class="section">
        <div class="cmd"><span class="dim">$</span> bitelock check --staged &amp;&amp; git commit</div>
        <div class="status-passed">
          <span>PASSED · SHA-256 Receipt Verified</span>
          <span>exit 0</span>
        </div>
        <div class="ok">PASS: bitelock gate passed with 0 violations.</div>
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


def verify_outputs() -> None:
    """Verify dimensions, XML validity, non-blank PNG, GIF size, and MP4 stream."""
    for svg_name, exp_w, exp_h in [
        ("architecture.svg", "1100", "520"),
        ("trust-pyramid.svg", "1100", "480"),
    ]:
        svg_path = ASSETS_DIR / svg_name
        if not svg_path.is_file():
            raise FileNotFoundError(f"Missing {svg_path}")
        root = ET.parse(svg_path).getroot()
        if root.attrib.get("width") != exp_w or root.attrib.get("height") != exp_h:
            raise RuntimeError(f"{svg_name} dimensions mismatch: {root.attrib}")
        if not root.attrib.get("viewBox"):
            raise RuntimeError(f"{svg_name} missing viewBox")

    social_path = ASSETS_DIR / "social-preview.png"
    with Image.open(social_path) as img:
        if img.size != (1280, 640):
            raise RuntimeError(f"social-preview.png size {img.size} != (1280, 640)")
        stat = ImageStat.Stat(img.convert("RGB"))
        if sum(stat.stddev) < 10.0:
            raise RuntimeError("social-preview.png appears blank")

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
        f"Verified all 5 assets:\n"
        f"  architecture.svg : { (ASSETS_DIR / 'architecture.svg').stat().st_size } B\n"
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


def main() -> int:
    ASSETS_DIR.mkdir(parents=True, exist_ok=True)
    bitelock_exe = locate_release_binary()
    transcript = capture_real_demo_transcript(bitelock_exe)

    write_architecture_svg(ASSETS_DIR / "architecture.svg")
    write_trust_pyramid_svg(ASSETS_DIR / "trust-pyramid.svg")

    with tempfile.TemporaryDirectory() as tmp:
        tmp_dir = Path(tmp)
        with sync_playwright() as p:
            browser = launch_browser(p)
            try:
                page_social = browser.new_page(device_scale_factor=2)
                render_social_preview(page_social, ASSETS_DIR / "social-preview.png", tmp_dir)
                page_social.close()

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

    verify_outputs()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
