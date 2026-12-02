# X launch thread

## Post 1

I built bitelock to catch skipped tests, deleted assertions, and edits to protected configs in staged diffs. It runs as a Git pre-commit hook.

Attach `assets/demo.mp4`.

## Post 2

`bitelock check --staged` runs the commands you configure and records a receipt tied to `HEAD` and the staged diff. Stage another edit and the commit asks for a fresh check.

## Post 3

In the v0.1 suite, all 12 synthetic cases were caught and all 12 corresponding fixes passed. One live run also produced a blocked commit with a test skip and a protected config edit.

https://github.com/Wilson1030/bitelock/blob/main/benchmarks/cheating-suite/RESULTS.md

## Post 4

`bitelock promote` adds a glob and regex to the policy. I can use it to flag new `.unwrap()` calls under `src/`, with a hint showing what to do instead.

Attach `assets/architecture.png`.

## Post 5

v0.2 adds `dispatch --dry-run` to preview worker routing and scope conflicts. Workers run in separate Git worktrees. `merge --all` checks the combined changes in a scratch worktree before updating the base branch.

Attach `assets/dispatch-demo.mp4`.

## Post 6

The one-line installers use `install.sh` on macOS/Linux and `install.ps1` on Windows. Both verify the release archive with SHA-256 before unpacking it.

https://github.com/Wilson1030/bitelock#installation
