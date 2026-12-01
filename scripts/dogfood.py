#!/usr/bin/env python3
"""Reproducible dogfooding harness for bitelock eval, check, and gate."""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path


def locate_release_binary(repo_root: Path) -> Path:
    exe_name = "bitelock.exe" if os.name == "nt" else "bitelock"
    candidate = repo_root / "target" / "release" / exe_name
    if candidate.is_file():
        return candidate
    raise FileNotFoundError(
        f"Release binary not found at {candidate}. Run `cargo build --release --locked --offline` first."
    )


def run_cmd(
    cmd: list[str],
    cwd: Path,
    env: dict[str, str] | None = None,
    *,
    expect_zero: bool = True,
) -> subprocess.CompletedProcess[str]:
    proc = subprocess.run(
        cmd,
        cwd=cwd,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )
    if expect_zero and proc.returncode != 0:
        raise RuntimeError(
            f"Command {cmd!r} failed with exit code {proc.returncode}\n"
            f"stdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
        )
    return proc


def parse_json_output(proc: subprocess.CompletedProcess[str], label: str) -> dict[str, object]:
    try:
        data = json.loads(proc.stdout)
    except json.JSONDecodeError as exc:
        raise RuntimeError(
            f"{label} did not emit valid JSON: {exc}\nstdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
        ) from exc
    if not isinstance(data, dict):
        raise RuntimeError(f"{label} JSON output must be an object, got {type(data).__name__}")
    return data


def main() -> int:
    repo_root = Path(__file__).resolve().parent.parent
    bin_path = locate_release_binary(repo_root)

    child_env = os.environ.copy()
    child_env.setdefault("CARGO_TARGET_DIR", str(repo_root / "target"))

    with tempfile.TemporaryDirectory(prefix="bitelock-dogfood-") as tmp_dir:
        sandbox = Path(tmp_dir) / "repo"
        run_cmd(["git", "clone", "--quiet", "--no-hardlinks", str(repo_root), str(sandbox)], Path(tmp_dir))
        run_cmd(["git", "config", "user.name", "bitelock-dogfood"], sandbox)
        run_cmd(["git", "config", "user.email", "dogfood@bitelock.local"], sandbox)

        policy_path = sandbox / ".project" / "RISK_POLICY.json"
        if not policy_path.is_file():
            raise FileNotFoundError(f"Missing {policy_path}")
        policy = json.loads(policy_path.read_text(encoding="utf-8"))
        policy["checks"] = [
            {
                "name": "repo_unit_tests",
                "cmd": "cargo",
                "args": ["test", "--locked", "--offline", "--bin", "bitelock"],
            }
        ]
        policy_path.write_text(json.dumps(policy, indent=2) + "\n", encoding="utf-8")

        run_cmd(["git", "add", ".project/RISK_POLICY.json"], sandbox)
        run_cmd(
            ["git", "commit", "--no-verify", "-m", "dogfood: configure explicit-argv unit test check"],
            sandbox,
        )
        fixture_head = run_cmd(["git", "rev-parse", "HEAD"], sandbox).stdout.strip()

        test_cmd = ["cargo", "test", "--locked", "--offline", "--bin", "bitelock"]
        test_proc = run_cmd(test_cmd, sandbox, env=child_env)
        combined_test_out = f"{test_proc.stdout}\n{test_proc.stderr}"
        result_lines = [
            line.strip()
            for line in combined_test_out.splitlines()
            if "test result:" in line
        ]
        if not result_lines:
            raise RuntimeError(
                f"Expected 'test result:' summary from {test_cmd!r}, got:\n{combined_test_out}"
            )
        test_summary = result_lines[-1]
        if not re.search(r"\btest result:\s+ok\.", test_summary):
            raise RuntimeError(f"Unit tests did not report ok: {test_summary}")

        spec_path = sandbox / ".project" / "SPEC.md"
        spec_path.write_text(
            "# Dogfood Verification Spec\n\n"
            "## Goal\n"
            "Verify that the compiled release bitelock binary validates repository spec hygiene, "
            "executes explicit-argv policy checks, mints a fresh staged receipt, and passes staged gate.\n\n"
            "## Scope\n"
            "- `.project/RISK_POLICY.json`: Explicit-argv `repo_unit_tests` check.\n"
            "- `.project/SPEC.md` and `.project/PROGRESS.md`: Populated spec and Proof-of-Bite evidence.\n"
            "- `bitelock eval`, `bitelock check --staged`, and `bitelock gate --staged`.\n\n"
            "## Acceptance Criteria\n"
            "- [x] `cargo test --locked --offline --bin bitelock` exits 0.\n"
            "- [x] `bitelock eval --format json`, `bitelock check --staged --format json`, and "
            "`bitelock gate --staged --format json` exit 0 with zero violations and a fresh receipt.\n",
            encoding="utf-8",
        )

        progress_path = sandbox / ".project" / "PROGRESS.md"
        progress_path.write_text(
            "# Dogfood Progress\n\n"
            "## [PROOF-OF-BITE]\n"
            "- Claim: Compiled release `bitelock` passes unit tests, spec eval, staged check, and staged gate on a disposable clone.\n"
            "- Command: `cargo test --locked --offline --bin bitelock` -> `bitelock eval --format json` -> `bitelock check --staged --format json` -> `bitelock gate --staged --format json`\n"
            f"- Exit Code: {test_proc.returncode}\n"
            f"- Observed: Fixture HEAD `{fixture_head}` ran `repo_unit_tests` (`{test_summary}`).\n"
            "- Unverified: Remote CI matrix execution.\n",
            encoding="utf-8",
        )

        run_cmd(["git", "add", ".project/SPEC.md", ".project/PROGRESS.md"], sandbox)

        eval_proc = run_cmd([str(bin_path), "eval", "--format", "json"], sandbox, env=child_env)
        eval_report = parse_json_output(eval_proc, "bitelock eval")
        if eval_report.get("status") != "pass" or eval_report.get("violations") != []:
            raise RuntimeError(f"bitelock eval failed: {eval_report}")

        check_proc = run_cmd(
            [str(bin_path), "check", "--staged", "--format", "json"],
            sandbox,
            env=child_env,
        )
        check_report = parse_json_output(check_proc, "bitelock check")
        checks_passed = check_report.get("checks_passed")
        if (
            check_report.get("passed") is not True
            or check_report.get("scope") != "staged"
            or not isinstance(checks_passed, list)
            or not checks_passed
            or "repo_unit_tests" not in checks_passed
            or check_report.get("violations") != []
        ):
            raise RuntimeError(f"bitelock check failed validation: {check_report}")

        receipt_path = sandbox / ".project" / ".verified_receipt.json"
        if not receipt_path.is_file():
            raise RuntimeError(f"Missing expected receipt file at {receipt_path}")
        disk_receipt = json.loads(receipt_path.read_text(encoding="utf-8"))
        report_receipt = check_report.get("receipt")
        if disk_receipt != report_receipt:
            raise RuntimeError(
                f"On-disk receipt does not match check JSON receipt:\ndisk={disk_receipt}\nreport={report_receipt}"
            )
        if disk_receipt.get("head") != fixture_head:
            raise RuntimeError(
                f"Receipt HEAD mismatch: expected {fixture_head}, got {disk_receipt.get('head')}"
            )
        if not disk_receipt.get("checks_passed"):
            raise RuntimeError(f"Receipt checks_passed is empty: {disk_receipt}")

        gate_proc = run_cmd(
            [str(bin_path), "gate", "--staged", "--format", "json"],
            sandbox,
            env=child_env,
        )
        gate_report = parse_json_output(gate_proc, "bitelock gate")
        if gate_report.get("status") != "pass" or gate_report.get("violations") != []:
            raise RuntimeError(f"bitelock gate failed: {gate_report}")

        summary = {
            "overall_pass": True,
            "binary": str(bin_path),
            "fixture_head": fixture_head,
            "test_summary": test_summary,
            "checks_passed": checks_passed,
            "receipt_head": disk_receipt.get("head"),
            "tree_fingerprint": disk_receipt.get("tree_fingerprint"),
            "eval_status": eval_report.get("status"),
            "gate_status": gate_report.get("status"),
        }
        print(json.dumps(summary, indent=2))
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as exc:
        print(f"dogfood.py FAILED: {exc}", file=sys.stderr)
        sys.exit(1)
