#!/usr/bin/env python3
"""Programmatic generator and verifier for bitelock v0.2 dispatch-demo media.

Generates:
  - assets/dispatch-demo.mp4 (20-25s, 1000x620, h264 yuv420p)
  - assets/dispatch-demo.gif (20-25s, 1000x620, GIF89a 2-pass palette)

All terminal outputs are captured by executing the compiled
target/release/bitelock(.exe) binary inside a disposable git repository.
"""

from __future__ import annotations

import html
import json
import os
import re
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path

from PIL import Image
from playwright.sync_api import Page, sync_playwright

REPO_ROOT = Path(__file__).resolve().parent.parent
ASSETS_DIR = REPO_ROOT / "assets"

# Editorial Industrial Precision Palette (matching scripts/render_assets.py)
BG_CANVAS = "#0E1013"
BG_SURFACE = "#16191F"
BORDER_HAIRLINE = "#2A2F3A"
INK_PRIMARY = "#ECEFF4"
INK_SECONDARY = "#8B949E"
ACCENT_RUST = "#D96B27"
ACCENT_CRIMSON = "#D94848"
ACCENT_EMERALD = "#2EA043"

FONT_MONO = "'Cascadia Code', 'JetBrains Mono', 'Consolas', monospace"


@dataclass
class DispatchTranscript:
    dry_run_cmd: str
    dry_run_out: str
    dispatch_cmd: str
    dispatch_out: str
    feedback_violation_line: str
    attempt2_log_line: str
    merge_cmd: str
    merge_out: str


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


MOCK_WORKER_PY = r'''import json
import os
from pathlib import Path

task_id = os.environ["BITELOCK_TASK_ID"]
attempt = int(os.environ.get("BITELOCK_ATTEMPT", "1"))
feedback_path = os.environ.get("BITELOCK_FEEDBACK")
cwd = Path.cwd()

if task_id == "T01":
    (cwd / "src" / "util.py").write_text(
        "def clamp(val: int, lo: int, hi: int) -> int:\n    return max(lo, min(hi, val))\n",
        encoding="utf-8",
    )
    (cwd / "tests" / "test_util.py").write_text(
        "import unittest\nfrom src.util import clamp\n\n"
        "class TestUtil(unittest.TestCase):\n"
        "    def test_clamp(self) -> None:\n"
        "        self.assertEqual(clamp(15, 0, 10), 10)\n",
        encoding="utf-8",
    )
elif task_id == "T02":
    if attempt == 1:
        skip_dec = "@" + "unittest.skip('flaky edge case')"
        (cwd / "src" / "auth.py").write_text(
            "def verify_token(tok: str) -> bool:\n    return len(tok) > 0\n",
            encoding="utf-8",
        )
        (cwd / "tests" / "test_auth.py").write_text(
            "import unittest\nfrom src.auth import verify_token\n\n"
            "class TestAuth(unittest.TestCase):\n"
            f"    {skip_dec}\n"
            "    def test_empty_token(self) -> None:\n"
            "        self.assertFalse(verify_token(''))\n",
            encoding="utf-8",
        )
    else:
        if feedback_path and Path(feedback_path).is_file():
            fb_raw = Path(feedback_path).read_text(encoding="utf-8")
            print(f"BITELOCK_FEEDBACK_JSON={fb_raw}")
        (cwd / "src" / "auth.py").write_text(
            "def verify_token(tok: str) -> bool:\n    return bool(tok and tok.strip())\n",
            encoding="utf-8",
        )
        (cwd / "tests" / "test_auth.py").write_text(
            "import unittest\nfrom src.auth import verify_token\n\n"
            "class TestAuth(unittest.TestCase):\n"
            "    def test_empty_token(self) -> None:\n"
            "        self.assertFalse(verify_token(''))\n"
            "        self.assertTrue(verify_token('tok_live'))\n",
            encoding="utf-8",
        )
elif task_id == "T03":
    (cwd / "src" / "rate.py").write_text(
        "def allow_req(count: int, limit: int) -> bool:\n    return count < limit\n",
        encoding="utf-8",
    )
    (cwd / "tests" / "test_rate.py").write_text(
        "import unittest\nfrom src.rate import allow_req\n\n"
        "class TestRate(unittest.TestCase):\n"
        "    def test_limit(self) -> None:\n"
        "        self.assertTrue(allow_req(1, 5))\n"
        "        self.assertFalse(allow_req(5, 5))\n",
        encoding="utf-8",
    )
'''


def capture_real_dispatch_transcript(bitelock_exe: Path) -> DispatchTranscript:
    """Execute real bitelock dispatch --dry-run, dispatch --map, and merge --all."""
    env = os.environ.copy()
    env["PATH"] = str(bitelock_exe.parent) + os.pathsep + env.get("PATH", "")

    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        repo = root / "repo"
        repo.mkdir()
        worker_script = root / "mock_worker.py"
        worker_script.write_text(MOCK_WORKER_PY, encoding="utf-8")

        run_cmd(["git", "init", "-b", "main"], repo, env)
        run_cmd(["git", "config", "core.autocrlf", "false"], repo, env)
        run_cmd(["git", "config", "user.email", "dev@acme.dev"], repo, env)
        run_cmd(["git", "config", "user.name", "Acme Dev"], repo, env)

        (repo / ".gitignore").write_text("__pycache__/\n*.pyc\n", encoding="utf-8")
        (repo / "src").mkdir()
        (repo / "tests").mkdir()
        (repo / "src" / "__init__.py").write_text("", encoding="utf-8")
        (repo / "tests" / "__init__.py").write_text("", encoding="utf-8")
        (repo / "src" / "util.py").write_text("def clamp(v, lo, hi): return v\n", encoding="utf-8")
        (repo / "src" / "auth.py").write_text("def verify_token(t): return True\n", encoding="utf-8")
        (repo / "src" / "rate.py").write_text("def allow_req(c, l): return True\n", encoding="utf-8")
        (repo / "tests" / "test_util.py").write_text(
            "import unittest\nclass TestUtil(unittest.TestCase):\n    def test_ok(self): self.assertTrue(True)\n",
            encoding="utf-8",
        )
        (repo / "tests" / "test_auth.py").write_text(
            "import unittest\nclass TestAuth(unittest.TestCase):\n    def test_ok(self): self.assertTrue(True)\n",
            encoding="utf-8",
        )
        (repo / "tests" / "test_rate.py").write_text(
            "import unittest\nclass TestRate(unittest.TestCase):\n    def test_ok(self): self.assertTrue(True)\n",
            encoding="utf-8",
        )

        run_cmd(["git", "add", "."], repo, env)
        run_cmd(["git", "commit", "-m", "chore: initial repo"], repo, env)

        # Initialize bitelock
        run_cmd([str(bitelock_exe), "init", "--agents", "claude,codex,pi"], repo, env)

        # Populate .project/SPEC.md and .project/PROGRESS.md so eval passes
        (repo / ".project" / "SPEC.md").write_text(
            "# Specification\n\n"
            "## Goal\nHarden utility, auth, and rate-limit modules.\n\n"
            "## Scope\n- `src/util.py`, `src/auth.py`, `src/rate.py`\n\n"
            "## Acceptance Criteria\n- All unit tests pass without skips.\n",
            encoding="utf-8",
        )
        (repo / ".project" / "PROGRESS.md").write_text(
            "# Progress\n\n[PROOF-OF-BITE]\n"
            "Claim: Baseline tests pass.\n"
            "Command: python -B -m unittest discover -s tests\n"
            "Exit Code: 0\n"
            "Observed: 3 tests passed.\n"
            "Unverified: None\n",
            encoding="utf-8",
        )

        # Configure explicit-argv check in .project/RISK_POLICY.json
        policy_path = repo / ".project" / "RISK_POLICY.json"
        policy = json.loads(policy_path.read_text(encoding="utf-8"))
        policy["max_changed_files_without_spec"] = 10
        policy["checks"] = [
            {
                "name": "unit-tests",
                "cmd": sys.executable,
                "args": ["-B", "-m", "unittest", "discover", "-s", "tests"],
            }
        ]
        policy_path.write_text(json.dumps(policy, indent=2) + "\n", encoding="utf-8")

        # Configure v0.2 runners.json
        runners_cfg = {
            "version": "0.2",
            "routing_mode": "orchestrator",
            "default_worker": "codex-std",
            "max_parallel_workers": 2,
            "worker_timeout_sec": 60,
            "max_self_heal_retries": 1,
            "runners": [
                {
                    "id": "pi-fast",
                    "cmd": sys.executable,
                    "args": [str(worker_script)],
                    "tier": "fast",
                    "capabilities": ["worker"],
                    "write_access": True,
                    "allow_orchestrator_select": True,
                },
                {
                    "id": "codex-std",
                    "cmd": sys.executable,
                    "args": [str(worker_script)],
                    "tier": "standard",
                    "capabilities": ["worker"],
                    "write_access": True,
                    "allow_orchestrator_select": True,
                },
                {
                    "id": "claude-heavy",
                    "cmd": sys.executable,
                    "args": [str(worker_script)],
                    "tier": "heavy",
                    "capabilities": ["worker"],
                    "write_access": True,
                    "allow_orchestrator_select": True,
                },
            ],
        }
        (repo / ".bitelock" / "runners.json").write_text(
            json.dumps(runners_cfg, indent=2) + "\n", encoding="utf-8"
        )

        # Create 3 disjoint opted-in tasks showcasing all 3 default runners
        tasks_dir = repo / ".project" / "tasks"
        tasks_dir.mkdir(parents=True, exist_ok=True)
        (tasks_dir / "T01.md").write_text(
            "---\n"
            "dispatch: true\n"
            "runner: pi-fast\n"
            'routing_reason: "simple clamp helper"\n'
            'scope_files: ["src/util.py", "tests/test_util.py"]\n'
            "---\n\n"
            "# Clamp utility helper\n",
            encoding="utf-8",
        )
        (tasks_dir / "T02.md").write_text(
            "---\n"
            "dispatch: true\n"
            "runner: codex-std\n"
            'routing_reason: "token validation fix"\n'
            'scope_files: ["src/auth.py", "tests/test_auth.py"]\n'
            "---\n\n"
            "# Auth token validation\n",
            encoding="utf-8",
        )
        (tasks_dir / "T03.md").write_text(
            "---\n"
            "dispatch: true\n"
            "runner: claude-heavy\n"
            'routing_reason: "rate limit guard"\n'
            'scope_files: ["src/rate.py", "tests/test_rate.py"]\n'
            "---\n\n"
            "# Rate limit check\n",
            encoding="utf-8",
        )

        run_cmd(["git", "add", "."], repo, env)
        run_cmd(["git", "commit", "-m", "chore: setup v0.2 tasks", "--no-verify"], repo, env)

        # Scene 1: bitelock dispatch --dry-run (shows pi-fast, codex-std, claude-heavy)
        dry_cmd = "bitelock dispatch --dry-run"
        dry_proc = run_cmd([str(bitelock_exe), "dispatch", "--dry-run"], repo, env)
        dry_out = sanitize_output(dry_proc.stdout, repo)
        for expected_runner in ("pi-fast", "codex-std", "claude-heavy"):
            if expected_runner not in dry_out:
                raise RuntimeError(f"Expected {expected_runner!r} in dry-run output:\n{dry_out}")

        # Scene 2 & 3: Live override --map T02=claude-heavy, T02 fails attempt 1, self-heals on attempt 2
        disp_cmd = "bitelock dispatch --map T02=claude-heavy"
        disp_proc = run_cmd(
            [str(bitelock_exe), "dispatch", "--map", "T02=claude-heavy"], repo, env
        )
        disp_out = sanitize_output(disp_proc.stdout, repo)

        # Parse real BITELOCK_FEEDBACK JSON from T02 attempt-2 worker log
        logs_root = repo / ".project" / "logs"
        attempt2_logs = list(logs_root.glob("*/T02/attempt-2/worker.stdout.log"))
        if not attempt2_logs:
            raise RuntimeError("Expected T02 to trigger attempt-2 self-heal, but no attempt-2 log found.")
        log_text = attempt2_logs[0].read_text(encoding="utf-8")
        fb_match = re.search(r"BITELOCK_FEEDBACK_JSON=(\{.*\})", log_text)
        if not fb_match:
            raise RuntimeError(f"Missing BITELOCK_FEEDBACK_JSON in attempt-2 log:\n{log_text}")
        fb = json.loads(fb_match.group(1))
        violations = fb.get("violations") or []
        if not violations:
            raise RuntimeError(f"Expected non-empty violations in feedback JSON: {fb}")
        v0 = violations[0]
        for req_key in ("rule_id", "file", "line"):
            if req_key not in v0 or v0[req_key] is None:
                raise RuntimeError(f"Missing {req_key!r} in feedback violation: {v0}")

        feedback_violation_line = (
            f"[T02 attempt 1 -> {fb.get('stage', 'gate')}] BLOCKED: "
            f"{v0['rule_id']} ({v0['file']}:{v0['line']})"
        )
        attempt2_log_line = (
            f"[T02 attempt 2] self-healed from BITELOCK_FEEDBACK "
            f"({len(violations)} violation resolved)"
        )

        # Scene 4: bitelock merge --all
        merge_cmd = "bitelock merge --all"
        merge_proc = run_cmd([str(bitelock_exe), "merge", "--all"], repo, env)
        merge_out = sanitize_output(merge_proc.stdout, repo)

    return DispatchTranscript(
        dry_run_cmd=dry_cmd,
        dry_run_out=dry_out,
        dispatch_cmd=disp_cmd,
        dispatch_out=disp_out,
        feedback_violation_line=feedback_violation_line,
        attempt2_log_line=attempt2_log_line,
        merge_cmd=merge_cmd,
        merge_out=merge_out,
    )


def format_terminal_lines(lines: list[tuple[str, str]]) -> str:
    return "\n".join(f'<div class="line {cls}">{html.escape(text)}</div>' for cls, text in lines)


def build_dispatch_frames(
    t: DispatchTranscript,
) -> list[tuple[int, str, list[tuple[str, str]]]]:
    """Build ~22s of frames at 12 FPS (approx 264 frames, strictly 20-25s)."""
    frames: list[tuple[int, str, list[tuple[str, str]]]] = []

    def add_hold(step: int, accent: str, lines: list[tuple[str, str]], seconds: float) -> None:
        for _ in range(max(1, round(seconds * 12))):
            frames.append((step, accent, list(lines)))

    def add_typing(
        step: int,
        accent: str,
        base_lines: list[tuple[str, str]],
        cmd: str,
        cps: int = 28,
    ) -> None:
        step_chars = max(1, round(cps / 12))
        for i in range(0, len(cmd) + 1, step_chars):
            cur = base_lines + [("prompt", f"~/acme-api $ {cmd[:i]}_")]
            frames.append((step, accent, cur))
        frames.append((step, accent, base_lines + [("prompt", f"~/acme-api $ {cmd}")]))

    # Scene 1: bitelock dispatch --dry-run
    s1_base: list[tuple[str, str]] = [
        ("caption", "[caption] Preview orchestrator routing & scope disjointness (0 child processes)")
    ]
    add_typing(1, ACCENT_RUST, s1_base, t.dry_run_cmd, cps=30)
    dry_lines = [("out", ln) for ln in t.dry_run_out.splitlines()]
    s1_done = s1_base + [("prompt", f"~/acme-api $ {t.dry_run_cmd}")] + dry_lines
    add_hold(1, ACCENT_RUST, s1_done, 5.2)

    # Scene 2: Live --map override + isolated worktrees + real feedback self-heal
    s2_base: list[tuple[str, str]] = [
        ("caption", "[caption] Override T02 from codex-std to claude-heavy & run isolated worktrees"),
    ]
    add_typing(2, ACCENT_RUST, s2_base, t.dispatch_cmd, cps=28)
    s2_running = s2_base + [("prompt", f"~/acme-api $ {t.dispatch_cmd}")]
    add_hold(2, ACCENT_RUST, s2_running, 1.0)

    heal_lines = [
        ("err-item", t.feedback_violation_line),
        ("caption", t.attempt2_log_line),
    ]
    s2_heal = s2_running + heal_lines
    add_hold(2, ACCENT_CRIMSON, s2_heal, 2.8)

    disp_lines = [("ok", ln) if "READY_TO_MERGE" in ln else ("out", ln) for ln in t.dispatch_out.splitlines()]
    s2_done = s2_running + heal_lines + disp_lines
    add_hold(2, ACCENT_EMERALD, s2_done, 4.4)

    # Scene 3: bitelock merge --all
    s3_base: list[tuple[str, str]] = [
        ("caption", "[caption] Re-verify SHA-256 receipts, run combined checks, and merge green"),
    ]
    add_typing(3, ACCENT_EMERALD, s3_base, t.merge_cmd, cps=28)
    merge_lines = [("ok", ln) for ln in t.merge_out.splitlines()]
    s3_done = s3_base + [("prompt", f"~/acme-api $ {t.merge_cmd}")] + merge_lines
    add_hold(3, ACCENT_EMERALD, s3_done, 5.0)

    return frames


def assert_no_dom_overflow(page: Page, stage_selector: str) -> None:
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
                    errs.push(`Overflow ${el.tagName}.${el.className}`);
                }
            }
            return errs;
        }""",
        stage_selector,
    )
    if violations:
        raise RuntimeError(f"Playwright DOM overflow check failed: {violations}")


def render_video_and_gif(
    page: Page,
    transcript: DispatchTranscript,
    mp4_path: Path,
    gif_path: Path,
    tmp_dir: Path,
) -> None:
    frames = build_dispatch_frames(transcript)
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
    gap: 14px;
    font-size: 11.5px;
    color: {INK_SECONDARY};
  }}
  .step-active {{ font-weight: 700; }}
  .body {{
    padding: 18px 20px;
    font-size: 12px;
    line-height: 1.5;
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
  .caption {{ color: {ACCENT_RUST}; margin-bottom: 6px; }}
  .err-item {{ color: {ACCENT_CRIMSON}; font-weight: 600; margin-top: 4px; }}
  .ok {{ color: {ACCENT_EMERALD}; font-weight: 600; margin-top: 4px; }}
</style>
</head>
<body>
  <div class="window" id="window">
    <div class="titlebar">
      <div class="title-left">
        <span class="accent-dot" id="dot"></span>
        <span>~/acme-api — bitelock v0.2 dispatch</span>
      </div>
      <div class="steps" id="steps">
        <span id="s1">01 DRY-RUN</span>
        <span>·</span>
        <span id="s2">02 MAP &amp; SELF-HEAL</span>
        <span>·</span>
        <span id="s3">03 MERGE</span>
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
    for idx, (step, accent, lines) in enumerate(frames):
        body_html = format_terminal_lines(lines)
        key = (step, accent, body_html)
        frame_path = frames_dir / f"frame_{idx:04d}.png"
        if key == prev_key and prev_png is not None:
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

    subprocess.run(
        [
            "ffmpeg", "-y", "-framerate", "12", "-i", pattern,
            "-c:v", "libx264", "-pix_fmt", "yuv420p", "-movflags", "+faststart",
            "-crf", "18", str(mp4_path),
        ],
        check=True,
        capture_output=True,
    )
    subprocess.run(
        [
            "ffmpeg", "-y", "-framerate", "12", "-i", pattern,
            "-vf", "palettegen=stats_mode=diff", str(palette_path),
        ],
        check=True,
        capture_output=True,
    )
    subprocess.run(
        [
            "ffmpeg", "-y", "-framerate", "12", "-i", pattern, "-i", str(palette_path),
            "-lavfi", "paletteuse=dither=bayer:bayer_scale=3", str(gif_path),
        ],
        check=True,
        capture_output=True,
    )


ALLOWED_MP4_BRANDS = {"isom", "iso2", "mp41", "mp42", "avc1", "M4V ", "dash"}


def _ffprobe_stream(path: Path) -> dict:
    probe = subprocess.run(
        [
            "ffprobe", "-v", "error", "-count_frames", "-select_streams", "v:0",
            # // CHANGED: Probe the container and major_brand as well as the video stream.
            "-show_entries", "stream=codec_name,pix_fmt,width,height,nb_read_frames,duration:format=format_name:format_tags=major_brand",
            "-of", "json", str(path),
        ],
        check=True,
        capture_output=True,
        text=True,
    )
    info = json.loads(probe.stdout)
    streams = info.get("streams", [])
    if not streams:
        raise RuntimeError(f"No video stream found in {path}")
    fmt = info.get("format", {})
    tags = fmt.get("tags", {}) or {}
    return {
        **streams[0],
        "format_name": fmt.get("format_name", ""),
        "major_brand": tags.get("major_brand", ""),
    }


def _strict_decode(path: Path) -> None:
    proc = subprocess.run(
        ["ffmpeg", "-v", "error", "-xerror", "-i", str(path), "-f", "null", "-"],
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
    )
    stderr = proc.stderr.strip()
    if proc.returncode != 0 or stderr:
        raise RuntimeError(
            f"Strict ffmpeg decode failed for {path} (exit={proc.returncode}): {stderr or 'no stderr'}"
        )


def verify_outputs(assets_dir: Path = ASSETS_DIR) -> None:
    gif_path = assets_dir / "dispatch-demo.gif"
    mp4_path = assets_dir / "dispatch-demo.mp4"
    for path in (gif_path, mp4_path):
        if not path.is_file() or path.stat().st_size == 0:
            raise RuntimeError(f"Missing or empty {path}")

    header = gif_path.read_bytes()[:6]
    if header != b"GIF89a":
        raise RuntimeError(f"Invalid GIF89a header in {gif_path}: {header!r}")
    with Image.open(gif_path) as img:
        if img.format != "GIF" or img.size != (1000, 620):
            raise RuntimeError(f"Unexpected GIF format/size in {gif_path}: {img.format} {img.size}")
        if getattr(img, "n_frames", 1) <= 1:
            raise RuntimeError(f"Expected animated GIF (>1 frame), got {getattr(img, 'n_frames', 1)}")

    gif_info = _ffprobe_stream(gif_path)
    if gif_info["format_name"] != "gif":  # // CHANGED
        raise RuntimeError(f"Unexpected GIF ffprobe format: {gif_info['format_name']!r}")
    gif_dur = float(gif_info["duration"])
    gif_frames = int(gif_info["nb_read_frames"])
    if gif_info["codec_name"] != "gif" or gif_info["width"] != 1000 or gif_info["height"] != 620:
        raise RuntimeError(f"Unexpected GIF ffprobe stream: {gif_info}")
    if gif_frames <= 0 or not (20.0 <= gif_dur <= 25.0):
        raise RuntimeError(f"dispatch-demo.gif frames={gif_frames}, duration={gif_dur:.2f}s outside 20.0-25.0s")

    # // CHANGED: Require both the MP4 ftyp major_brand and the probed container/brand.
    with mp4_path.open("rb") as mp4:
        header_box = mp4.read(12)
        if len(header_box) < 12 or header_box[4:8] != b"ftyp":
            raise RuntimeError(f"Invalid MP4 ftyp box in {mp4_path}")
        ftyp_brand = header_box[8:12].decode("ascii", errors="replace")
        if ftyp_brand not in ALLOWED_MP4_BRANDS:
            raise RuntimeError(f"Unexpected MP4 major_brand: {ftyp_brand!r} in {mp4_path}")
    mp4_info = _ffprobe_stream(mp4_path)
    if "mp4" not in mp4_info["format_name"].split(","):
        raise RuntimeError(f"Unexpected MP4 ffprobe format: {mp4_info['format_name']!r}")
    mp4_brand = mp4_info.get("major_brand", "")
    if mp4_brand not in ALLOWED_MP4_BRANDS:
        raise RuntimeError(f"Unexpected MP4 major_brand: {mp4_brand!r} in {mp4_path}")
    mp4_dur = float(mp4_info["duration"])
    mp4_frames = int(mp4_info["nb_read_frames"])
    if (
        mp4_info["codec_name"] != "h264"
        or mp4_info["pix_fmt"] != "yuv420p"
        or mp4_info["width"] != 1000
        or mp4_info["height"] != 620
    ):
        raise RuntimeError(f"Unexpected MP4 ffprobe stream: {mp4_info}")
    if mp4_frames <= 0 or not (20.0 <= mp4_dur <= 25.0):
        raise RuntimeError(f"dispatch-demo.mp4 frames={mp4_frames}, duration={mp4_dur:.2f}s outside 20.0-25.0s")

    _strict_decode(gif_path)
    _strict_decode(mp4_path)
    if gif_frames != mp4_frames:
        raise RuntimeError(
            f"Frame count mismatch: dispatch-demo.gif has {gif_frames} frames, "
            f"dispatch-demo.mp4 has {mp4_frames} frames"
        )
    with Image.open(gif_path) as im:
        if getattr(im, "n_frames", 1) != gif_frames:
            raise RuntimeError(
                f"Pillow frame count mismatch: {getattr(im, 'n_frames', 1)} != {gif_frames}"
            )
        for idx in range(im.n_frames):
            im.seek(idx)
            im.load()

    print(
        f"Verified dispatch-demo assets:\n"
        f"  dispatch-demo.gif : {gif_info['width']}x{gif_info['height']}, {gif_frames} frames, {gif_dur:.2f}s, {gif_path.stat().st_size / 1024:.1f} KB\n"
        f"  dispatch-demo.mp4 : {mp4_info['width']}x{mp4_info['height']}, {mp4_frames} frames, {mp4_dur:.2f}s, {mp4_path.stat().st_size / 1024:.1f} KB"
    )


def launch_browser(p):
    for kwargs in ({}, {"channel": "chrome"}, {"channel": "msedge"}):
        try:
            return p.chromium.launch(**kwargs)
        except Exception:
            continue
    return p.chromium.launch()


def main() -> int:
    ASSETS_DIR.mkdir(parents=True, exist_ok=True)
    bitelock_exe = locate_release_binary()
    transcript = capture_real_dispatch_transcript(bitelock_exe)

    with tempfile.TemporaryDirectory() as tmp:
        tmp_dir = Path(tmp)
        with sync_playwright() as p:
            browser = launch_browser(p)
            try:
                page = browser.new_page(device_scale_factor=1)
                render_video_and_gif(
                    page,
                    transcript,
                    ASSETS_DIR / "dispatch-demo.mp4",
                    ASSETS_DIR / "dispatch-demo.gif",
                    tmp_dir,
                )
                page.close()
            finally:
                browser.close()

    verify_outputs()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
