# Skill: Spec Hygiene

Use this skill to keep specifications verifiable, concise, and free of ambiguity before and during implementation.

## When to Trigger
- Creating or updating `.project/SPEC.md` or a task file.
- Before running `bitelock eval` or staging changes across multiple files.

## Required Structure
1. **Goal:** One clear paragraph stating the desired system behavior and constraint boundary.
2. **Scope:** Explicit list of in-scope paths/behaviors and explicit exclusions.
3. **Acceptance Criteria:** Testable assertions with concrete exit codes, schemas, or observable outputs.

## Hygiene Checklist
- Every criterion is falsifiable (a test or command can prove it pass or fail).
- File paths use normalized POSIX forward slashes (`src/policy.rs`, not `src\policy.rs`).
- Protected policy files (`.bitelock/**`, `.project/RISK_POLICY.json`, `RISK_POLICY.json`) are excluded from agent edits.
- Run `bitelock eval` and resolve any missing sections or `[PROOF-OF-BITE]` gaps before commit.

## Two-Strike Rule Demotion
- If a spec omission causes a repeated failure, promote a deterministic rule with `bitelock promote` so future diffs catch it automatically.
