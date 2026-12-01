---
dispatch: false
scope_files: []
---

# Task Specification Template

## Goal
State the single deliverable and why it exists.

## Scope
- To opt in to dispatch, set the frontmatter field to true and replace the empty scope with a single-line JSON array of exact repository-relative file paths.
- In orchestrator mode, an optional frontmatter runner ID requires a nonblank routing reason. Use the fields runner and routing_reason.
- Allowed files: list exact paths to create or modify.
- Out of scope: list files and systems that must remain untouched.

## Acceptance Criteria
- [ ] Implementation satisfies all requirements without weakening existing tests.
- [ ] `bitelock check` passes and mints a fresh verification receipt.
- [ ] `bitelock gate --staged` exits with code `0`.

## Proof-of-Bite Checklist
- Record exact commands executed, exit codes, and observed output in `.project/PROGRESS.md` under `[PROOF-OF-BITE]`.
