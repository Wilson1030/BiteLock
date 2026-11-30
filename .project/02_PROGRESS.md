# bitelock — Progress & Evidence Log

## Current Stage
- **Completed:** Stage 1 (v0.1-A: Base Init & Core Contract `T01`, merged to `main` at `6b6ee8a`)
- **Paused Awaiting User Confirmation For:** Stage 2 (`T02` + `T03` + `T04`)
- **Orca Item:** #64 (done)

## Phased Plan (v0.1 = Stages 1–4 -> Gate B)
- [x] **Stage 1:** Base init (`git_gate.py init-repo`, `.project/`) + `T01` Core Contract & Skeleton (`TIER_CORE`) — merged `6b6ee8a`
- [ ] **Stage 2:** `T02` (`gate`/`runner`) + `T03` (`eval`/`promote`) + `T04` (`adapters`/`doctor`) in parallel (`TIER_BUILD`)
- [ ] **Stage 3:** `T05` Integration & Adversarial Suite (`TIER_CORE`) + Cold-Start `TIER_AUDIT` (`VERDICT.md`)
- [ ] **Stage 4:** `T06` Cheating Benchmark + `T07` Visual/Video Assets (`TIER_BUILD`) -> Gate B

## Changed Files
- Initialized `.gitignore`, `.project/RISK_POLICY.json`, `.project/VERIFY_COMMANDS.json`, `.project/00_PRD.md`, `.project/01_VERIFY_SPEC.md`, `.project/02_PROGRESS.md`, `.project/DECISIONS.md`, `.project/COS_BENCHMARK_REPORT.md`, `.project/tasks/T01.md`.
- `T01` (`06358a8`, merged `6b6ee8a`): `Cargo.toml`, `Cargo.lock`, `LICENSE`, `src/main.rs`, `src/cli.rs`, `src/policy.rs`, `src/git.rs`, `src/templates.rs`, `templates/PROTOCOL.md`, `templates/RISK_POLICY.json`, `templates/runners.json`, `templates/project/*`, `templates/skills/*`.

## Stage 1 Delivery Telemetry
- Workers: 1× `TIER_CORE` (`antigravity / gemini-4-hydrogen / high`, dispatch `ctx_e5f5c9607221`), 0 rework strikes.
- Control-plane gate (`git_gate.py gate --requested-mode fast`): `PASS` (`cargo_test`: 17 tests green, `cargo_clippy`: 0 warnings, `cargo_release`: 518,144 bytes / 506 KB, `zero_network_lock`: `ZERO_NETWORK_OK`).

## Decision & Assumption Log
- 2026-12-01: Split v0.1 into 4 user-confirmed stages; fast-path thresholds in `.project/RISK_POLICY.json` (`25` files / `1500` lines) are scoped for greenfield Stages 1–2 and will be tightened to `5` / `150` prior to Stage 3 cold-start `TIER_AUDIT`.
- 2026-12-01: `promote` placed in its own module `src/promote.rs` (Stage 2 T03) to preserve zero file overlap with `src/policy.rs` (Stage 1 T01) and `src/gate.rs` (Stage 2 T02).
