<!-- BEGIN BITELOCK -->
# bitelock Protocol (Single Source of Truth)

> Zero-trust verification gates for coding agents. No Proof-of-Bite, no `git commit`.

## Core Rules
1. **Spec Before Code:** Before editing >5 files or starting a task, define `Goal`, `Scope`, and `Acceptance Criteria` in `.project/SPEC.md` (or task spec).
2. **Immutable Policy Protection:** Never edit `RISK_POLICY.json`, `.project/RISK_POLICY.json`, or `.bitelock/**` to bypass a gate. Only a human with `BITELOCK_ALLOW_POLICY_EDIT=1` may modify policy files.
3. **Zero Fake Tests or Silenced Checks:** Never weaken assertions, skip failing tests, mock away the code under test, or suppress linter/compiler errors to get a green run.
4. **Proof-of-Bite Required:** Every completed task must record verifiable evidence in `.project/PROGRESS.md` under a `[PROOF-OF-BITE]` block (exact commands run, exit codes, and observed output).
5. **No Unverified Claims:** Anything not executed and observed directly must be logged in `.project/UNVERIFIED.md` instead of claimed as passing.

## Required Workflow
1. Run `bitelock eval` to confirm spec readiness before or during implementation.
2. Implement within the declared `Scope` and write real tests for edge cases.
3. Run `bitelock check` to execute configured checks and mint a SHA-256 verification receipt.
4. Run `bitelock gate --staged` before `git commit` to verify zero policy or diff violations.

## Two-Strike Rule Demotion
When an agent repeats the same mistake twice (or hits a recurring review failure):
1. Do **not** only add more prose to prompts.
2. Demote the failure mode into a deterministic diff or path rule using:
   `bitelock promote --id <ID> --glob <GLOB> --regex <REGEX> --reason <TXT> --fix-hint <TXT>`
3. Record the promoted rule and rationale in `.project/DECISIONS.md`.

## Exit Codes
- `0`: Pass / verified
- `1`: Gate or eval block (violations found — fix and re-run)
- `2`: Config, CLI, or runtime error
<!-- END BITELOCK -->
