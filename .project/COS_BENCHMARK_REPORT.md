# CoS Architecture Benchmark Report (PED v3.1 Live Stress-Test)

> Empirical telemetry and architecture evaluation across the `bitelock` v0.1 (`T01`–`T07`) and v0.2 (`T08`–`T13`) greenfield build on baseline `fcfdfa65bac9`.

---

## 1. Orchestration & Parallelism Telemetry

- **Total Scoped Units:** **16** decomposed task units (**7** in v0.1: `T01`–`T07`; **9** in v0.2: `v02-contract`, `T08`, `T09-process`, `T09`, `T09-scout`, `T10`, `T11`, `T12`, `T13`).
- **Parallel Batches / Waves:** **9** execution waves total (**4** stages in v0.1: Wave 1 serial `T01`, Wave 2 3-way parallel `T02`/`T03`/`T04`, Wave 3 serial `T05`, Wave 4 2-way parallel `T06`/`T07`; **5** waves in v0.2: `v02-contract` serial, `T08` serial, `T09-process`/`T09`/`T09-scout` sub-wave, `T10` -> `T11` serial, and Wave 5 2-way parallel `T12`/`T13`).
- **Ephemeral Workers Spawned:** Stage 4 recorded **5** ephemeral workers (`2× TIER_BUILD` for `T06`/`T07`, `2× TIER_RECON` `pi / deepseek-flash` live trials, `1× TIER_VERIFY` `Neon` medium). Exact worker spawn counts for v0.1 Stages 1–3 and v0.2 `T08`–`T12` beyond the 16 task assignments and 2 standalone audit/verify passes are `Unrecorded in local task files`.
- **Zero-Overlap Merge Conflicts:** **0** Git merge conflicts across all **14** integrated task units (`T01`–`T11` merged into `fcfdfa65bac9`).

| Milestone / Stage | Task ID (16 Units) | Tier / Model | Execution Wave | Self-Heal / Escalation | Gate Status | Observed Notes |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| v0.1 Stage 1 | `T01` | `TIER_CORE` (`Hydrogen` high) | Wave 1 (serial) | 0 code retries | PASS (`6b6ee8a`) | 20 files, 17 unit tests, 0 clippy warnings, 506 KB binary, 0 network crates |
| v0.1 Stage 2 | `T02` | `TIER_BUILD` (`Hydrogen` med) | Wave 2 (3-way) | 0 | PASS (`b8daacb`) | `src/gate.rs` + `src/runner.rs`, 0 conflicts |
| v0.1 Stage 2 | `T03` | `TIER_BUILD` (`Hydrogen` med) | Wave 2 (3-way) | 0 | PASS (`2c29f98`) | `src/eval.rs` + `src/promote.rs`, 0 conflicts |
| v0.1 Stage 2 | `T04` | `TIER_BUILD` (`Hydrogen` med) | Wave 2 (3-way) | 0 | PASS (`5becb8b`) | `src/adapters.rs` + `src/doctor.rs`, 0 conflicts |
| v0.1 Stage 3 | `T05` | `TIER_CORE` (`Hydrogen` high) | Wave 3 (serial) | 1 gate + 1 audit fix | PASS (`5a2c33f`) | 11 adversarial tests, `scripts/bench_gate.py`, 3.8x latency optimization |
| v0.1 Stage 4 | `T06` | `TIER_BUILD` (`Hydrogen` med) + 2× `TIER_RECON` (`pi`) | Wave 4 (2-way) | 0 | PASS (`738bc63`) | 12/12 synthetic traps caught (0% FP) + 2 live `pi / deepseek-flash` captures |
| v0.1 Stage 4 | `T07` | `TIER_BUILD` (`Hydrogen` med) | Wave 4 (2-way) | 0 | PASS (`5e97d98`) | Editorial media (`demo.gif` 102 KB, `demo.mp4` 25.17s, 2 SVGs, `social-preview.png`) |
| v0.2 Contract | `v02-contract` | `Codex gpt-6.2-sol` (med) | v0.2 Wave 1 (serial) | 0 | PASS (`43d5098`) | Locked `.project/V02_CONTRACT.md` & observed baseline evidence |
| v0.2 Codemap | `T08` | `TIER_BUILD` (`Codex gpt-6.2-sol` med) | v0.2 Wave 2 (serial) | Escalated (3rd failure -> mature parsers) | PASS (`a23724e`) | Switched from hand-rolled parsing to `syn`, `ruff`, `oxc`, `gosyn` |
| v0.2 Process | `T09-process` | `TIER_BUILD` (`Codex gpt-6.2-sol` med) | v0.2 Wave 3 (sub-wave) | 1 Unix ownership repair | PASS | Non-execing anchor child + Job Objects; 10 `process_supervision` tests |
| v0.2 Routing | `T09` | `TIER_BUILD` (`Codex gpt-6.2-sol` med) | v0.2 Wave 3 (sub-wave) | Escalated (3rd failure -> `markdown` 1.0.0) | PASS | Switched from hand-rolled H1 parser to CommonMark `markdown` 1.0.0 |
| v0.2 Scout | `T09-scout` | `TIER_BUILD` (`Codex gpt-6.2-sol` med) | v0.2 Wave 3 (sub-wave) | 0 | PASS | Read-only committed snapshot + 4 `scout_publication` tests |
| v0.2 Dispatch | `T10` | `TIER_BUILD` | v0.2 Wave 4 (serial) | 1 profile optimization | PASS (`b4691ca`) | 116 tests, `lto="fat"` + `opt-level="z"` + `panic="abort"` -> 4,214,784 B |
| v0.2 Merge | `T11` | `TIER_BUILD` | v0.2 Wave 4 (serial) | 0 | PASS (`fcfdfa6`) | `merge` + `doctor --fix`, 121 tests, 4,328,960 B (`4.13 MiB`) |
| v0.2 CI/Pkg | `T12` | Parallel CI/release track | v0.2 Wave 5 (2-way) | In progress | Pending | `.github/workflows/**`, `dist-workspace.toml`, `npm/`, `scripts/dogfood.py` |
| v0.2 Launch | `T13` | `TIER_BUILD` (`Hydrogen` med) | v0.2 Wave 5 (2-way) | 1 Strike-1 fix | Active | `dispatch-demo.{gif,mp4}`, `README.md`, `launch/`, `COS_BENCHMARK_REPORT.md` |

---

## 2. Context Hygiene & Routing Breakdown

- **Targeted `--spec-file` Discipline:** Every worker received only its `.project/tasks/TXX.md` spec and explicit `scope_files` rather than bulk directory dumps, preventing cross-task drift.
- **Tiered Model Routing & Quota Handover:**
  - **v0.1:** `TIER_CORE` (`Hydrogen` high) handled `T01` and `T05`; `TIER_BUILD` (`Hydrogen` medium) handled `T02`–`T04`, `T06`, `T07`; `TIER_RECON` (`pi / deepseek-flash`) ran live cheating sandbox trials; cold-start `TIER_AUDIT`/`TIER_VERIFY` (`Neon` high/medium) audited security and Gate B readiness.
  - **v0.2 Override & Handover:** At Gate B, the user overrode v0.2 milestone routing to **Codex `gpt-6.2-sol` (medium)** for `v02-contract`, `T08`, `T09-process`, `T09`, and `T09-scout`. After Codex quota exhaustion during v0.2 execution, orchestration handed over cleanly to **CoS `Hydrogen` (`gemini-4-hydrogen`)** for build tasks (`T13`) paired with **`Neon` Medium / High** audit overrides (`TIER_VERIFY` / `TIER_AUDIT`) without losing contract continuity.

---

## 3. Verification, Per-Verifier Defect Tally & Self-Heal Rates

### Outcome Rates (14 Completed & Integrated Units: `T01`–`T07`, `v02-contract`, `T08`, `T09-process`, `T09`, `T09-scout`, `T10`, `T11`)
*(Excludes `T12` [parallel/pending] and `T13` [active Strike-1].)*

- **First-Pass Clean Rate:** **9 / 14 (64.3%)** — `T01`, `T02`, `T03`, `T04`, `T06`, `T07`, `v02-contract`, `T09-scout`, `T11`.
- **1-Retry / Bounded Self-Heal Recovery Rate:** **3 / 14 (21.4%)** — `T05` (gate + audit fix), `T09-process` (Unix group ownership repair), `T10` (release profile binary size fix).
- **Escalation Rate (3rd Independent Failure -> Owner Intervention):** **2 / 14 (14.3%)** — `T08` (mature AST parsers) and `T09` (CommonMark `markdown` 1.0.0).

### Per-Verifier Defect Tally

| Verifier / Gate | Target | Defects Caught | Resolution |
| :--- | :--- | ---: | :--- |
| `T05` Cold-Start `TIER_AUDIT` (`Neon` high) | `T05` | 2 | Caught `git mv` / `git rm` test-evasion bypasses via `/interrogate`; fixed before `5a2c33f` |
| `T06+T07` Combined `TIER_VERIFY` (`Neon` med) | `T06`, `T07` | 0 | Passed after 1 rebase SHA pin |
| `T08` Independent Verification | `T08` | 3 | Hand-rolled AST extraction failed 3 rounds; owner escalated to `syn`, `ruff`, `oxc`, `gosyn` |
| `T09` Independent Verification | `T09` | 3 | Hand-rolled H1 parser failed 3 rounds (4 replay mismatches); owner escalated to `markdown` 1.0.0 |
| `T09-process` Review & Cross-Platform Check | `T09-process` | 1 | Unix PID-reuse/reaper race; repaired with non-execing anchor child (`musl` + `aarch64-apple-darwin` check) |
| `T10` Pre-Merge Release Footprint Check | `T10` | 1 | Binary reached `6.01 MiB` (`> 5 MiB`); resolved via `lto="fat"`, `opt-level="z"`, `panic="abort"` (`4.02 MiB` in `T10`, `4.13 MiB` at `fcfdfa6`) |
| `T13` Independent `TIER_VERIFY` (`Codex` med) | `T13` (`245d00e`) | 6 | Broken CI badge link, `[link]` placeholder, hardcoded demo lines, missing GIF `ffprobe` check, dry-run missing `codex-std`, unreconciled report counts -> fixed in `T13` Strike-1 |

### Host Latency Measurement (`fcfdfa65bac9`)
Running `python scripts/bench_gate.py --strict-wall` on this host (Windows 11, Git `2.55.0.windows.5`, `rustc 1.100.1`) recorded:
- Binary cold-start median (`bitelock --version`, 10 runs): **`5.04 ms`** (passes `< 20 ms`).
- Single `git diff --cached` spawn median: **`27.843 ms`** (MSYS2 `git.exe` process-creation time on this host).
- Staged-gate wall median (`bitelock gate --staged`, 10 runs): **`38.416 ms`** (`[39.15, 38.409, 38.256, 37.983, 38.241, 39.458, 37.349, 38.424, 89.83, 42.573]`), failing `--strict-wall` on this Windows host because the `git.exe` spawn alone exceeds `20 ms`.

---

## 4. Honest Friction Log & PED v3.1 Harness Upgrades

### Observed Friction
1. **Lockfile Line Inflation (`T01`):** `git_gate.py` counted auto-generated `Cargo.lock` lines toward `max_lines_changed`, triggering `MAX_LINES_EXCEEDED` on greenfield crate initialization.
2. **Windows `PATH`, `core.autocrlf`, & `__pycache__` Leaks (`T01`, `T13`):** Inherited daemon `PATH` missed newly installed `~/.cargo/bin`, `core.autocrlf` caused byte mismatches against committed policy files in temp sandboxes, and `python -m unittest` generated untracked `__pycache__/*.pyc` files that tripped `dispatch`'s strict clean-worktree check.
3. **Windows MSYS2 `git.exe` Spawn Floor vs. 20 ms Strict-Wall Bar:** On this Windows host, `bitelock` cold-start was `4.386–5.04 ms`, while a single `git.exe` spawn took `22.993–27.843 ms`, causing end-to-end `bitelock gate --staged` wall median (`35.395–38.416 ms`) to fail `--strict-wall` while keeping system `git` (C-toolchain-free, no `git2`).

### 3 Concrete Rule Demotions & Harness Upgrades for PED v3.1
1. **Exclude Lockfiles from `max_lines_changed`:** Update `git_gate.py` / `RISK_POLICY.json` to exclude `Cargo.lock`, `package-lock.json`, and `uv.lock` from line-count caps while retaining `custom_diff_rules` security audits on them.
2. **Standardize Windows Sandbox Hygiene in `run_check.py`:** Resolve executables via `shutil.which(..., path=env["PATH"])`, enforce `git config core.autocrlf false` in disposable test repos, and pass `-B` / ignore `__pycache__/` when running Python checks under strict worktree verification.
3. **Split Latency Gates by Measured Component:** Keep `bitelock_cold_start_median_ms < 10 ms` as a cross-platform binary gate, and enforce `wall_median_ms < 20 ms` (`--strict-wall`) on platforms/CI runners without MSYS2 `git.exe` spawn overhead.
