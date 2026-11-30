# bitelock — Progress & Evidence Log

## Current Stage
- **Completed:** Stage 2 (v0.1-B: All 6 Commands `T02` + `T03` + `T04`, merged to `main` at `b8daacb`)
- **Paused Awaiting User Confirmation For:** Stage 3 (`T05` Integration & Adversarial Suite + Cold-Start `TIER_AUDIT`)
- **Orca Item:** #65 (done)

## Phased Plan (v0.1 = Stages 1–4 -> Gate B)
- [x] **Stage 1:** Base init (`git_gate.py init-repo`, `.project/`) + `T01` Core Contract & Skeleton (`TIER_CORE`) — merged `6b6ee8a`
- [x] **Stage 2:** `T02` (`gate`/`runner`) + `T03` (`eval`/`promote`) + `T04` (`adapters`/`doctor`) in parallel (`TIER_BUILD`) — merged `2c29f98`, `5becb8b`, `b8daacb` (0 conflicts)
- [ ] **Stage 3:** `T05` Integration & Adversarial Suite (`TIER_CORE`) + Cold-Start `TIER_AUDIT` (`VERDICT.md`)
- [ ] **Stage 4:** `T06` Cheating Benchmark + `T07` Visual/Video Assets (`TIER_BUILD`) -> Gate B

## Changed Files
- Stage 1: `.gitignore`, `.project/*`, `Cargo.toml`, `Cargo.lock`, `LICENSE`, `src/{main,cli,policy,git,templates}.rs`, `templates/**`.
- Stage 2:
  - Pre-wire (`1a62918`): `src/main.rs`, `.project/CODEMAP.md`, `.project/tasks/{T02,T03,T04}.md`.
  - `T03` (`3a3b66f`, merged `2c29f98`): `src/eval.rs`, `src/promote.rs`.
  - `T04` (`31c7ab0`, merged `5becb8b`): `src/adapters.rs`, `src/doctor.rs`.
  - `T02` (`b99a6d8`, merged `b8daacb`): `src/gate.rs`, `src/runner.rs`.

## Stage 2 Delivery Telemetry
- Workers: 3× parallel `TIER_BUILD` (`antigravity / gemini-4-hydrogen / medium`, dispatches `ctx_d8a9216e0beb`, `ctx_05f9a11be870`, `ctx_f5956ffc3b8e`), 0 rework strikes, 0 merge conflicts.
- Integrated `main` (`b8daacb`): `48/48` unit tests PASS (1.43s), `cargo clippy --all-targets -- -D warnings` 0 warnings, stripped release binary `2,239,488 bytes` (~2.14 MB), live 6-command e2e walkthrough (`init`, `doctor`, `promote`, `gate` block/pass, `check`, `eval` block/pass) PASS.
- Stage 3 polish notes observed in live e2e: align `GateReport.status` JSON string to `"pass"|"fail"` (currently `"block"`), and verify template `SPEC.md` placeholder rejection in `eval.rs`.

## Decision & Assumption Log
- 2026-12-01: Split v0.1 into 4 user-confirmed stages; fast-path thresholds in `.project/RISK_POLICY.json` (`25` files / `1500` lines) are scoped for greenfield Stages 1–2 and will be tightened to `5` / `150` prior to Stage 3 cold-start `TIER_AUDIT`.
- 2026-12-01: `promote` placed in its own module `src/promote.rs` (Stage 2 T03) to preserve zero file overlap with `src/policy.rs` (Stage 1 T01) and `src/gate.rs` (Stage 2 T02).
