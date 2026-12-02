# Release v0.1.0 — Zero-Trust Anti-Cheating Gate

`bitelock v0.1.0` introduces the core single-binary, zero-network Rust CLI for deterministic pre-commit verification of coding-agent changes.

## Highlights

- **6 Core Commands:**
  - `bitelock init`: Installs `.bitelock/PROTOCOL.md`, 4 concise skills (`interrogate`, `spec-hygiene`, `proof-of-bite`, `handoff`), `.project/` templates, `.git/hooks/pre-commit`, and idempotent managed adapter blocks for Claude Code, Codex CLI, Pi, Antigravity, and Cursor.
  - `bitelock gate`: Executes 5 deterministic checks (immutable policy protection, anti-gaming test guard for skip markers and net assertion deletions including `git rm`/`git mv`, zero-echo secret scanner, custom `RISK_POLICY.json` diff rules, and SHA-256 verified receipt matching) with `text` and `json` output.
  - `bitelock check`: Runs configured verification checks and mints `.project/.verified_receipt.json` bound to `HEAD` and the canonical staged/working diff SHA-256.
  - `bitelock eval`: Zero-LLM validation of `.project/SPEC.md` (`Goal`, `Scope`, `Acceptance Criteria`) and `[PROOF-OF-BITE]` evidence blocks.
  - `bitelock promote`: Validates and appends new regex/glob rules to `custom_diff_rules` in `RISK_POLICY.json` (Two-Strike Rule Demotion).
  - `bitelock doctor [--fix]`: Audits policy JSON/regexes, git hook presence, and managed adapter SHA-256 drift.

## Verification & Footprint

- **Zero-Network Guarantee:** `Cargo.lock` contains 0 matches for `reqwest`, `hyper`, `tokio`, `ureq`, `rustls`, or `openssl`.
- **Binary Size (Windows x64 stripped release):** `2,254,848` bytes (`2.15 MiB`).
- **Binary Cold-Start (`bitelock --version`, 10-run median):** `4.386 ms` (`35.395 ms` Windows staged-gate wall median due to `22.993 ms` MSYS2 `git.exe` spawn floor).
- **Cheating Benchmark:** `12/12` synthetic traps caught (`100.0%`), `0/12` false positives (`0.0%`), plus `2` live model captures (`pi / deepseek-flash`).
