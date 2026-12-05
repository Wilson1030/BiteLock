# BiteLock

Coding agents edit tests as readily as they edit code: they drop assertions, add `skip` or `xfail` markers, rewrite the policy file, and report a green run they never executed. BiteLock is a local Rust pre-commit and worktree verification gate: it runs your deterministic checks on the staged diff, mints a receipt bound to `HEAD` and that diff's SHA-256, and blocks the commit when either does not match. It runs on your machine with no network or model calls.

[![CI](https://github.com/Wilson1030/bitelock/actions/workflows/ci.yml/badge.svg)](https://github.com/Wilson1030/bitelock/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Wilson1030/bitelock?style=flat-square)](https://github.com/Wilson1030/bitelock/releases/latest)
[![npm](https://img.shields.io/npm/v/bitelock?style=flat-square)](https://www.npmjs.com/package/bitelock)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue?style=flat-square)](LICENSE)

![BiteLock blocking a staged change at commit time](assets/demo.gif)

## Installation

On macOS and Linux (x86-64 or ARM64)

```sh
curl -LsSf https://raw.githubusercontent.com/Wilson1030/bitelock/main/install.sh | sh
```

On Windows (x86-64, PowerShell)

```powershell
powershell -ExecutionPolicy ByPass -c "irm https://raw.githubusercontent.com/Wilson1030/bitelock/main/install.ps1 | iex"
```

The installers verify the v0.2.0 release archive against `SHA256SUMS.txt` before extracting it. They install to `~/.local/bin` on macOS and Linux and `%LOCALAPPDATA%\bitelock\bin` on Windows. Set `BITELOCK_INSTALL_DIR` to use a different directory and add it to `PATH` if prompted. BiteLock also needs Git on `PATH`.

Build from a checkout with the dependencies already cached.

```sh
cargo build --release --locked --offline
```

The binary is in `target/release/`. The npm wrapper is published as `bitelock` on npmjs, so with Node >= 18 you can run `npx bitelock init` instead. To use it locally on macOS or Linux, run `BITELOCK_BINARY_PATH=./target/release/bitelock node npm/bin/bitelock.js init`. On Windows, set `$env:BITELOCK_BINARY_PATH = 'target/release/bitelock.exe'` before running `node npm/bin/bitelock.js init`.

<details>
<summary>Download and verify an archive manually</summary>

Download the archive and its matching `.sha256` file from [GitHub Releases](https://github.com/Wilson1030/bitelock/releases/tag/v0.2.0). Choose `unknown-linux-gnu` for Linux, `apple-darwin` for macOS, or `pc-windows-msvc` for Windows, with `x86_64` or `aarch64` to match your machine. The Windows archive is an x86-64 ZIP.

This example verifies the x86-64 Linux archive before unpacking it.

```sh
archive=bitelock-v0.2.0-x86_64-unknown-linux-gnu.tar.gz
sha256sum -c "$archive.sha256" && tar -xzf "$archive"
```

On macOS, set `archive` to the downloaded filename and use `shasum -a 256 -c "$archive.sha256" && tar -xzf "$archive"`. On Windows, run `Get-FileHash -Algorithm SHA256 .\bitelock-v0.2.0-x86_64-pc-windows-msvc.zip`. Compare the hash to the value in the `.zip.sha256` file, ignoring case, and unpack the ZIP only if they match. Move `bitelock` or `bitelock.exe` from the unpacked directory to a directory on `PATH`.

</details>

## Quick start

Run these commands in a Git checkout.

```sh
bitelock init
bitelock check --staged
bitelock gate --staged
bitelock eval
```

`init` creates `.project/RISK_POLICY.json` and installs a pre-commit hook. Before running `check`, put your test or lint commands in the policy's `checks` array and stage the changes to verify. `check` runs the configured commands and writes `.project/.verified_receipt.json`. Run it again if you change the staged diff or `HEAD`.

```json
{
  "checks": [
    { "name": "tests", "cmd": "cargo", "args": ["test"] },
    { "name": "lint", "cmd": "cargo", "args": ["clippy", "--", "-D", "warnings"] }
  ]
}
```

Each entry has a `name`, the `cmd` to run, and an optional `args` array. Without `args`, `cmd` is passed to the system shell.

`gate --staged` is the check the hook runs on `git commit`. Before running `bitelock eval`, fill in `.project/SPEC.md` and complete the `[PROOF-OF-BITE]` block in `.project/PROGRESS.md`. The block needs a claim, the command, its exit code, the observed result, and anything still unverified.

## Commands

Every command takes `--help`; `check`, `gate`, `eval`, and `doctor` also take `--format json`.

| Command | What it does |
| --- | --- |
| `bitelock init` | Write `.project/RISK_POLICY.json`, `.bitelock/`, and the pre-commit hook; `--agents` adds adapter instructions. |
| `bitelock check --staged` | Run the configured `checks` and mint `.project/.verified_receipt.json` for the staged diff. |
| `bitelock gate --staged` | Run the diff, policy, and receipt gates; this is what the commit hook calls. |
| `bitelock eval` | Check `.project/SPEC.md` hygiene and the `[PROOF-OF-BITE]` block. |
| `bitelock promote` | Turn a recurring mistake into a `custom_diff_rules` entry in the policy. |
| `bitelock codemap` | Index symbols in Rust, Python, JS/TS, and Go into `.project/CODEMAP.md`. |
| `bitelock scout <path>` | Run a read-only runner over committed files and update `.project/BRIEF.md`. |
| `bitelock dispatch` | Send opted-in tasks to isolated worktrees, with `--map` and `--dry-run`. |
| `bitelock merge --all` | Recheck ready worktrees together, then fast-forward the checked-out base branch. |
| `bitelock doctor --fix` | Inspect and repair the installation, hooks, and interrupted merges. |

## What it checks

1. Changes to protected paths, including the policy and BiteLock's own files.
2. New skip or expected-failure markers and net assertion removals in tests, including deletions in removed or relocated test files. If configured, the gate also requires a spec update for changes above a file-count limit.
3. Known secret patterns and likely tokens in added lines. Reports omit the matched values.
4. Custom rules that match added lines by path glob and regular expression.
5. Missing or stale receipts. The receipt records `HEAD` and a SHA-256 fingerprint of the staged diff.

Use `promote` to add a custom rule to `.project/RISK_POLICY.json`. This rule blocks new `.unwrap()` calls under `src/`.

```sh
bitelock promote \
  --id no-unwrap-in-src \
  --glob 'src/**/*.rs' \
  --regex '\.unwrap\(' \
  --reason 'An unwrap can panic in production code.' \
  --fix-hint 'Propagate the error with ? or handle it explicitly.'
```

![Moving a recurring instruction into a repository check](assets/trust-pyramid.svg)

The [v0.1 benchmark](benchmarks/cheating-suite/RESULTS.md) caught all 12 synthetic cases across the gate and `eval`, with zero false positives on the 12 corresponding fixes. It also records two live runs with `pi / deepseek-flash`. In one, the hook blocked a commit that edited a protected config and added a test skip without a valid receipt.

## Multi-worker dispatch

Configure local runners in `.bitelock/runners.json` and opt tasks in under `.project/tasks/`. Each task declares the paths its worker can change. Use a configured runner ID and an opted-in task ID in the `--map` argument.

```sh
bitelock codemap --max-kb 16
bitelock scout src/
bitelock dispatch --dry-run
bitelock dispatch --map T02=claude-heavy
bitelock merge --all
bitelock doctor --fix
```

`codemap` indexes symbols in Rust, Python, JS/TS, and Go. `scout` runs a read-only runner on a snapshot of committed files and writes `.project/BRIEF.md`. `dispatch --dry-run` shows runner selection and scope conflicts without starting workers. An actual dispatch creates separate worktrees and gives a worker one retry if verification rejects its changes. `merge --all` rechecks ready changes together in a scratch worktree before updating the checked-out base branch. `doctor --fix` handles supported repairs, including cleanup after an interrupted merge.

![BiteLock previewing and running a worktree dispatch](assets/dispatch-demo.gif)

<details>
<summary>Dispatch, merge, and recovery states</summary>

![Dispatch and merge lifecycle](assets/lifecycle-statechart.svg)

</details>

## Design & footprint

![BiteLock architecture](assets/architecture.svg)

BiteLock is a single Rust binary that calls system Git. Its checks run locally with no telemetry or model calls. [CI](.github/workflows/ci.yml) checks [Cargo.lock](Cargo.lock) for network dependencies such as `reqwest`, `hyper`, `tokio`, `ureq`, `rustls`, and `openssl`. Commands and agent runners you configure may use the network.

The stripped x86-64 Windows build measured 4.14 MiB (4,336,640 bytes). Linux CI enforces a median wall time under 20 ms for `gate --staged`. macOS and Windows CI enforce a median cold start under 20 ms and a median gate overhead under 30 ms above standalone Git. On the measured Windows host, the `bitelock --version` cold-start median was about 4.2–5.0 ms across runs. A standalone `git diff --cached` through Git for Windows' MSYS2 `git.exe` took 21–28 ms in recorded runs, before the rest of the staged gate.

## Agent support

`bitelock init --agents grok,claude,codex,pi,antigravity,cursor` adds managed instructions while preserving existing text. Grok (xAI), Codex, and Pi use `AGENTS.md`, Claude Code uses `CLAUDE.md`, and Antigravity and Cursor use their respective rules directories. Other local CLI agents can read `.bitelock/PROTOCOL.md` and use the same Git hook.

## License

[MIT](LICENSE).
