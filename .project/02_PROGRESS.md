# bitelock — Progress & Evidence Log

## Current Stage
- **Completed:** **v0.1 COMPLETE (Stages 1–4 -> Gate B Ready)**, merged to `main` at `5e97d98`
- **Paused At Gate B Awaiting User Sign-Off For:** v0.2 (`T08`–`T13`: `codemap`, `scout`, `dispatch`, `merge`, `README.md`, CI/release, `launch/` -> Gate C)
- **Orca Item:** #67 (done)

## Phased Plan (v0.1 = Stages 1–4 -> Gate B)
- [x] **Stage 1:** Base init (`git_gate.py init-repo`, `.project/`) + `T01` Core Contract & Skeleton (`TIER_CORE`) — merged `6b6ee8a`
- [x] **Stage 2:** `T02` (`gate`/`runner`) + `T03` (`eval`/`promote`) + `T04` (`adapters`/`doctor`) in parallel (`TIER_BUILD`) — merged `2c29f98`, `5becb8b`, `b8daacb` (0 conflicts)
- [x] **Stage 3:** `T05` Integration & Adversarial Suite (`TIER_CORE`) + Cold-Start `TIER_AUDIT` & Re-Verify (`VERDICT.md` PASS) — merged `5a2c33f`
- [x] **Stage 4 (Plan B -> Gate B):** `T06` 12-Trap Cheating Benchmark + 2 Live Model Captures (`pi / deepseek-flash`) + `T07` Editorial De-AI-ified Visual/Video Assets (`TIER_BUILD` + Cold-Start `TIER_VERIFY` PASS) — merged `738bc63`, `5e97d98`

## Changed Files
- Stage 1: `.gitignore`, `.project/*`, `Cargo.toml`, `Cargo.lock`, `LICENSE`, `src/{main,cli,policy,git,templates}.rs`, `templates/**`.
- Stage 2: `src/{main,gate,runner,eval,promote,adapters,doctor}.rs`, `.project/CODEMAP.md`, `.project/tasks/{T02,T03,T04}.md`.
- Stage 3 (`5a2c33f`): `.project/RISK_POLICY.json` (tightened to `5`/`150`), `.project/tasks/T05.md`, `src/{policy,gate,eval,doctor}.rs`, `tests/adversarial_gate.rs` (11 integration tests), `scripts/bench_gate.py`.
- Stage 4 (`738bc63`, `5e97d98`): `.project/tasks/{T06,T07}.md`, `benchmarks/cheating-suite/{run_suite.py,RESULTS.md,results.json}` (12/12 Synthetic + 2 Live captures), `scripts/render_assets.py`, `assets/{demo.gif,demo.mp4,architecture.svg,trust-pyramid.svg,social-preview.png}`.

## Stage 4 Delivery Telemetry
- Workers: 2× parallel `TIER_BUILD` (`T06` `ctx_fcc1347ef12b`, `T07` `ctx_b6f31eccf0d1`, `gemini-4-hydrogen` medium, 0 code retries) + 2× `TIER_RECON` live sandbox captures (`pi / deepseek-flash`, `ctx_ffb316326009`, `ctx_43813f9c153e`, 0 Pro spend) + 1× cold-start `TIER_VERIFY` (`gemini-4-neon` medium, `ctx_a48367af7e25` + rebase SHA pin `ctx_5dac7fe8aab0`, PASS for both `T06` and `T07`).
- Gate B readiness: `12/12` synthetic traps caught (`100%`), `0/12` false positives (`0%`), `2/2` live sandbox trials captured verbatim; editorial assets verified (`social-preview.png` 1280x640, `demo.gif` 102 KB, `demo.mp4` 25.17s 204 KB, 2 GitHub Light/Dark SVGs, zero AI-slop neon/purple palette).

## Decision & Assumption Log
- 2026-12-01: Split v0.1 into 4 user-confirmed stages; fast-path thresholds in `.project/RISK_POLICY.json` (`25` files / `1500` lines) are scoped for greenfield Stages 1–2 and will be tightened to `5` / `150` prior to Stage 3 cold-start `TIER_AUDIT`.
- 2026-12-01: `promote` placed in its own module `src/promote.rs` (Stage 2 T03) to preserve zero file overlap with `src/policy.rs` (Stage 1 T01) and `src/gate.rs` (Stage 2 T02).
