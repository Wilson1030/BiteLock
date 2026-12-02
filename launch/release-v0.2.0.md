# BiteLock v0.2.0

BiteLock can now run local coding agents in separate Git worktrees and verify their combined changes before updating the base branch.

- `codemap` writes a symbol index for Rust, Python, JavaScript, TypeScript, and Go to `.project/CODEMAP.md`.
- `scout <path>` runs a configured read-only runner against a snapshot of committed files and writes its summary to `.project/BRIEF.md`.
- `dispatch --dry-run` shows runner assignments and checks for overlapping task scopes. `dispatch --map T02=claude-heavy` picks a configured runner for an opted-in task. When verification fails, the worker gets one retry with the failure details.
- `merge --all` rechecks candidate changes and verifies them together in a scratch worktree. `doctor --fix` can recover from an interrupted merge.

## Install

macOS and Linux

```sh
curl -LsSf https://raw.githubusercontent.com/Wilson1030/bitelock/main/install.sh | sh
```

Windows (PowerShell)

```powershell
powershell -ExecutionPolicy ByPass -c "irm https://raw.githubusercontent.com/Wilson1030/bitelock/main/install.ps1 | iex"
```

The scripts verify the archive against `SHA256SUMS.txt` before extracting it. For manual downloads, see the [release assets](https://github.com/Wilson1030/bitelock/releases/tag/v0.2.0).
