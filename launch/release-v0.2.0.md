# Release v0.2.0 — Hybrid Worktree Multi-Worker Dispatch & Recovery

`bitelock v0.2.0` adds zero-LLM repository mapping, read-only scout snapshots, isolated `git worktree` multi-worker dispatch with bounded self-heal, and atomic receipt-verified merges—while preserving 100% of v0.1's zero-network, C-toolchain-free guarantees.

## What's New

- **`bitelock codemap [--max-kb 16]`:** Generates `.project/CODEMAP.md` in-process using pure-Rust syntax parsers (`syn` for Rust, `ruff_python_parser` for Python, `oxc_parser` for JS/TS, `gosyn` for Go) with deterministic ordering and byte-budget enforcement.
- **`bitelock scout <path>`:** Snapshots committed regular blobs into an isolated read-only directory (no Git metadata), runs the configured non-writable `scout` runner under process-tree supervision, verifies snapshot immutability, and atomically publishes `1–1023` UTF-8 bytes to `.project/BRIEF.md`.
- **`bitelock dispatch [--dry-run] [--worker <id>] [--map TXX=<id>]`:**
  - 3-tier hybrid runner resolution (`User CLI --map/--worker` > `user_locked` > `Orchestrator task frontmatter` > `default_worker` fallback) backed by an allowlisted `.bitelock/runners.json` with literal `args` arrays.
  - Zero-child, zero-write `--dry-run` routing transparency table and pairwise-disjoint `scope_files` conflict detection.
  - Concurrent `git worktree` execution under `RepoLock` and bounded process-tree supervision (Unix process-group anchors / Windows kill-on-close Job Objects).
  - Strict candidate verification (`eval` -> `check --staged` -> `gate --staged`) with 1-retry structured JSON `BITELOCK_FEEDBACK` self-heal and atomic v1 run-binding records.
- **`bitelock merge [--all | --task TXX]` & Enhanced `doctor --fix`:**
  - Strict preflight of candidate commits, receipts, scopes, and pinned policy digests.
  - Non-fast-forward `--no-commit` integration in a scratch worktree, combined `eval -> check --staged -> gate --staged` verification, atomic `--ff-only` publication, and verified worktree/ref cleanup.
  - `doctor --fix` reconciles interrupted publications and `CLEANUP_PENDING` records without touching unrelated Git worktrees.

## Verification & Footprint (`fcfdfa65bac9`)

- **Test Suite:** `121` offline tests passing (`84` unit, `11` `adversarial_gate`, `7` `dispatch_routing`, `5` `merge_lifecycle`, `10` `process_supervision`, `4` `scout_publication`), `0` clippy warnings (`-D warnings`).
- **Binary Size (Windows x64 stripped release):** `4,328,960` bytes (`4.13 MiB`, `< 5 MiB` bar) via `lto = "fat"`, `opt-level = "z"`, `panic = "abort"`.
- **Latency (Windows 11, Git `2.55.0.windows.5`):** `5.04 ms` binary cold-start median; `38.416 ms` staged-gate wall median (`27.843 ms` single `git diff` spawn floor on MSYS2 `git.exe`).
- **Zero-Network Audit:** `0` banned network crates in `Cargo.lock`.
