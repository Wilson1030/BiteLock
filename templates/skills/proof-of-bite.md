# Skill: Proof-of-Bite

Use this skill before claiming any task is complete or running `git commit`.

## Core Principle
Unobserved claims are invalid. Every pass claim requires directly observed execution evidence after the final edit.

## Procedure
1. **Run Real Verification:** Execute `bitelock check` (or the repository test/lint/build commands) after your final edit.
2. **Inspect Full Output:** Verify exit code `0`, zero skipped/ignored assertions, and no suppressed warnings.
3. **Record `[PROOF-OF-BITE]`:** Append an entry to `.project/PROGRESS.md` containing:
   - Exact commands executed
   - Exit codes observed
   - Key counts or output lines (test pass counts, clippy clean, release binary build)
4. **Log Gaps Honestly:** Record any unrun or environment-blocked checks in `.project/UNVERIFIED.md`.
5. **Run the Gate:** Execute `bitelock eval` and `bitelock gate --staged` and confirm exit code `0`.

## Forbidden Patterns
- Claiming "tests pass" from memory or from an earlier run prior to edits.
- Weakening assertions, deleting failing tests, adding `#[ignore]`, or mocking the subject under test.
- Editing `RISK_POLICY.json` or `.bitelock/**` to silence a failing gate.
