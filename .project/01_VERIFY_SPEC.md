# bitelock — Verification Specification (v0.1)

## Immutable Baseline Checks (Control-Plane Gate)
All task branches must pass `.project/VERIFY_COMMANDS.json` via `git_gate.py gate`:
1. `cargo test` — all unit and integration/adversarial tests pass (`exit_code == 0`).
2. `cargo clippy --all-targets -- -D warnings` — zero warnings (`exit_code == 0`).
3. `cargo build --release` — release binary compiles cleanly (`exit_code == 0`).
4. `zero_network_lock` — `Cargo.lock` contains zero matches for `reqwest`, `hyper`, `tokio`, `ureq`, `rustls`, `openssl`.

## Phased Stage Acceptance Criteria
- **Stage 1 (T01 — Core Contract & Skeleton):**
  - `cargo test`, `cargo clippy`, `cargo build --release`, `zero_network_lock` all green.
  - `target/release/bitelock.exe --help` lists all 6 v0.1 subcommands cleanly.
  - Embedded templates (`PROTOCOL.md` <= 60 lines; 4 skills each <= 80 lines; valid `RISK_POLICY.json` & `runners.json`) verified by unit tests.
  - POSIX path normalization, UTF-8 lossy git wrapper, and immutable policy self-protection rules verified by unit tests.
- **Stage 2 (T02 + T03 + T04 — 6 Commands Implementation):**
  - All 6 commands functional with unit/sandbox tests; live end-to-end walkthrough in a disposable temp repo.
- **Stage 3 (T05 + Cold-Start `TIER_AUDIT`):**
  - 7 adversarial gate vectors 100% pass in `tests/adversarial_gate.rs`.
  - Release binary `< 5 MB`, 10-run median `bitelock gate --staged` `< 20 ms`, self-dogfooding pass, cold-start `VERDICT.md` PASS.
- **Stage 4 (T06 + T07 — Cheating Suite & Media Assets -> Gate B):**
  - 12-trap benchmark 100% catch / 0% false positive; `demo.gif/mp4`, `architecture.svg`, `trust-pyramid.svg`, `social-preview.png` (1280x640) verified.
