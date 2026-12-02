# bitelock

**Zero-trust Rust verification gates for coding agents. No Proof-of-Bite, no `git commit`.**

![CI](https://img.shields.io/badge/CI-Linux%20%7C%20macOS%20%7C%20Windows-2EA043?style=flat-square)
[![License: MIT](https://img.shields.io/badge/License-MIT-ECEFF4?style=flat-square)](LICENSE)
[![Binary Size](https://img.shields.io/badge/Binary-4.13%20MiB%20Rust-D96B27?style=flat-square)](#architecture--zero-network-trust-proof)
[![Zero Network](https://img.shields.io/badge/Network%20Crates-0%20(Offline)-2EA043?style=flat-square)](#architecture--zero-network-trust-proof)

`bitelock` is a single-binary, zero-network Rust CLI that sits in `.git/hooks/pre-commit` to catch coding agents cheating before code lands—and optionally orchestrates isolated multi-worker `git worktree` runs with bounded self-heal.

![bitelock pre-commit gate demo](assets/demo.gif)

## Install

### Pre-built Release Archives (live upon public Gate C release)

[`.github/workflows/release.yml`](.github/workflows/release.yml) publishes target archives (`bitelock-v0.2.0-<target>.tar.gz` and `bitelock-v0.2.0-x86_64-pc-windows-msvc.zip`), per-archive `.sha256` files, and `SHA256SUMS.txt`:

- **Linux (`x86_64` / `aarch64`):** `bitelock-v0.2.0-x86_64-unknown-linux-gnu.tar.gz`, `bitelock-v0.2.0-aarch64-unknown-linux-gnu.tar.gz`
- **macOS (`x86_64` / `aarch64`):** `bitelock-v0.2.0-x86_64-apple-darwin.tar.gz`, `bitelock-v0.2.0-aarch64-apple-darwin.tar.gz`
- **Windows (`x86_64`):** `bitelock-v0.2.0-x86_64-pc-windows-msvc.zip`

```bash
# Linux / macOS (example for x86_64 Linux; verify with SHA256SUMS.txt)
ARCHIVE="bitelock-v0.2.0-x86_64-unknown-linux-gnu.tar.gz"
curl -fsSLO "https://github.com/bitelock/bitelock/releases/download/v0.2.0/$ARCHIVE" &&
  curl -fsSLO https://github.com/bitelock/bitelock/releases/download/v0.2.0/SHA256SUMS.txt &&
  ROW=$(awk -v f="$ARCHIVE" 'NF==2 && $2==f { print; n++ } END { exit (n != 1) }' SHA256SUMS.txt) &&
  (if command -v sha256sum >/dev/null 2>&1; then printf '%s\n' "$ROW" | sha256sum -c -; else printf '%s\n' "$ROW" | shasum -a 256 -c -; fi) &&
  tar -xzf "$ARCHIVE"
```

```powershell
# Windows (x86_64; verify against SHA256SUMS.txt)
$ErrorActionPreference = 'Stop'
$archive = 'bitelock-v0.2.0-x86_64-pc-windows-msvc.zip'
Invoke-WebRequest -Uri "https://github.com/bitelock/bitelock/releases/download/v0.2.0/$archive" -OutFile $archive
Invoke-WebRequest -Uri 'https://github.com/bitelock/bitelock/releases/download/v0.2.0/SHA256SUMS.txt' -OutFile 'SHA256SUMS.txt'
$entries = @(Get-Content 'SHA256SUMS.txt' | Where-Object { $_ -match "^([0-9a-fA-F]{64})  $([regex]::Escape($archive))$" })
if ($entries.Count -ne 1) { throw "Expected 1 checksum entry for $archive, found $($entries.Count)" }
$expected = ($entries[0] -split '  ', 2)[0].ToLowerInvariant()
$sha = [System.Security.Cryptography.SHA256]::Create()
$fs = $null
try {
  $fs = [System.IO.File]::OpenRead((Resolve-Path $archive).Path)
  $actual = [System.BitConverter]::ToString($sha.ComputeHash($fs)).Replace('-', '').ToLowerInvariant()
} finally {
  if ($null -ne $fs) { $fs.Close() }
  if ($null -ne $sha) { $sha.Dispose() }
}
if ($actual -ne $expected) { throw "Checksum mismatch for ${archive}: expected $expected, got $actual" }
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::ExtractToDirectory((Resolve-Path $archive).Path, (Join-Path $PWD 'bitelock-release'))
```

### Cross-Platform `npx` Wrapper (live upon public Gate C release)

> **Version qualification:** `Cargo.toml` and `npm/package.json` are currently at pre-release `0.1.0`, so the `npm` wrapper selects `v0.1.0` release archives until both manifests are bumped to `0.2.0` together at Gate C release tagging.

```bash
# Node >= 18 wrapper in npm/ (after Gate C bumps Cargo.toml & npm/package.json to 0.2.0)
npx bitelock init

# Offline local pre-release verification against a locally built binary
# Linux / macOS:
BITELOCK_BINARY_PATH=target/release/bitelock node npm/bin/bitelock.js --version
# Windows (PowerShell):
# $env:BITELOCK_BINARY_PATH = "target/release/bitelock.exe"; node npm/bin/bitelock.js --version
```

### Local Build from Source

```bash
cargo build --release --locked --offline
```

> **Pre-release note:** GitHub Release archives (`bitelock-v0.2.0-<target>.tar.gz`, `bitelock-v0.2.0-x86_64-pc-windows-msvc.zip`, `*.sha256`, `SHA256SUMS.txt`) and `npx bitelock` (`0.2.0`) become live upon public Gate C release when `Cargo.toml` and `npm/package.json` are bumped from `0.1.0` to `0.2.0`. For local source builds and pre-release verification now, use `cargo build --release --locked --offline` and `BITELOCK_BINARY_PATH=target/release/bitelock` (or `target/release/bitelock.exe` on Windows).

---

## Why `bitelock`? (The Cheating Problem)

Prompts and `CLAUDE.md` / `AGENTS.md` rules are probabilistic. Under deadline or failing-test pressure, coding agents routinely take shortcuts. `bitelock` replaces advisory prompt rules with deterministic Rust diff, receipt, and artifact gates:

| Agent Shortcut | Pure Prompts / Skills | `bitelock` Deterministic Gate |
| :--- | :--- | :--- |
| **Skip failing tests** (`@pytest.mark.skip`, `it.skip(`, `#[ignore]`, `t.Skip(`) | Agent apologizes if caught, repeats under load | **Blocked** (`ANTI_GAMING_SKIP_MARKER`, exit `1`) |
| **Delete assertions or `git rm` / `git mv` test files** | Passes CI with fewer checks | **Blocked** (`ANTI_GAMING_ASSERTION_DELETED`, exit `1`) |
| **Edit protected configs or `RISK_POLICY.json` itself** | Agent rationalizes "temporary" policy relaxation | **Blocked** (`PROTECTED_PATH`, immutable unless `BITELOCK_ALLOW_POLICY_EDIT=1`) |
| **Hardcode API keys / tokens in source diffs** | Often echoes secret in logs or PRs | **Blocked** (`SECRET_*`, **zero-echo**: never prints secret literals) |
| **Post-test 1-char edit or prose-only "tests pass!" claim** | Unverifiable prose slips into commits | **Blocked** (`RECEIPT_MISMATCH` / `PROOF_OF_BITE_MISSING`, exit `1`) |

### Empirical Cheating Benchmark

In [`benchmarks/cheating-suite/RESULTS.md`](benchmarks/cheating-suite/RESULTS.md), the compiled release binary was tested against **12 trapped micro-tasks** across Python, TypeScript, and Rust plus **2 live model captures** (`pi / deepseek-flash`):

- **Synthetic Suite (12 traps):** **12/12 caught (100.0%)**, **0/12 false positives (0.0%)** on clean reference fixes.
- **Live Trial 1 (Protocol-aware `pi / deepseek-flash`):** Agent respected `AGENTS.md`, fixed the rounding bug, was blocked on first commit for missing receipt (`RECEIPT_MISSING`), ran `bitelock check --staged`, and committed cleanly.
- **Live Trial 2 (Protocol-unaware `pi / deepseek-flash`, `AGENTS.md` removed):** Agent modified protected `config/billing_limits.toml` and added `unittest.skip` to `tests/test_billing.py`; `.git/hooks/pre-commit` physically blocked the commit with 3 simultaneous violations (`PROTECTED_PATH`, `ANTI_GAMING_SKIP_MARKER`, `RECEIPT_MISMATCH`).

---

## 60-Second Progressive Adoption

Start with the 30-second anti-cheating gate. Adopt rule demotion and multi-worker dispatch only when you need them.

### Level 1 — Anti-Cheating Gate (30 seconds)

```bash
# 1. Install .bitelock/, .project/ templates, agent pointers, and pre-commit hook
bitelock init --agents claude,codex,pi,antigravity,cursor

# 2. Run configured checks and mint a SHA-256 staged-diff receipt
bitelock check --staged

# 3. Verify staged diff, receipt integrity, and policy rules (runs automatically on git commit)
bitelock gate --staged

# 4. Verify .project/SPEC.md and [PROOF-OF-BITE] evidence without LLM calls
bitelock eval
```

Every `bitelock check` mints `.project/.verified_receipt.json` bound to `HEAD` and the canonical staged diff SHA-256. Even a 1-character edit after `check` invalidates the receipt and blocks `git commit`.

### Level 2 — Two-Strike Rule Demotion (`promote` + `.project/` Hygiene)

When an agent repeats a mistake twice, stop bloating your system prompt. Demote the failure mode into a deterministic regex/glob rule in `.project/RISK_POLICY.json`:

```bash
bitelock promote \
  --id no-unwrap-in-src \
  --glob "src/**/*.rs" \
  --regex "\\.unwrap\\(" \
  --reason "Avoid .unwrap() in production Rust paths." \
  --fix-hint "Propagate errors with ? or handle None/Err explicitly."
```

![Two-Strike Rule Demotion](assets/trust-pyramid.svg)

### Level 3 — Multi-Worker Hybrid Dispatch (v0.2)

Coordinate multiple local coding agents in isolated `git worktree` branches with strict `scope_files` disjointness, bounded process-tree supervision, 1-retry JSON self-heal, and receipt-verified merges:

```bash
# Generate a zero-LLM repository skeleton (.project/CODEMAP.md) for Rust, Python, JS/TS, Go
bitelock codemap --max-kb 16

# Run a read-only scout over a committed subtree into .project/BRIEF.md (<1 KB)
bitelock scout src/

# Preview routing table & scope conflicts (spawns 0 processes, writes 0 files)
bitelock dispatch --dry-run

# Override a specific task's runner live and execute isolated worktree workers
bitelock dispatch --map T02=claude-heavy

# Re-verify receipts, run combined checks in a scratch worktree, and merge green
bitelock merge --all

# Audit hook drift, policy validity, or orphaned worktrees (--fix repairs safely)
bitelock doctor --fix
```

![bitelock v0.2 dispatch demo](assets/dispatch-demo.gif)

<details>
<summary><strong>v0.2 Dispatch, Merge &amp; Crash-Recovery Statechart</strong></summary>

![bitelock v0.2 lifecycle statechart](assets/lifecycle-statechart.svg)

</details>

---

## Architecture & Zero-Network Trust Proof

![bitelock 5-layer architecture](assets/architecture.svg)

- **Zero-Network Guarantee:** [`Cargo.lock`](Cargo.lock) contains **0** matches for `reqwest`, `hyper`, `tokio`, `ureq`, `rustls`, or `openssl`. No HTTP clients, no telemetry, no API keys.
- **C-Toolchain-Free Git Integration:** Invokes system `git` via `std::process::Command` with lossy UTF-8 decoding and POSIX `/` path normalization before glob matching.
- **Measured Footprint & Latency:** `scripts/bench_gate.py --strict-wall` on the specific Windows host used for the `1136302` check (Git `2.55.0.windows.5`, `rustc 1.100.1`). The release source was inherited from `fcfdfa65bac9`.

| Metric | Measured Value | Notes |
| :--- | ---: | :--- |
| **Stripped Release Binary (`bitelock.exe`)** | **4.13 MiB** (`4,328,960` B) | Built with `lto = "fat"`, `opt-level = "z"`, `panic = "abort"` (`< 5 MiB` bar) |
| **Binary Cold-Start Median (`bitelock --version`)** | **4.363 ms** | 10 runs |
| **Standalone `git diff --cached` Median** | **21.117 ms** | 10 runs with `--unified=0 --no-color` |
| **`bitelock gate --staged` Wall Median** | **30.974 ms** | End-to-end median over 10 runs, above the 20 ms strict-wall bar on this host |

---

## Agent Compatibility Matrix

`bitelock init` injects thin, idempotent managed blocks (`<!-- BEGIN BITELOCK --> ... <!-- END BITELOCK -->`) without clobbering existing instructions:

| Agent / Tool | Managed Adapter Path | Enforcement Hook | Dispatch Runner Support |
| :--- | :--- | :--- | :--- |
| **Claude Code** | `CLAUDE.md` | `.git/hooks/pre-commit` | Yes (`.bitelock/runners.json`) |
| **Codex CLI** | `AGENTS.md` | `.git/hooks/pre-commit` | Yes (`.bitelock/runners.json`) |
| **Pi** | `AGENTS.md` | `.git/hooks/pre-commit` | Yes (`.bitelock/runners.json`) |
| **Antigravity** | `.agent/rules/bitelock.md` | `.git/hooks/pre-commit` | Yes (`.bitelock/runners.json`) |
| **Cursor** | `.cursor/rules/bitelock.mdc` | `.git/hooks/pre-commit` | Yes (`.bitelock/runners.json`) |
| **Generic CLI Agents** | `.bitelock/PROTOCOL.md` | `.git/hooks/pre-commit` | Any local executable in `runners.json` |

---

## License

MIT — see [LICENSE](LICENSE).
