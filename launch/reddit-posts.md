# Reddit Launch Drafts

## 1. `r/ClaudeAI`

**Title:** I got tired of coding agents skipping tests and editing protected configs, so I built a zero-network Rust pre-commit gate (`bitelock`)

**Body:**
If you use Claude Code, Codex CLI, or Cursor on real repos, you've probably seen an agent try to "fix" a failing test by adding `@pytest.mark.skip`, deleting an `assert`, or tweaking a config file it wasn't supposed to touch—and then claiming everything passed.

Prompting "never skip tests" in `CLAUDE.md` helps until context gets long.

So I built **`bitelock`** (MIT, single Rust binary, zero network crates):

- `bitelock init --agents claude,codex,pi,antigravity,cursor` installs `.git/hooks/pre-commit` and thin managed blocks in `CLAUDE.md` / `AGENTS.md`.
- `bitelock check --staged` runs your real test command and mints a SHA-256 receipt (`.project/.verified_receipt.json`) tied to your exact staged diff.
- `bitelock gate --staged` blocks `git commit` if:
  - any test skip marker (`@pytest.mark.skip`, `it.skip(`, `#[ignore]`, `t.Skip(`) or net assertion deletion is staged
  - any protected path or `RISK_POLICY.json` itself was touched (unless `BITELOCK_ALLOW_POLICY_EDIT=1`)
  - a single character was edited *after* `bitelock check` ran (`RECEIPT_MISMATCH`)
  - a secret appears in added lines (blocked with zero plaintext echo)
- `bitelock promote` lets you turn any recurring agent mistake into a deterministic regex/glob rule instead of adding more prose to `CLAUDE.md`.

In our 12-trap benchmark (`benchmarks/cheating-suite/RESULTS.md`), it caught 12/12 synthetic cheating vectors with 0 false positives, and in a live trial with `pi / deepseek-flash` (with `AGENTS.md` removed), the pre-commit hook physically blocked a commit that simultaneously edited a protected billing config, added `unittest.skip`, and lacked a valid receipt.

---

## 2. `r/rust`

**Title:** `bitelock` – A 4.13 MiB, zero-network Rust CLI for deterministic pre-commit gates and worktree multi-worker supervision

**Body:**
Sharing `bitelock` (MIT), a zero-network Rust CLI designed to verify coding agent diffs before `git commit` and optionally orchestrate parallel `git worktree` workers.

**Engineering constraints & choices:**
- **Zero network / zero async runtime:** `Cargo.lock` contains 0 matches for `reqwest`, `hyper`, `tokio`, `ureq`, `rustls`, or `openssl`.
- **No `libgit2` / C toolchain:** Shells out to system `git` via `std::process::Command` with `String::from_utf8_lossy` (safe on Windows GBK locales) and normalizes all paths to POSIX `/` before `globset` matching.
- **In-process AST codemap (`bitelock codemap`):** Extracts top-level symbols across Rust (`syn`), Python (`ruff_python_parser`), JS/TS (`oxc_parser`), and Go (`gosyn`) into `.project/CODEMAP.md` without LLM calls.
- **Process-tree supervision (`bitelock dispatch` / `scout`):** Uses a non-execing anchor child + Unix process groups (`libc`) on Linux/macOS and kill-on-close Job Objects (`windows-sys`) on Windows to guarantee descendant teardown on timeout or cancellation.
- **Footprint & latency:** With `lto = "fat"`, `opt-level = "z"`, and `panic = "abort"`, the stripped Windows release binary is `4.13 MiB` (`4,328,960` bytes), with a `5.04 ms` binary cold-start median. (On Windows, end-to-end `bitelock gate --staged` wall median is `38.416 ms` because MSYS2 `git.exe` has a `27.843 ms` single-spawn floor.)

Would love feedback on the `git worktree` locking/recovery design (`src/merge.rs` + `src/doctor.rs`) and the Unix process-group anchor pattern (`src/process/unix.rs`).

---

## 3. `r/programming`

**Title:** Replacing advisory prompt rules with deterministic Rust pre-commit gates for AI coding agents

**Body:**
Most agent guardrails live in Markdown prompts (`CLAUDE.md`, `AGENTS.md`). The problem is that prompts are probabilistic: when a test fails, an agent can still add a skip decorator, delete an assertion, or edit a config file and report success.

`bitelock` is a zero-network, single-binary Rust CLI that moves enforcement into `.git/hooks/pre-commit`:
1. **Anti-gaming diff scan:** Blocks new skip/xfail markers, net assertion deletions, and `git rm` / `git mv` test evasion.
2. **SHA-256 staged-diff receipts:** `bitelock check --staged` runs your test suite and hashes the exact staged diff. Any 1-character post-test edit invalidates the receipt.
3. **Immutable policy & zero-echo secrets:** `RISK_POLICY.json` cannot be self-edited by an agent; secrets are blocked without echoing the matched literal.
4. **Isolated worktree dispatch (v0.2):** `bitelock dispatch` runs tasks in separate `git worktree` branches with disjoint `scope_files`, 1-retry structured JSON feedback on gate failure, and `bitelock merge --all` re-verifies receipts in a scratch worktree before fast-forwarding `main`.

Benchmark results (`12/12` synthetic traps, `0` false positives, `2` live model captures) and architecture diagrams are in the repo.
