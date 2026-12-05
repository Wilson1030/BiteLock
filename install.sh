#!/bin/sh
(
set -eu

BITELOCK_VERSION="${BITELOCK_VERSION:-v0.2.1}"
BITELOCK_BASE_URL="${BITELOCK_BASE_URL:-https://github.com/Wilson1030/bitelock/releases/download/${BITELOCK_VERSION}}"
BITELOCK_INSTALL_DIR="${BITELOCK_INSTALL_DIR:-$HOME/.local/bin}"

case "$(uname -s)" in
    Linux) platform=unknown-linux-gnu ;;
    Darwin) platform=apple-darwin ;;
    *) printf '%s\n' 'bitelock supports Linux and macOS with this installer.' >&2; exit 1 ;;
esac
case "$(uname -m)" in
    x86_64|amd64) arch=x86_64 ;;
    aarch64|arm64) arch=aarch64 ;;
    *) printf '%s\n' 'bitelock supports x86_64 and aarch64 with this installer.' >&2; exit 1 ;;
esac

stem="bitelock-${BITELOCK_VERSION}-${arch}-${platform}"
archive="${stem}.tar.gz"
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' 0
trap 'exit 1' HUP INT TERM

curl -fsSL --globoff -o "$tmp/archive.tar.gz" "${BITELOCK_BASE_URL%/}/$archive"
curl -fsSL --globoff -o "$tmp/SHA256SUMS.txt" "${BITELOCK_BASE_URL%/}/SHA256SUMS.txt"

# CHANGED: Select exactly one checksum for the full release filename.
if ! digest=$(LC_ALL=C ARCHIVE="$archive" awk '
    { sub(/\r$/, "") }
    match($0, /^[^[:space:]]+ [ *]/) && substr($0, RLENGTH + 1) == ENVIRON["ARCHIVE"] {
        count++
        hash = $1
    }
    END {
        if (count != 1 || length(hash) != 64 || hash ~ /[^0-9a-fA-F]/) exit 1
        print tolower(hash)
    }
' "$tmp/SHA256SUMS.txt"); then
    printf 'Expected exactly one SHA-256 entry for %s in SHA256SUMS.txt.\n' "$archive" >&2
    exit 1
fi

(
    cd "$tmp"
    if command -v sha256sum >/dev/null 2>&1; then
        printf '%s  archive.tar.gz\n' "$digest" | sha256sum -c -
    else
        printf '%s  archive.tar.gz\n' "$digest" | shasum -a 256 -c -
    fi
) || {
    printf 'SHA-256 verification failed for %s.\n' "$archive" >&2
    exit 1
}

tar -xzf "$tmp/archive.tar.gz" -C "$tmp" -- "$stem/bitelock"
chmod +x -- "$tmp/$stem/bitelock"
mkdir -p -- "$BITELOCK_INSTALL_DIR"
mv -f -- "$tmp/$stem/bitelock" "$BITELOCK_INSTALL_DIR/"
printf 'Installed bitelock to %s/bitelock\n' "$BITELOCK_INSTALL_DIR"
case ":$PATH:" in
    *":$BITELOCK_INSTALL_DIR:"*) ;;
    *) printf 'Add %s to PATH to run bitelock by name.\n' "$BITELOCK_INSTALL_DIR" ;;
esac
)
