# Skill: Interrogate

Use this skill before writing code when requirements, edge cases, or acceptance criteria are ambiguous.

## When to Trigger
- A task touches more than 5 files or crosses module boundaries.
- Requirements leave error handling, exit codes, or failure modes unspecified.
- You are unsure which files are in scope or what constitutes proof of completion.

## Procedure
1. **Inspect First:** Read the existing spec, policy (`.bitelock/RISK_POLICY.json` or `.project/RISK_POLICY.json`), and target files before asking questions.
2. **Surface Hidden Assumptions:** List every unstated decision across inputs, error paths, platform differences (Windows vs. POSIX paths, CRLF vs. LF), and backwards compatibility.
3. **Ask Targeted Questions:** Group concrete options clearly and ask only what cannot be resolved from the repository.
4. **Lock the Answers:** Write the resolved decisions into `.project/SPEC.md` (`Goal`, `Scope`, `Acceptance Criteria`) and `.project/DECISIONS.md` before starting implementation.
5. **Validate Spec:** Run `bitelock eval` to verify the spec meets structural readiness checks.

## Prohibited Shortcuts
- Never guess destructive defaults or silently widen scope.
- Never start multi-file edits before `Goal`, `Scope`, and `Acceptance Criteria` are explicit.
