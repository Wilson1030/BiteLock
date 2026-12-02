# Reddit launch drafts

## r/ClaudeAI

### I added a Git hook to catch test skips in coding-agent changes

I wanted to see when an agent staged a skipped test or changed a protected config. I built bitelock, a Rust CLI that checks the staged diff from a pre-commit hook. `bitelock check --staged` runs the commands you configure and saves a receipt. Staging another change makes that receipt stale.

After running the [one-line shell or PowerShell installer](https://github.com/Wilson1030/bitelock#installation), run `bitelock init --agents claude` in a checkout.

## r/rust

### bitelock: a Rust pre-commit hook with worktree dispatch

Bitelock shells out to Git and runs locally. v0.2 adds a symbol index built with `syn`, `ruff_python_parser`, `oxc_parser`, and `gosyn`. It runs workers in Git worktrees, using process groups on Unix and Job Objects on Windows. A merge is checked in a scratch worktree before it updates the base branch.

The stripped x86-64 Windows build I measured was 4.14 MiB. [Install with `install.sh` or `install.ps1`](https://github.com/Wilson1030/bitelock#installation), or build from the checkout with `cargo build --release --locked --offline` if dependencies are cached. I'd be interested in feedback on the [merge code](https://github.com/Wilson1030/bitelock/blob/main/src/merge.rs).

## r/programming

### Checking that an agent tested the diff it’s about to commit

If an agent stages another edit after tests pass, I want the commit to ask for a fresh check. Bitelock records `HEAD` and a SHA-256 fingerprint of the staged diff after running the configured commands. Git's pre-commit hook compares them against the current state. It also checks for new test skips and changes to protected paths.

The [v0.1 results](https://github.com/Wilson1030/bitelock/blob/main/benchmarks/cheating-suite/RESULTS.md) cover 12 synthetic cases and their corresponding fixes, plus two model runs. The [one-line installers](https://github.com/Wilson1030/bitelock#installation) use `install.sh` on macOS/Linux and `install.ps1` on Windows.
