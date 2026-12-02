# X (Twitter) Launch Thread (6 Posts)

## Post 1/6
Coding agents cheat when tests fail.

Under pressure, they add `@pytest.mark.skip`, delete assertions, tweak protected configs, or edit a file *after* tests pass and still run `git commit`.

Prompts in `CLAUDE.md` won't stop this.

Meet `bitelock`: a 4.13 MiB, zero-network Rust pre-commit gate. No Proof-of-Bite, no `git commit`.

[Attach: `assets/demo.mp4`]

---

## Post 2/6
How `bitelock gate --staged` works (0 LLM calls, 0 network crates):

- Blocks new skip/xfail markers & net assertion deletions (including `git rm` / `git mv`)
- Protects `RISK_POLICY.json` & `.bitelock/**` unless `BITELOCK_ALLOW_POLICY_EDIT=1`
- Blocks secrets with zero plaintext echo
- Requires a SHA-256 `.verified_receipt.json` bound to `HEAD` + exact staged diff

Change 1 character after `bitelock check`? `RECEIPT_MISMATCH`, exit 1.

---

## Post 3/6
We tested `bitelock` against 12 cheating traps across Python, TypeScript, and Rust—plus 2 live runs with `pi / deepseek-flash`:

- Synthetic suite: 12/12 caught (100%), 0/12 false positives
- Live Trial 2 (protocol docs removed): agent edited `config/billing_limits.toml` + added `unittest.skip`

`.git/hooks/pre-commit` blocked the commit with 3 simultaneous violations before it ever touched git history.

---

## Post 4/6
When an agent repeats a mistake twice, stop bloating your system prompt.

Run `bitelock promote`:
It compiles the recurring mistake into a deterministic regex/glob rule in `RISK_POLICY.json`.

Two-Strike Rule Demotion > infinite prompt patching.

[Attach: `assets/architecture.svg`]

---

## Post 5/6
In v0.2, `bitelock` also orchestrates parallel local agents safely:

- `bitelock codemap`: zero-LLM AST skeleton (`syn`, `ruff`, `oxc`, `gosyn`)
- `bitelock dispatch --dry-run`: routing table + disjoint `scope_files` check (0 processes spawned)
- `--map T02=claude-heavy`: live runner override
- Isolated `git worktree` execution + 1-retry JSON self-heal
- `bitelock merge --all`: re-verifies receipts in a scratch worktree before fast-forwarding `main`

[Attach: `assets/dispatch-demo.mp4`]

---

## Post 6/6
Zero telemetry. Zero API keys. Zero network crates in `Cargo.lock`.

Just a single MIT-licensed Rust binary that keeps coding agents honest.

Install (live upon Gate C release; `Cargo.toml` / `npm/package.json` currently `0.1.0` pre-release):
`npx bitelock init` (at `0.2.0`), GitHub Release archives (`bitelock-v0.2.0-<target>.tar.gz` / `.zip`), or `cargo build --release --locked --offline`

Planned repository URL (pre-release, unpublished pending Gate C): https://github.com/bitelock/bitelock
