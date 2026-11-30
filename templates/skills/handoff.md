# Skill: Handoff

Use this skill when transferring work to another agent, reviewer, or human at the end of a session or task.

## Procedure
1. **Clean Working Tree State:** Verify which files are modified or staged (`git status`) and ensure only scoped files were touched.
2. **Run Final Gates:** Execute `bitelock check`, `bitelock eval`, and `bitelock gate --staged` after the last edit.
3. **Update `.project/PROGRESS.md`:** Include the latest `[PROOF-OF-BITE]` block with exact commands, exit codes, and current branch/commit status.
4. **Update `.project/UNVERIFIED.md`:** Explicitly list anything not tested, platform limitations, or follow-up tasks.
5. **Update `.project/DECISIONS.md`:** Record any architectural choices or newly promoted `bitelock promote` rules.
6. **Summarize Concisely:** Report:
   - What changed (exact file paths)
   - What passed (exact commands and exit codes)
   - What remains unverified or blocked

## Guardrails
- Never hand off with failing checks disguised as passing.
- Never leave temporary debug files or undocumented policy bypasses (`BITELOCK_ALLOW_POLICY_EDIT=1`) active.
