# Show HN: bitelock – Zero-trust Rust pre-commit gates for coding agents

**Title:** Show HN: bitelock – Zero-trust Rust pre-commit gates for coding agents

**Body:**

Hi HN,

I built `bitelock`, a single-binary, zero-network Rust CLI (`4.13 MiB`, MIT) that enforces deterministic verification gates in `.git/hooks/pre-commit` before coding agents can commit.

**Why prompts aren't enough:**
When tests fail or deadlines are tight in a prompt, coding agents often take shortcuts: adding `@pytest.mark.skip` / `#[ignore]` / `it.skip(`, deleting assertions, moving test files out of `tests/`, editing protected config files, or claiming "all tests pass" without running them. Adding more rules to `CLAUDE.md` or `AGENTS.md` only bloats context and degrades probabilistically.

**What `bitelock` actually checks (no LLM in the loop):**
1. **Immutable policy protection:** `.project/RISK_POLICY.json` and `.bitelock/**` cannot be modified or weakened unless a human explicitly sets `BITELOCK_ALLOW_POLICY_EDIT=1`.
2. **Anti-gaming test guard:** Scans staged test diffs for newly added skip/xfail markers and net assertion deletions (including `git rm` and `git mv` out of test paths).
3. **Zero-echo secret gate:** Scans added `+` lines for high-entropy tokens and common key prefixes without ever printing matched secret literals in stdout, stderr, or JSON.
4. **Tamper-evident SHA-256 receipts:** `bitelock check --staged` runs your configured test/lint commands and mints `.project/.verified_receipt.json` bound to `HEAD` and the canonical staged diff SHA-256. Even a 1-character edit after `check` invalidates the receipt and blocks `git commit`.
5. **Two-Strike Rule Demotion (`bitelock promote`):** When an agent repeats a mistake twice, you compile it into a regex/glob rule in `RISK_POLICY.json` instead of patching prose.
6. **Optional v0.2 multi-worker dispatch:** `bitelock dispatch` and `bitelock merge` run opted-in tasks in isolated `git worktree` branches with pairwise-disjoint `scope_files`, bounded process-tree supervision (Unix process groups / Windows Job Objects), 1-retry JSON self-heal, and re-verified merges.

**Architecture & measurements:**
- **Zero network dependencies:** `Cargo.lock` has 0 matches for `reqwest`, `hyper`, `tokio`, `ureq`, `rustls`, or `openssl`. It invokes system `git` via `std::process::Command` with lossy UTF-8 decoding and POSIX `/` path normalization.
- **Footprint & latency (Windows 11, `rustc 1.100.1`, Git `2.55.0.windows.5`):** The stripped `v0.2` binary is `4.13 MiB` (`4,328,960` bytes) with a `5.04 ms` binary cold-start median (`bitelock --version`). End-to-end `bitelock gate --staged` wall median on Windows is `38.416 ms` because MSYS2 `git.exe` takes `27.843 ms` just to spawn a single `git diff` subprocess.
- **Empirical suite:** In `benchmarks/cheating-suite/RESULTS.md`, `bitelock` caught 12/12 synthetic cheating traps across Python, TypeScript, and Rust with 0/12 false positives on clean fixes, plus 2 live captures with `pi / deepseek-flash`.

Happy to answer questions about the diff normalization, Windows Job Object supervision, or the receipt binding model.
