# Show HN: bitelock, a Git pre-commit hook for coding agents

I built bitelock to catch changes like a failing test being marked skipped. It’s a Rust CLI that checks staged changes from a local pre-commit hook.

I run `bitelock check --staged` after staging a change. It runs the test or lint commands I've configured and saves a receipt tied to `HEAD` and the staged diff. If I stage another edit, the hook asks me to rerun the checks. The hook also flags new test skips, removed assertions, changes to protected files, and likely secrets in added lines.

In the v0.1 test suite, all 12 synthetic cases were caught and all 12 corresponding fixes passed. The [results](https://github.com/Wilson1030/bitelock/blob/main/benchmarks/cheating-suite/RESULTS.md) include two model runs. In one of them, the hook blocked a commit that changed a protected billing config and skipped a test.

v0.2 can also run local agents in separate Git worktrees and check their combined changes before merging. The CLI is MIT-licensed and calls system Git.

macOS and Linux

```sh
curl -LsSf https://raw.githubusercontent.com/Wilson1030/bitelock/main/install.sh | sh
```

Windows (PowerShell)

```powershell
powershell -ExecutionPolicy ByPass -c "irm https://raw.githubusercontent.com/Wilson1030/bitelock/main/install.ps1 | iex"
```

[Repository](https://github.com/Wilson1030/bitelock)
