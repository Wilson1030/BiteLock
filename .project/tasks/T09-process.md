---
id: T09-process
title: Bounded local process supervision
dispatch: false
tier: TIER_BUILD
requested_mode: standard
agent: codex
model: gpt-6.2-sol
effort: medium
scope_files: [".project/tasks/T09-process.md", "Cargo.toml", "Cargo.lock", "src/process.rs", "src/process/unix.rs", "src/process/windows.rs", "tests/process_supervision.rs"]
---

# T09-process bounded local process supervision

Implement the private supervisor under the v0.2 Scout and child process lifecycle contract. The user override is Codex `gpt-6.2-sol` at medium effort for the worker and integrated verifier. CLI and runner wiring belong to downstream tasks.

- Start trusted local programs with literal native arguments, null stdin and caller-specified working directory and environment edits.
- Establish process ownership before user code runs. Check ordinary descendants on successful exit, timeout and cancellation. Use Linux/macOS process groups and Windows kill-on-close Job Objects.
- Preserve separate logs and bounded diagnostic tails, cap scout stdout at 1023 bytes, and report incomplete teardown separately from a settled attempt.
- Add a path-module integration suite with ordinary local subprocess fixtures. Standard-mode review must confirm that existing protected tests and policy are unchanged.
- Verify locked/offline tests and Clippy through PED `run_check.py`. Keep clean-commit JSON reports under the ignored active evidence directory and record any platform verification gaps.

## Integration

Call `process::run` with a resolved absolute executable, an absolute cwd, literal `OsString` arguments, caller-selected environment edits, and an `AtomicBool` cancellation flag. Use `Output::Scout` for exact bounded stdout and `Output::Logs` for two new files in the caller-owned log directory. Each diagnostic tail is at most 4096 bytes. A report with `Outcome::Exited` carries the native exit status. Other outcomes are failed attempts with confirmed tree inactivity. `Error::Setup` means launch failed safely. `Error::Cleanup` retains the report and live ownership state, which the caller can use to confirm inactivity before cleanup. The caller handles brief publication and attempt state transitions.

## Unix process group ownership and limits

The supervisor creates a separate, non-execing direct child to reserve the process group ID. The workload starts in that group. The supervisor moves the anchor out and stops it while retaining its wait status. The workload leader's exit can then be collected independently. Each group probe and signal checks that the exclusive waiter still owns the anchor using a non-consuming wait. The supervisor latches group inactivity before reaping the anchor. Pending cleanup can recheck a still-owned group, and loss of its anchor leaves cleanup unresolved.

The supervisor must be the exclusive waiter for its direct children. The host process must preserve a waitable `SIGCHLD` disposition, and other threads or signal handlers must avoid reaping unrelated children via broad waits. The OS reaper must collect orphaned descendants before a group containing them can be confirmed empty. A delayed reaper can leave cleanup pending after the five-second budget. Timing assumes responsive local log and filesystem I/O, and bounds are checked between synchronous calls.

## Proof of Bite

[PROOF-OF-BITE]
Claim: The private supervisor exercised real local Windows Job Objects and literal argv without changing existing tests or protected policy.
Command: Run `cargo test --locked --offline`, `cargo test --locked --offline --test process_supervision`, and `cargo clippy --locked --offline --all-targets -- -D warnings` via `D:/ProjectEngineering/_dept/_harnesses/run_check.py` in the task worktree. Use `tests.json`, `process-tests.json`, and `clippy.json` under `.project/03_EVIDENCE/active/T09-process` for clean-commit evidence.
Exit Code: 0 in the local Windows preflight executions.
Observed: A heartbeat from each supervised descendant stopped after deadline, cancellation, and early leader exit. An ordinary child that exited before its leader was compatible with success. A forced Job assignment error returned a setup error without a startup marker. A retained output writer triggered a bounded output error after the job had emptied. Scout byte boundaries, invalid text, literal arguments, full logs and bounded tails were exercised with local compiled mock programs. Both platform dependency versions were already in the lock and available offline.
Unverified: Linux and macOS runtime behavior and the wired product's release size. The registered Ubuntu WSL distro failed to start locally with `MountDisk/HCS/ERROR_PATH_NOT_FOUND`.

## Unix ownership repair verification

The focused regressions exercise the reservation after the real workload leader has been reaped, release after group inactivity, and loss of the exclusive waiter. They use ordinary local child processes and do not force PID reuse.

The clean-SHA repair receipts are under `.project/03_EVIDENCE/active/T09-process/repair`. Windows checks use locked offline tests, strict Clippy, and a release build. The Linux supervisor suite runs on the local Docker Desktop WSL2 Linux kernel with the musl toolchain. The `aarch64-apple-darwin` check compiles all targets from Windows. Strict Clippy for that cross-target also reports an existing `needless_bool` in `src/adapters.rs`. No macOS runner was available for runtime verification. The release build covers the current binary, with product wiring and the resulting release size reserved for downstream integration.
