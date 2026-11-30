# bitelock — Progress & Evidence Log

## Current Stage
- **Completed:** Stage 3 (v0.1-C: Adversarial Suite, Benchmarks & Cold-Start `TIER_AUDIT` + `TIER_VERIFY`, merged to `main` at `5a2c33f`)
- **Paused Awaiting User Confirmation For:** Stage 4 (`T06` Cheating Benchmark + `T07` Visual/Video Assets -> Gate B)
- **Orca Item:** #66 (done)

## Phased Plan (v0.1 = Stages 1–4 -> Gate B)
- [x] **Stage 1:** Base init (`git_gate.py init-repo`, `.project/`) + `T01` Core Contract & Skeleton (`TIER_CORE`) — merged `6b6ee8a`
- [x] **Stage 2:** `T02` (`gate`/`runner`) + `T03` (`eval`/`promote`) + `T04` (`adapters`/`doctor`) in parallel (`TIER_BUILD`) — merged `2c29f98`, `5becb8b`, `b8daacb` (0 conflicts)
- [x] **Stage 3:** `T05` Integration & Adversarial Suite (`TIER_CORE`) + Cold-Start `TIER_AUDIT` & Re-Verify (`VERDICT.md` PASS) — merged `5a2c33f`
- [ ] **Stage 4:** `T06` Cheating Benchmark + `T07` Visual/Video Assets (`TIER_BUILD`) -> Gate B

## Changed Files
- Stage 1: `.gitignore`, `.project/*`, `Cargo.toml`, `Cargo.lock`, `LICENSE`, `src/{main,cli,policy,git,templates}.rs`, `templates/**`.
- Stage 2: `src/{main,gate,runner,eval,promote,adapters,doctor}.rs`, `.project/CODEMAP.md`, `.project/tasks/{T02,T03,T04}.md`.
- Stage 3 (`5a2c33f`): `.project/RISK_POLICY.json` (tightened to `5`/`150`), `.project/tasks/T05.md`, `src/{policy,gate,eval,doctor}.rs`, `tests/adversarial_gate.rs` (11 integration tests), `scripts/bench_gate.py`.

## Stage 3 Delivery Telemetry
- Workers: 1× `TIER_CORE` (`antigravity / gemini-4-hydrogen / high`: initial `ctx_dd1f1df4d76c`, Strike-1 gate self-heal `ctx_63d2a1e5ae31`, audit remediation `ctx_dae2f41d6c16`) + 1× cold-start `TIER_AUDIT` (`antigravity / gemini-4-neon / high`, `ctx_28f2b19ee7ca` -> FAIL, caught 2 real `git mv`/`git rm` bypasses) + 1× cold-start `TIER_VERIFY` (`antigravity / gemini-4-neon / medium`, `ctx_0d50c0787ef0` -> PASS `VERDICT.md`).
- Standard-mode gate (`55153a6`): `52` unit + `11` adversarial = `63/63` tests PASS, `0` clippy warnings, stripped release binary `2,254,848 bytes` (`2.15 MB` < 5 MB), `bitelock` cold-start `4.38 ms`, Windows wall-clock `37.55 ms` (vs `25.74 ms` MSYS2 `git.exe` spawn floor; cut 3.8x from `139.99 ms`), `Cargo.lock` zero-network PASS.

## Decision & Assumption Log
- 2026-12-01: Split v0.1 into 4 user-confirmed stages; fast-path thresholds in `.project/RISK_POLICY.json` (`25` files / `1500` lines) are scoped for greenfield Stages 1–2 and will be tightened to `5` / `150` prior to Stage 3 cold-start `TIER_AUDIT`.
- 2026-12-01: `promote` placed in its own module `src/promote.rs` (Stage 2 T03) to preserve zero file overlap with `src/policy.rs` (Stage 1 T01) and `src/gate.rs` (Stage 2 T02).
