#!/usr/bin/env bash
set -euo pipefail

TARGET="aarch64-unknown-linux-gnu"
DEFAULT_LINKER="aarch64-linux-gnu-gcc"

usage() {
    cat <<'EOF'
Usage: deploy/make-bundle.sh [minisign.pub]

Builds release aarch64 binaries for stakhal-cli and stakhal-agent and packages
them into target/stakhal-agent-bundle.tar.gz along with the deploy/ directory.

If a path to minisign.pub is provided, it is copied into the bundle root as
minisign.pub so deploy/install.sh can install it automatically.
EOF
}

PUBKEY_SRC=""
if [[ $# -gt 1 ]]; then
    echo "error: expected at most one argument (path to minisign.pub)" >&2
    usage >&2
    exit 1
fi
if [[ $# -eq 1 ]]; then
    case "$1" in
        -h|--help)
            usage
            exit 0
            ;;
        -*)
            echo "error: unknown option '$1'" >&2
            usage >&2
            exit 1
            ;;
        *)
            PUBKEY_SRC="$1"
            ;;
    esac
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
OUT_TAR="$REPO_ROOT/target/stakhal-agent-bundle.tar.gz"

if [[ -n "$PUBKEY_SRC" ]]; then
    if [[ ! -f "$PUBKEY_SRC" ]]; then
        echo "error: minisign public key file not found: $PUBKEY_SRC" >&2
        exit 1
    fi
fi

# Verify Rust target is installed.
if ! command -v rustup >/dev/null 2>&1; then
    echo "error: 'rustup' not found on PATH; cannot verify Rust target '$TARGET'" >&2
    exit 1
fi
if ! rustup target list --installed | grep -Fxq "$TARGET"; then
    echo "error: Rust target '$TARGET' is not installed." >&2
    echo "Install it with: rustup target add $TARGET" >&2
    exit 1
fi

# Verify cross-linker is installed.
LINKER="${CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER:-$DEFAULT_LINKER}"
if ! command -v "$LINKER" >/dev/null 2>&1; then
    echo "error: cross-linker '$LINKER' not found on PATH." >&2
    echo "On Debian/Ubuntu, install it with: sudo apt install gcc-aarch64-linux-gnu" >&2
    exit 1
fi

echo "Building stakhal-cli and stakhal-agent for $TARGET (release)..."
cargo build --manifest-path "$REPO_ROOT/Cargo.toml" \
    --release \
    -p stakhal-cli \
    -p stakhal-agent \
    --target "$TARGET"

BIN_DIR="$REPO_ROOT/target/$TARGET/release"
CLI_BIN="$BIN_DIR/stakhal-cli"
AGENT_BIN="$BIN_DIR/stakhal-agent"

for bin in "$CLI_BIN" "$AGENT_BIN"; do
    if [[ ! -x "$bin" ]]; then
        echo "error: expected built binary not found or not executable: $bin" >&2
        exit 1
    fi
done

STAGE_DIR="$(mktemp -d)"
cleanup() {
    rm -rf "$STAGE_DIR"
}
trap cleanup EXIT

install -m 0755 "$CLI_BIN" "$STAGE_DIR/stakhal-cli"
install -m 0755 "$AGENT_BIN" "$STAGE_DIR/stakhal-agent"
cp -a "$REPO_ROOT/deploy" "$STAGE_DIR/deploy"

ENTRIES=("stakhal-cli" "stakhal-agent" "deploy")
if [[ -n "$PUBKEY_SRC" ]]; then
    install -m 0644 "$PUBKEY_SRC" "$STAGE_DIR/minisign.pub"
    ENTRIES+=("minisign.pub")
fi

mkdir -p "$(dirname "$OUT_TAR")"
tar -czf "$OUT_TAR" -C "$STAGE_DIR" "${ENTRIES[@]}"

echo "Created bundle: $OUT_TAR"
echo "Contents:"
tar -tzf "$OUT_TAR" | sed 's/^/  /'
