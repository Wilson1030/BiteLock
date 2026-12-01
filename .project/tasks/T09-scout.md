---
id: T09-scout
title: Trusted local Scout source snapshot
dispatch: false
tier: TIER_BUILD
requested_mode: standard
agent: codex
model: gpt-6.2-sol
effort: medium
scope_files: [".project/tasks/T09-scout.md", "src/scout.rs", "tests/scout_publication.rs"]
---

# T09-scout trusted local source snapshot

The user authorized Codex `gpt-6.2-sol` at medium effort for the v0.2 milestone dispatches. This task implements the Scout and child process lifecycle contract on the branch with T09-process merged. T09 routing owns the product CLI, runner config and dependency files.

## Integration

Call `scout::run` with `scout::Request`. Pass the invoking repository root, a repository-relative target directory (empty or `.` for the root), resolved absolute Git and Scout executables, literal native arguments, inherited environment edits from routing, the runner write-access setting, a timeout and a cancellation flag. Routing resolves an invoked absolute or cwd-relative target to the exact repository-relative spelling. Scout checks that the selected directory and its ancestors are plain directories with the requested spelling. It refuses a writable Scout and a linked or redirected brief destination. The repository must already have an ordinary `.project` directory.

The shared CLI holds the common Git directory's mutation lock during Scout publication. Scout also records and rechecks the filesystem identities of the repository root, the brief parent and any existing brief.

`Published.commit` is the pinned commit to display as the source of the brief. `Published.stderr` is the separate bounded diagnostic stream. The module materializes only regular Git blobs and tree directories with raw bytes, independently of checkout filters and staged or unstaged edits. It checks names, types, content, identity and recorded permissions around execution. It confirms process teardown and snapshot removal before replacing `.project/BRIEF.md` with exact stdout. If process teardown remains unresolved, the error retains the underlying supervision error and names the retained directory.

## Progress and evidence

[PROOF-OF-BITE]
Claim: The trusted local Scout publishes only valid stdout from a settled review of an unchanged snapshot of committed files.
Command: Run `cargo test --locked --offline`, `cargo test --locked --offline --test scout_publication -- --nocapture`, and `cargo clippy --locked --offline --all-targets -- -D warnings` through `D:/ProjectEngineering/_dept/_harnesses/run_check.py` in the task worktree.
Exit Code: 0 for the Windows checks, recorded in `tests.json`, `scout-publication.json` and `clippy.json` under `.project/03_EVIDENCE/active/T09-scout`.
Observed: The compiled mock sees the committed LF text and binary bytes, an exact literal argument, and a temporary cwd without Git metadata. Outputs of 1 and 1023 bytes publish byte for byte. Excess, empty, blank, invalid UTF-8 and nonzero exit preserve the previous brief. File and directory changes and permission-only changes are checked. Linked destinations, redirected directories, changed brief and parent identities, a writable runner, and committed links and submodules are refused. The focused fixture confirms disposable paths are absent after cleanup.

Windows runtime verification uses a real Git worktree fixture and the merged Job Object supervisor. Unix runtime and downstream CLI verification remain outside this task’s Windows evidence.
