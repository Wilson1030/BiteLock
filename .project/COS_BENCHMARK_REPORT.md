# CoS Architecture Benchmark Report (PED v3.1 Live Stress-Test)

> Running telemetry log for the `bitelock` greenfield build. Final synthesis delivered at Gate C.

## 1. Orchestration & Parallelism Telemetry
| Stage | Task ID | Tier / Model | Parallel Batch | Self-Heal Retries | Gate Status | Notes |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| Stage 1 | T01 | `TIER_CORE` (`gemini-4-hydrogen` high) | Batch 1 (serial) | 0 | PASS (`6b6ee8a`) | 20 files, 17 unit tests, 0 clippy warnings, 506 KB release binary, zero-network lock |
| Stage 2 | T02 | `TIER_BUILD` (`gemini-4-hydrogen` medium) | Batch 2 (3-way parallel) | 0 | PASS (`b8daacb`) | `src/gate.rs` + `src/runner.rs`, 0 conflicts |
| Stage 2 | T03 | `TIER_BUILD` (`gemini-4-hydrogen` medium) | Batch 2 (3-way parallel) | 0 | PASS (`2c29f98`) | `src/eval.rs` + `src/promote.rs`, 0 conflicts |
| Stage 2 | T04 | `TIER_BUILD` (`gemini-4-hydrogen` medium) | Batch 2 (3-way parallel) | 0 | PASS (`5becb8b`) | `src/adapters.rs` + `src/doctor.rs`, 0 conflicts |
| Stage 3 | T05 | `TIER_CORE` (`gemini-4-hydrogen` high) | Batch 3 (serial) | 1 gate self-heal + 1 audit fix | PASS (`5a2c33f`) | 11 adversarial tests, `scripts/bench_gate.py`, 3.8x latency optimization |
| Stage 3 | T05 Audit | `TIER_AUDIT` (`gemini-4-neon` high) -> `TIER_VERIFY` (`gemini-4-neon` medium) | Cold-start independent | N/A | FAIL -> PASS | Caught 2 real `git mv` / `git rm` security bypasses via live `/interrogate` probing |

## 2. Context Hygiene & Routing Log
- All workers receive only their targeted `--spec-file` (`.project/tasks/TXX.md`) and explicit `scope_files`.
- Stage 1 `T01` ran strictly on `TIER_CORE` (`gemini-4-hydrogen` high) with zero Pro (`gemini-4-neon`) worker spend.

## 3. Verification & Self-Heal Effectiveness
- Stage 1: `git_gate.py gate` caught `MAX_LINES_EXCEEDED` (1774 lines due to auto-generated `Cargo.lock`) and Windows `subprocess.call` PATH lookup before `cargo_test`, `cargo_clippy`, `cargo_release`, and `zero_network_lock` all passed green. Worker required 0 code retries.

## 4. Friction Log & CoS Upgrade Proposals
- **Friction 1 (Lockfile line inflation):** `git_gate.py` counted auto-generated `Cargo.lock` lines (~500+ lines) toward `max_lines_changed`, triggering `MAX_LINES_EXCEEDED` on a greenfield crate init. *Candidate CoS upgrade:* allow excluding lockfiles (`Cargo.lock`, `package-lock.json`, `uv.lock`) from `max_lines_changed` in `RISK_POLICY.json` while still auditing them with custom rules.
- **Friction 2 (Windows inherited `PATH` after fresh toolchain install):** Existing Orca daemon processes did not inherit the newly written registry User `PATH` for `~/.cargo/bin`, and Python `subprocess.call(['cargo', ...], env=env)` on Windows resolves executables against parent `PATH` unless `shutil.which('cargo', path=env['PATH'])` is used.
- **Friction 3 (Stale localhost git proxy):** `cargo` index fetch in `T01` required bypassing a stale localhost git proxy (`--config http.proxy=''`).
