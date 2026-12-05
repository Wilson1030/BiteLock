# bitelock (npm wrapper)

Thin cross-platform `npx bitelock` launcher for the zero-network Rust `bitelock` CLI.

## Usage

```bash
npx bitelock --version
npx bitelock init --agents grok,claude,codex
npx bitelock gate --staged
```

## Supported Platforms

- `darwin` (`arm64`, `x64`) -> `aarch64-apple-darwin`, `x86_64-apple-darwin`
- `linux` (`x64`, `arm64`) -> `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`
- `win32` (`x64`) -> `x86_64-pc-windows-msvc`

## Environment Overrides

- `BITELOCK_BINARY_PATH`: Path to a local `bitelock` binary. When set, skips all network downloads and executes the local binary directly.
- `BITELOCK_RELEASE_BASE_URL`: Optional mirror URL for release archives and `.sha256` checksums.

## Security

- Zero npm runtime dependencies (`dependencies: {}`).
- Release archives are verified against their `.sha256` checksum before extraction and execution.
