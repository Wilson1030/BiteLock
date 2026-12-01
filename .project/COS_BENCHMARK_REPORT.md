# CoS Architecture Benchmark Report (PED v3.1 Live Stress-Test)

> Empirical telemetry and architecture evaluation across the `bitelock` v0.1 (`T01`–`T07`) and v0.2 (`T08`–`T13`) greenfield build on baseline `fcfdfa65bac9`.

---

## 1. Orchestration & Parallelism Telemetry

- **Total Decomposed Tasks:** 14 scoped units (`T01`–`T07` in v0.1; `v02-contract`, `T08`, `T09-process`, `T09`, `T09-scout`, `T10`, `T11`, `T12`, `T13` in v0.2).
- **Zero-Overlap Merge Conflicts:** **0** Git merge conflicts across all integrated waves (`T01`–`T11` merged cleanly into `fcfdfa65bac9`). Disjoint `scope_files` in `.project/tasks/TXX.md` prevented concurrent worker collisions (e.g., `T02`/`T03`/`T04` 3-way parallel wave, `T06`/`T07` 2-way parallel wave, `T09-process`/`T09`/`T09-scout` staged split, and `T12`/`T13` parallel wave).

| Milestone / Stage | Task ID | Tier / Model | Parallel Wave | Self-Heal / Retries | Gate Status | Observed Notes |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| v0.1 Stage 1 | `T01` | `TIER_CORE` (`Hydrogen` high) | Wave 1 (serial) | 0 code retries | PASS (`6b6ee8a`) | 20 files, 17 unit tests, 0 clippy warnings, 506 KB release binary, 0 network crates |
| v0.1 Stage 2 | `T02` | `TIER_BUILD` (`Hydrogen` med) | Wave 2 (3-way) | 0 | PASS (`b8daacb`) | `src/gate.rs` + `src/runner.rs`, 0 conflicts |
| v0.1 Stage 2 | `T03` | `TIER_BUILD` (`Hydrogen` med) | Wave 2 (3-way) | 0 | PASS (`2c29f98`) | `src/eval.rs` + `src/promote.rs`, 0 conflicts |
| v0.1 Stage 2 | `T04` | `TIER_BUILD` (`Hydrogen` med) | Wave 2 (3-way) | 0 | PASS (`5becb8b`) | `src/adapters.rs` + `src/doctor.rs`, 0 conflicts |
| v0.1 Stage 3 | `T05` | `TIER_CORE` (`Hydrogen` high) | Wave 3 (serial) | 1 gate + 1 audit fix | PASS (`5a2c33f`) | 11 adversarial tests, `scripts/bench_gate.py`, 3.8x latency optimization |
| v0.1 Stage 3 | `T05` Audit | `TIER_AUDIT` / `TIER_VERIFY` (`Neon` high/med) | Cold-start | N/A | FAIL -> PASS | Caught 2 real `git mv` / `git rm` security bypasses via `/interrogate` |
| v0.1 Stage 4 | `T06` | `TIER_BUILD` (`Hydrogen` med) + 2× `TIER_RECON` (`pi`) | Wave 4 (2-way) | 0 | PASS (`738bc63`) | 12/12 synthetic traps caught (0% FP) + 2 live `pi / deepseek-flash` captures |
| v0.1 Stage 4 | `T07` | `TIER_BUILD` (`Hydrogen` med) | Wave 4 (2-way) | 0 | PASS (`5e97d98`) | Editorial media (`demo.gif` 102 KB, `demo.mp4` 25.17s, 2 SVGs, `social-preview.png`) |
| v0.1 Stage 4 | `T06+T07` Verify | `TIER_VERIFY` (`Neon` med) | Cold-start | 1 rebase SHA pin | PASS | Single combined verifier covered both `T06` & `T07` |
| v0.2 Contract | `v02-contract` | `Codex gpt-6.2-sol` (med) | Serial | 0 | PASS (`43d5098`) | Locked `.project/V02_CONTRACT.md` & observed baseline evidence |
| v0.2 Codemap | `T08` | `TIER_BUILD` (`Codex gpt-6.2-sol` med) | Serial | 3rd failure -> mature parsers | PASS (`a23724e`) | Switched from hand-rolled parsing to `syn`, `ruff`, `oxc`, `gosyn` |
| v0.2 Process | `T09-process` | `TIER_BUILD` (`Codex gpt-6.2-sol` med) | Sub-wave | 1 Unix ownership repair | PASS | Non-execing anchor child + Job Objects; 10 `process_supervision` tests |
| v0.2 Routing | `T09` | `TIER_BUILD` (`Codex gpt-6.2-sol` med) | Sub-wave | 3rd failure -> `markdown` 1.0.0 | PASS | Switched from hand-rolled H1 parser to CommonMark `markdown` 1.0.0 |
| v0.2 Scout | `T09-scout` | `TIER_BUILD` (`Codex gpt-6.2-sol` med) | Sub-wave | 0 | PASS | Read-only committed snapshot + 4 `scout_publication` tests |
| v0.2 Dispatch | `T10` | `TIER_BUILD` | Serial | Profile optimization | PASS (`b4691ca`) | 116 tests, `lto="fat"` + `opt-level="z"` + `panic="abort"` -> 4,214,784 B |
| v0.2 Merge | `T11` | `TIER_BUILD` | Serial | 0 | PASS (`fcfdfa6`) | `merge` + `doctor --fix`, 121 tests, 4,328,960 B (`4.13 MiB`) |
| v0.2 CI/Pkg | `T12` | Parallel CI/release track | Wave 5 (2-way) | In progress | Pending | `.github/workflows/**`, `dist-workspace.toml`, `npm/`, `scripts/dogfood.py` |
| v0.2 Launch | `T13` | `TIER_BUILD` (`Hydrogen` med) | Wave 5 (2-way) | 0 | Active | `dispatch-demo.{gif,mp4}`, `README.md`, `launch/`, `COS_BENCHMARK_REPORT.md` |

---

## 2. Context Hygiene & Routing Breakdown

- **Targeted `--spec-file` Discipline:** Every worker received only its `.project/tasks/TXX.md` spec and explicit `scope_files` rather than bulk directory dumps, preventing cross-task drift.
- **Tiered Model Routing & Quota Handover:**
  - **v0.1:** `TIER_CORE` (`Hydrogen` high) handled `T01` and `T05`; `TIER_BUILD` (`Hydrogen` medium) handled `T02`–`T04`, `T06`, `T07`; `TIER_RECON` (`pi / deepseek-flash`) ran live cheating sandbox trials; cold-start `TIER_AUDIT`/`TIER_VERIFY` (`Neon` high/medium) audited security and Gate B readiness.
  - **v0.2 Override & Handover:** At Gate B, the user overrode v0.2 milestone routing to **Codex `gpt-6.2-sol` (medium)** for `v02-contract`, `T08`, `T09-process`, `T09`, and `T09-scout`. After Codex quota exhaustion during v0.2 execution, orchestration handed over cleanly to **CoS `Hydrogen` (`gemini-4-hydrogen`)** for build tasks (`T13`) paired with **`Neon` Medium / High** audit overrides (`TIER_VERIFY` / `TIER_AUDIT`) without losing contract continuity.

---

## 3. Verification & Self-Heal Effectiveness

Deterministic gates (`cargo test --locked --offline`, `cargo clippy --all-targets -- -D warnings`, `git_gate.py`, `run_check.py`, and cold-start `TIER_AUDIT`) caught multiple real defects before merge:

1. **Test Evasion Bypasses (`T05` Audit):** Cold-start `TIER_AUDIT` caught two real `git mv` / `git rm` test-evasion bypasses before `5a2c33f` merged.
2. **Hand-Rolled Parser Fragility (`T08` & `T09`):** Both `T08` (multi-language symbol extraction) and `T09` (CommonMark H1 title extraction) failed three independent verification rounds when using ad-hoc parsers. Following owner escalation, switching to mature pure-Rust parsers (`syn`, `ruff_python_parser`, `oxc_parser`, `gosyn` for `T08`; `markdown` 1.0.0 for `T09`) resolved all edge cases cleanly.
3. **Unix Process-Group Ownership (`T09-process`):** Review identified a PID-reuse / reaper race in Unix group tracking; repaired using a non-execing anchor child with exclusive waiter checks and verified on Docker Desktop WSL2 Linux (`musl`) plus `aarch64-apple-darwin` cross-compilation.
4. **Release Binary Size Regression (`T10`):** Adding the mature AST/CommonMark parsers pushed the stripped release binary to `6.01 MiB` (exceeding the `< 5 MiB` acceptance bar). Caught before merge and resolved in `Cargo.toml` (`lto = "fat"`, `opt-level = "z"`, `codegen-units = 1`, `panic = "abort"`), bringing `target/release/bitelock.exe` down to `4,214,784` bytes (`4.02 MiB`) in `T10` and `4,328,960` bytes (`4.13 MiB`) at `fcfdfa65bac9`.
5. **Windows Git-Spawn Strict-Wall Latency (`fcfdfa65bac9`):** Running `python scripts/bench_gate.py --strict-wall` on `fcfdfa65bac9` (Windows 11, Git `2.55.0.windows.5`, `rustc 1.100.1`) recorded:
   - Binary cold-start median (`bitelock --version`): **`5.04 ms`** (passes `< 20 ms`).
   - Single `git diff --cached` spawn median: **`27.843 ms`** (MSYS2 `git.exe` process-creation floor).
   - Staged-gate wall median (`bitelock gate --staged`): **`38.416 ms`** (`[39.15, 38.409, 38.256, 37.983, 38.241, 39.458, 37.349, 38.424, 89.83, 42.573]`), failing `--strict-wall` on Windows due to the OS `git.exe` spawn floor rather than `bitelock` binary execution.

---

## 4. Honest Friction Log & PED v3.1 Harness Upgrades

### Observed Friction
1. **Lockfile Line Inflation (`T01`):** `git_gate.py` counted auto-generated `Cargo.lock` lines toward `max_lines_changed`, triggering `MAX_LINES_EXCEEDED` on greenfield crate initialization.
2. **Windows `PATH`, `core.autocrlf`, & `__pycache__` Leaks (`T01`, `T13`):** Inherited daemon `PATH` missed newly installed `~/.cargo/bin`, `core.autocrlf` caused byte mismatches against committed policy files in temp sandboxes, and `python -m unittest` generated untracked `__pycache__/*.pyc` files that tripped `dispatch`'s strict clean-worktree check.
3. **Windows MSYS2 `git.exe` Spawn Floor vs. 20 ms Strict-Wall Bar:** Even with `bitelock` cold-start at `4.386–5.04 ms`, invoking `git.exe` on Windows imposes a `23–28 ms` floor per spawn, making a `< 20 ms` wall-clock gate unachievable on Windows without replacing system `git` (which would violate the C-toolchain-free / no-`git2` constraint).

### 3 Concrete Rule Demotions & Harness Upgrades for PED v3.1
1. **Exclude Lockfiles from `max_lines_changed`:** Update `git_gate.py` / `RISK_POLICY.json` to exclude `Cargo.lock`, `package-lock.json`, and `uv.lock` from line-count caps while retaining `custom_diff_rules` security audits on them.
2. **Standardize Windows Sandbox Hygiene in `run_check.py`:** Resolve executables via `shutil.which(..., path=env["PATH"])`, enforce `git config core.autocrlf false` in disposable test repos, and pass `-B` / ignore `__pycache__/` when running Python checks under strict worktree verification.
3. **Split Latency Gates by OS Execution Floor:** Keep `bitelock_cold_start_median_ms < 10 ms` as a cross-platform gate, and enforce `wall_median_ms < 20 ms` (`--strict-wall`) on Linux/macOS CI runners where `git` spawn overhead is sub-3 ms.
