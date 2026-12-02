# CoS Architecture Benchmark Report (PED v3.1 Live Stress-Test)

> Local delivery and verification records for the `bitelock` v0.1 and v0.2 build through `main` at `fcfdfa65bac9`.

## 1. Orchestration & Parallelism Telemetry

- **13 Git-integrated tasks at the benchmark cutoff.** The table follows `git log --first-parent --merges --reverse --format='%h %s' fcfdfa65bac9`, the pinned `main` baseline for T13. The seven v0.1 tasks are `T01`–`T07`. The six v0.2 tasks are `T09-process`, `T09`, `T09-scout`, `T08`, `T10`, and `T11`.
- **Three v0.2 planning and profiling checkpoints.** `v02-recon`, `v02-contract`, and `v02-perf` have local control-plane records and no task merges on `main`. Their `03_EVIDENCE/active/<checkpoint>/meta.json` records pin `43d5098` as the base. It is an asset commit. `.project/V02_CONTRACT.md` is a local contract in the dedicated worktree and is absent from that commit's tree.
- **Two Gate C tasks were in flight at the cutoff.** `T12` owns CI and release packaging. `T13` owns launch, README, dispatch media, and benchmark reporting. Both are outside the 13-task cohort. During T13 rescue, `git log --first-parent --merges --format='%h %s' main` showed a later T12 merge (`e031aed`), bringing the observed Git-integrated count to 14. T13 remains in flight.
- **Stages and concurrency.** `02_PROGRESS.md` records four v0.1 stages and two parallel build groups, with three tasks in Stage 2 and two in Stage 4. Archived v0.2 metadata shows that `T08` was created before `v02-contract`, and `T09` and `T09-process` were created before `T08` merged. Those timestamps establish overlapping worktree lifetimes. Exact worker runtime overlap and total executed waves are **Not recorded in repository artifacts**.
- **Worker count.** Stage 4 records five ephemeral workers in `02_PROGRESS.md` (two build, two live recon, one combined independent verifier). The rebase re-pin is part of that verification. The full worker total outside Stage 4 is **Not recorded in repository artifacts**.
- **Merge conflicts.** `02_PROGRESS.md` records zero conflicts for Stage 2 (`T02`, `T03`, `T04`). Counts for other merges are **Not recorded in repository artifacts**.

| Stage | Task | Merge on `main` | Recorded outcome | Evidence |
| --- | --- | --- | --- | --- |
| v0.1 Stage 1 | `T01` | `6b6ee8a` | First-Pass | Pre-acceptance PED line-cap and Cargo executable-lookup fixes `430f9c0` and `de064dd`; archived candidate `06358a8` passed on the repaired baseline. |
| v0.1 Stage 2 | `T03` | `2c29f98` | First-Pass | Eval and promote; final gate archived for `3a3b66f`. |
| v0.1 Stage 2 | `T04` | `5becb8b` | First-Pass | Adapters and doctor; final gate archived for `31c7ab0`. |
| v0.1 Stage 2 | `T02` | `b8daacb` | First-Pass | Gate and runner; final gate archived for `b99a6d8`. |
| v0.1 Stage 3 | `T05` | `5a2c33f` | 1-Retry | Strike 1 audit found two defects; Strike 2 verified both fixes on `55153a6`. |
| v0.1 Stage 4 | `T06` | `738bc63` | First-Pass | 12/12 synthetic catches, 0/12 clean false positives and two live captures. Combined Strike 1 verdict passed. |
| v0.1 Stage 4 | `T07` | `5e97d98` | First-Pass | Editorial media and graphics. Combined Strike 1 verdict passed. |
| v0.2 Process | `T09-process` | `c34f2b4` | 1-Retry | One failed independent review on `bbbf1fe`; non-execing anchor child repaired Unix process-group ownership. |
| v0.2 Routing | `T09` | `f630c67` | Escalation | Three archived failed reviews; accepted with CommonMark `markdown` 1.0.0 at `515c087`. |
| v0.2 Scout | `T09-scout` | `eb95288` | First-Pass | Read-only committed snapshot; Strike 1 pass re-pinned after a clean rebase. |
| v0.2 Codemap | `T08` | `a23724e` | Escalation | Three archived failed reviews; accepted with `syn`, `ruff`, `oxc`, and `gosyn` at `6ea7ae5`. |
| v0.2 Dispatch | `T10` | `b4691ca` | First-Pass | Release profile tuned in submitted commit `175262e`; Strike 1 passed. An earlier failed candidate receipt is **Not recorded in repository artifacts**. |
| v0.2 Merge | `T11` | `fcfdfa6` | First-Pass | Merge and doctor recovery; Strike 1 passed and `tasks/T11.md` records 121 successful tests. |

Task scopes come from `.project/tasks/T*.md`. Candidate gate reports, verification verdicts, and worktree metadata are under `.project/03_EVIDENCE/archive/` in the local control-plane checkout.

## 2. Context Hygiene & Routing Breakdown

- Task specs declare `scope_files`. The archived T08 and T09 acceptance verdicts verify the integrated diffs against task scope. Project-wide use of `--spec-file` and the context each worker received are **Not recorded in repository artifacts**.
- `02_PROGRESS.md` assigns v0.1 `TIER_CORE` to `T01` and `T05`, and `TIER_BUILD` to the Stage 2 and Stage 4 builds. The archived T05 verdicts document its cold-start audit and re-verification. Stage 4 names Hydrogen medium for build, `pi / deepseek-flash` for live recon, and Neon medium for independent verification.
- The local v0.2 contract records the owner's Codex `gpt-6.2-sol` medium routing override. The archived T08 and T09 acceptance verdicts record the later Neon medium verification override. The quota exhaustion timestamp and complete handover history are **Not recorded in repository artifacts**.

## 3. Verification, Defects & Recovery Rates

### Outcome rates for the 13 merged tasks

The counted window covers submitted task candidates reviewed for integration. A retry is a revised task candidate following a documented failed acceptance verdict or failed acceptance gate. Multiple findings in one failed round count as one round. Candidate code iterations before acceptance, repairs to the control-plane baseline, and SHA re-pins without a new implementation fix are outside that window. These rates describe the documented record. The archives contain final gate receipts for all 13 tasks and have incomplete earlier-attempt coverage.

| Outcome | Operational definition | Rate | Tasks |
| --- | --- | --- | --- |
| First-Pass | Accepted with no recorded failed candidate requiring a task revision. For `T01`, the earlier PED cap and executable-lookup problems affected the control-plane baseline. For `T10`, the final profile is in the submitted commit and the archived first independent verdict passed. | **9/13 (69.2%)** | `T01`, `T02`, `T03`, `T04`, `T06`, `T07`, `T09-scout`, `T10`, `T11` |
| 1-Retry | A task fix after one documented failed round passed re-verification without an escalation. The pre-acceptance gate self-heal mentioned in the Stage 3 running log has no separate failed T05 acceptance candidate in the archive. | **2/13 (15.4%)** | `T05` (Strike 1 to Strike 2), `T09-process` (Strike 1 Unix ownership fix) |
| Escalation | A recorded change of implementation strategy after unresolved failed rounds, followed by acceptance. Each parser task has three archived failed independent reviews and an accepted mature-parser candidate. | **2/13 (15.4%)** | `T08`, `T09` |

### Per-source defect breakdown

Each row reports the evidence unit shown. Failed runs, findings, replay mismatches, and intentionally seeded traps use different units. The two T05 findings are attributed to adversarial checks, where they were first observed.

| Source | Verified record | Evidence and limits |
| --- | --- | --- |
| `cargo test` | **13/13** final archived gate test commands exited 0. The failed T05 Strike 1 audit also recorded zero failing tests (50 unit and 8 adversarial integration tests passed). | Each merged task's `gate_cargo_test.json`; `T05_strike1_FAIL_VERDICT.md`. Total defects exposed by failing Cargo tests during development are **Not recorded in repository artifacts**. |
| Adversarial checks | **2** T05 audit findings involving protected renames and assertion deletion. T06 caught **12/12** intentional synthetic traps with **0/12** clean false positives and captured **2** live trials. | `T05_strike1_FAIL_VERDICT.md` and `20261201_075314_55153a6_T05/VERDICT.md`; `02_PROGRESS.md` and `../benchmarks/cheating-suite/RESULTS.md`. The T06 catch rate measures fixtures. A full historical adversarial defect count is **Not recorded in repository artifacts**. |
| PED `git_gate` | **1** logged T01 `MAX_LINES_EXCEEDED` cap rejection and **1** Cargo executable-lookup setup issue. | The Stage 1 running log in `D:/oss/bitelock/.project/COS_BENCHMARK_REPORT.md`, `430f9c0`, `de064dd`, and `20261201_065920_06358a8_T01/gate_summary.json`. The accepted diff was 1,774 lines including `Cargo.lock`. The full count of failed gate invocations is **Not recorded in repository artifacts**. |
| Proof-of-Bite / independent verification | **1** blocking Unix ownership finding for T09-process. **3** failed T08 reviews (the third enumerates **6** findings). **3** failed T09 reviews (the last reproduced **4 of 57** behavior mismatches). T06 and T07 passed their combined first review with **0** blocking findings. T10's first independent review also reports **0** defects and confirms 4,214,784 B under the 5 MiB cap. | `T09-process_bbbf1fe_review/VERDICT.md`; `T08_f1146a7_review/VERDICT.md`, `T08_af50e0e_review/VERDICT.md`, `superseded_T08/VERDICT_prev.md`; `T09_c018c120_review/VERDICT.md`, `T09_b6e6dffc_review/VERDICT.md`, `T09_5508b723_review/VERDICT.md`; the dated T06, T07 and T10 verdicts. Deduplicated historical defect totals across reviews are **Not recorded in repository artifacts**. |

### Host latency measurement

On the specific Windows host used for this check (Git `2.55.0.windows.5`, `rustc 1.100.1`), `python -B scripts/bench_gate.py --strict-wall` at T13 candidate `1136302` measured the following 10-run medians using the release source inherited from `fcfdfa65bac9`:

| Metric | Observed median |
| --- | ---: |
| `bitelock --version` cold start | 4.363 ms |
| Standalone `git diff --cached --unified=0 --no-color` | 21.117 ms |
| End-to-end `bitelock gate --staged` | 30.974 ms |

The recorded binary size was 4,328,960 B. The staged wall median exceeded the 20 ms strict threshold on that run, as did the standalone Git command median. The evidence receipts are `.project/03_EVIDENCE/active/T13/recheck_1136302_strict_wall.json` and `verify_codex_environment.json` in the control-plane checkout.

## 4. Observed Friction & PED v3.1 Harness Upgrades

1. **Lockfile line inflation.** T01's generated `Cargo.lock` contributed to the line-cap rejection. Exclude generated lockfiles from `max_lines_changed` while continuing to apply the configured diff security rules to them.
2. **Windows sandbox setup.** T01's inherited `PATH` needed a Cargo lookup fix. Disposable demo repositories can disable `core.autocrlf` to preserve expected fixture bytes. Use `shutil.which(..., path=env["PATH"])` for configured executables and run Python with `-B` where a gate requires a clean worktree.
3. **Separate latency measurements.** Record binary cold-start, standalone Git and end-to-end staged-gate timing with the host and tool versions. Keep the strict-wall result visible when a host misses the threshold, and require measurements on each acceptance runner before proposing any change to the threshold.
