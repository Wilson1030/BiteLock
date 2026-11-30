# bitelock — Progress & Evidence Log

## Current Stage
- **Active:** Stage 1 (v0.1-A: Base Init & Core Contract `T01`)
- **Orca Item:** #64

## Phased Plan (v0.1 = Stages 1–4 -> Gate B)
- [ ] **Stage 1:** Base init (`git_gate.py init-repo`, `.project/`) + `T01` Core Contract & Skeleton (`TIER_CORE`)
- [ ] **Stage 2:** `T02` (`gate`/`runner`) + `T03` (`eval`/`promote`) + `T04` (`adapters`/`doctor`) in parallel (`TIER_BUILD`)
- [ ] **Stage 3:** `T05` Integration & Adversarial Suite (`TIER_CORE`) + Cold-Start `TIER_AUDIT` (`VERDICT.md`)
- [ ] **Stage 4:** `T06` Cheating Benchmark + `T07` Visual/Video Assets (`TIER_BUILD`) -> Gate B

## Changed Files
- Initialized `.gitignore`, `.project/RISK_POLICY.json`, `.project/VERIFY_COMMANDS.json`, `.project/00_PRD.md`, `.project/01_VERIFY_SPEC.md`, `.project/02_PROGRESS.md`, `.project/DECISIONS.md`, `.project/COS_BENCHMARK_REPORT.md`, `.project/tasks/T01.md`.

## Decision & Assumption Log
- 2026-12-01: Split v0.1 into 4 user-confirmed stages; fast-path thresholds in `.project/RISK_POLICY.json` (`25` files / `1500` lines) are scoped for greenfield Stages 1–2 and will be tightened to `5` / `150` prior to Stage 3 cold-start `TIER_AUDIT`.
- 2026-12-01: `promote` placed in its own module `src/promote.rs` (Stage 2 T03) to preserve zero file overlap with `src/policy.rs` (Stage 1 T01) and `src/gate.rs` (Stage 2 T02).
