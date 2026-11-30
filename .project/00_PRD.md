# bitelock — Product Requirements Document (v0.1)

## Goal
Ship **`bitelock` v0.1**, a single-binary, zero-network, C-toolchain-free Rust CLI that catches coding agents cheating before `git commit` (*"Zero-trust Rust verification gates for coding agents. No Proof-of-Bite, no `git commit`."*).

## Global Locked Bindings
- Repo & Binary: `bitelock` (`D:\oss\bitelock`)
- Disposable Sandbox: `D:\oss\bitelock-sandbox`
- Config Dir: `.bitelock/`
- Managed Block Markers: `<!-- BEGIN BITELOCK -->` ... `<!-- END BITELOCK -->`
- Human Policy Bypass Env Var: `BITELOCK_ALLOW_POLICY_EDIT=1`
- Exit Codes: `0` pass, `1` gate/eval block, `2` config/runtime error

## v0.1 Scope (6 Commands — 4 Phased Stages)
1. `bitelock init [--agents claude,codex,pi,antigravity,cursor|all] [--dry-run] [--allow-non-git]`
2. `bitelock gate [--staged|--working] [--format text|json]` (5 hard checks)
3. `bitelock check [--format text|json]` (run checks + mint SHA-256 `.project/.verified_receipt.json`)
4. `bitelock eval [--target <path>] [--format text|json]` (0-LLM SPEC + `[PROOF-OF-BITE]` check)
5. `bitelock promote --id <ID> --glob <GLOB> --regex <REGEX> --reason <TXT> --fix-hint <TXT>`
6. `bitelock doctor [--fix]`

## Non-Negotiable Bars (v0.1 Gate B)
- Stripped release binary `< 5 MB`; cold-start `bitelock gate --staged` median `< 20 ms` (10 runs).
- Zero network crates (`reqwest`, `hyper`, `tokio`, `ureq`, `rustls`, `openssl`) in `Cargo.lock`.
- 100% pass on 7 adversarial gate vectors in ephemeral `tempfile` git sandboxes.
- Dogfooding: repo runs its own compiled `bitelock check` + `bitelock eval` cleanly.
- 12-trap synthetic cheating benchmark (`100%` catch, `0%` false positive) + scripted `assets/` media.
