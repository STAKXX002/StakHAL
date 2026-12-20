#!/usr/bin/env bash
set -euo pipefail

DRY_RUN=0
PUBKEY_ARG=""

usage() {
    cat <<'EOF'
Usage: deploy/install.sh [--dry-run] [--pubkey PATH]

Idempotent installer for stakhal-agent on Raspberry Pi 4. Run from the unpacked
bundle directory containing stakhal-cli, stakhal-agent, deploy/, and
(optionally) minisign.pub.

Options:
  --dry-run       Print actions without making changes.
  --pubkey PATH   Path to minisign.pub (defaults to ./minisign.pub in bundle).
  -h, --help      Show this help message.

This script NEVER overwrites existing /etc/stakhal-agent/config.toml or
/etc/stakhal-agent/project/stakhal.toml, and NEVER enables or starts systemd.
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --dry-run)
            DRY_RUN=1
            shift
            ;;
        --pubkey)
            if [[ $# -lt 2 ]]; then
                echo "error: --pubkey requires a path argument" >&2
                exit 1
            fi
            PUBKEY_ARG="$2"
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "error: unknown option '$1'" >&2
            usage >&2
            exit 1
            ;;
    esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BUNDLE_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

TARGET_USER="${SUDO_USER:-$(id -un)}"
TARGET_GROUP="$(id -gn "$TARGET_USER")"

BIN_DIR="/usr/local/bin"
ETC_DIR="/etc/stakhal-agent"
PROJECT_DIR="$ETC_DIR/project"
STATE_DIR="/var/lib/stakhal-agent"

CLI_SRC="$BUNDLE_DIR/stakhal-cli"
AGENT_SRC="$BUNDLE_DIR/stakhal-agent"
CFG_SRC="$SCRIPT_DIR/config.example.toml"
PROJ_SRC="$SCRIPT_DIR/project/stakhal.toml"

if [[ -n "$PUBKEY_ARG" ]]; then
    PUBKEY_SRC="$PUBKEY_ARG"
else
    PUBKEY_SRC="$BUNDLE_DIR/minisign.pub"
fi

# Validate required bundle files exist.
for req in "$CLI_SRC" "$AGENT_SRC" "$CFG_SRC" "$PROJ_SRC"; do
    if [[ ! -f "$req" ]]; then
        echo "error: required bundle file not found: $req" >&2
        echo "Run deploy/install.sh from the unpacked bundle directory created by deploy/make-bundle.sh." >&2
        exit 1
    fi
done

# Validate minisign.pub and refuse PLACEHOLDER keys.
PUBKEY_DST="$ETC_DIR/minisign.pub"
if [[ -f "$PUBKEY_SRC" ]]; then
    if grep -qi 'PLACEHOLDER' "$PUBKEY_SRC"; then
        echo "error: refusing to install placeholder public key from '$PUBKEY_SRC'" >&2
        echo "Replace it with the real owner minisign.pub before installing." >&2
        exit 1
    fi
    HAVE_PUBKEY_SRC=1
else
    HAVE_PUBKEY_SRC=0
    if [[ -f "$PUBKEY_DST" ]]; then
        if grep -qi 'PLACEHOLDER' "$PUBKEY_DST"; then
            echo "error: existing '$PUBKEY_DST' contains PLACEHOLDER; replace it with the real owner minisign.pub" >&2
            exit 1
        fi
    else
        echo "error: no minisign.pub found at '$PUBKEY_SRC' and none installed at '$PUBKEY_DST'" >&2
        echo "Include minisign.pub when running deploy/make-bundle.sh, or pass --pubkey PATH." >&2
        exit 1
    fi
fi

# Helper to execute privileged commands (or print them under --dry-run).
run_root() {
    if [[ "$DRY_RUN" -eq 1 ]]; then
        if [[ "$(id -u)" -ne 0 ]]; then
            echo "[dry-run] sudo $*"
        else
            echo "[dry-run] $*"
        fi
        return 0
    fi
    if [[ "$(id -u)" -ne 0 ]]; then
        sudo "$@"
    else
        "$@"
    fi
}

install_if_absent() {
    local src="$1"
    local dst="$2"
    local mode="$3"

    if [[ -e "$dst" ]]; then
        if cmp -s "$src" "$dst" 2>/dev/null; then
            echo "Keeping existing $dst (matches bundle)."
        else
            echo "Keeping existing $dst (will NOT overwrite; differs from bundle)."
            echo "  Inspect differences with: diff -u $dst $src"
        fi
    else
        run_root install -m "$mode" "$src" "$dst"
    fi
}

echo "Installing stakhal-agent for user '$TARGET_USER' (group '$TARGET_GROUP')..."
if [[ "$DRY_RUN" -eq 1 ]]; then
    echo "Mode: --dry-run (no changes will be made)"
fi

# 1. Install binaries.
run_root install -m 0755 "$CLI_SRC" "$BIN_DIR/stakhal-cli"
run_root install -m 0755 "$AGENT_SRC" "$BIN_DIR/stakhal-agent"

# 2. Create config directories and install config files only if absent.
run_root install -d -m 0755 "$PROJECT_DIR"
install_if_absent "$CFG_SRC" "$ETC_DIR/config.toml" 0644
install_if_absent "$PROJ_SRC" "$PROJECT_DIR/stakhal.toml" 0644

# 3. Install minisign.pub (already verified non-placeholder).
if [[ "$HAVE_PUBKEY_SRC" -eq 1 ]]; then
    if [[ -e "$PUBKEY_DST" ]] && cmp -s "$PUBKEY_SRC" "$PUBKEY_DST" 2>/dev/null; then
        echo "Keeping existing $PUBKEY_DST (matches bundle)."
    else
        run_root install -m 0644 "$PUBKEY_SRC" "$PUBKEY_DST"
    fi
else
    echo "Keeping existing $PUBKEY_DST."
fi

# 4. Create state directory owned by invoking user.
run_root install -d -o "$TARGET_USER" -g "$TARGET_GROUP" -m 0750 "$STATE_DIR"

# 5. Environment checks (warnings only; never enable/start systemd).
echo ""
echo "Running host checks..."
WARNINGS=0

warn() {
    echo "  [WARN] $1"
    WARNINGS=$((WARNINGS + 1))
}

ok() {
    echo "  [OK]   $1"
}

if command -v st-flash >/dev/null 2>&1; then
    ok "st-flash found at $(command -v st-flash)"
else
    warn "st-flash not found on PATH (install stlink-tools)"
fi

USER_GROUPS=" $(id -nG "$TARGET_USER") "
for grp in dialout gpio; do
    if [[ "$USER_GROUPS" == *" $grp "* ]]; then
        ok "user '$TARGET_USER' is in group '$grp'"
    else
        warn "user '$TARGET_USER' is NOT in group '$grp' (add with: sudo usermod -aG $grp $TARGET_USER)"
    fi
done

if command -v timedatectl >/dev/null 2>&1; then
    NTP_SYNC="$(timedatectl show -p NTPSynchronized --value 2>/dev/null || true)"
    if [[ "$NTP_SYNC" == "yes" ]]; then
        ok "system clock is synchronized (timedatectl)"
    elif [[ -z "$NTP_SYNC" ]] && timedatectl status 2>/dev/null | grep -qi "System clock synchronized: yes"; then
        ok "system clock is synchronized (timedatectl)"
    else
        warn "system clock does NOT appear synchronized (check: timedatectl status)"
    fi
else
    warn "timedatectl not found; verify system clock synchronization manually"
fi

SERIAL_DEV="/dev/serial0"
if [[ -e "$SERIAL_DEV" ]]; then
    if command -v fuser >/dev/null 2>&1; then
        HOLDERS="$(fuser "$SERIAL_DEV" 2>/dev/null || true)"
        if [[ -n "$HOLDERS" ]]; then
            warn "$SERIAL_DEV is currently held by PID(s): $HOLDERS (stop picocom/StakHAL/other readers)"
        else
            ok "nothing holds $SERIAL_DEV"
        fi
    elif command -v lsof >/dev/null 2>&1; then
        if lsof "$SERIAL_DEV" >/dev/null 2>&1; then
            warn "$SERIAL_DEV is currently open by another process (check: lsof $SERIAL_DEV)"
        else
            ok "nothing holds $SERIAL_DEV"
        fi
    else
        warn "neither fuser nor lsof installed; verify manually that nothing holds $SERIAL_DEV"
    fi
else
    warn "$SERIAL_DEV does not exist (enable UART in Raspberry Pi config if using GPIO UART)"
fi

echo ""
if [[ "$WARNINGS" -gt 0 ]]; then
    echo "Completed with $WARNINGS warning(s). Address them before bring-up."
else
    echo "All host checks passed."
fi

cat <<EOF

Next commands (run as '$TARGET_USER', NOT root; systemd service was NOT enabled or started):
  1. Verify a downloaded release bundle offline:
       stakhal-agent verify-release /path/to/downloaded-release-dir
  2. Seed last-good with the firmware currently running on the board:
       stakhal-agent adopt --artifact firmware-vX.Y.Z.bin --tag vX.Y.Z \\
         --manifest manifest.json --signature manifest.json.minisig
  3. Poll GitHub once without flashing:
       stakhal-agent check
  4. Apply a newer verified release interactively (requires a release newer than installed):
       stakhal-agent apply
  5. Check agent status:
       stakhal-agent status
  6. Only after bring-up succeeds, install and enable the systemd service:
       sudo install -m 0644 deploy/stakhal-agent.service /etc/systemd/system/stakhal-agent.service
       sudo systemctl daemon-reload
       sudo systemctl enable --now stakhal-agent.service
EOF
