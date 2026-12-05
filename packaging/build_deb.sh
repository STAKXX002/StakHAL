#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

PKG_NAME="stakhal"
PKG_VERSION="${1:-$(grep -m 1 '^version =' "${REPO_ROOT}/stakhal-ui/Cargo.toml" | cut -d '"' -f 2 || echo '0.1.0')}"
# Remove leading 'v' if present (e.g. v0.1.0 -> 0.1.0)
PKG_VERSION="${PKG_VERSION#v}"
PKG_ARCH="amd64"
DEB_NAME="${PKG_NAME}_${PKG_VERSION}_${PKG_ARCH}"

echo "============================================================"
echo "[DEB] Building StakHAL Debian Package: ${DEB_NAME}.deb"
echo "============================================================"

# 1. Build optimized release binary
cd "${REPO_ROOT}"
# rustc evaluates --remap-path-prefix from last to first (last match wins),
# so $HOME goes first as the catch-all fallback and narrower prefixes follow.
REMAP_FLAGS="--remap-path-prefix=${HOME}=/home/user"
REMAP_FLAGS="${REMAP_FLAGS} --remap-path-prefix=${PWD}=/src"
REMAP_FLAGS="${REMAP_FLAGS} --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"
REMAP_FLAGS="${REMAP_FLAGS} --remap-path-prefix=${RUSTUP_HOME:-$HOME/.rustup}=/rustup"
export RUSTFLAGS="${RUSTFLAGS:+${RUSTFLAGS} }${REMAP_FLAGS}"
export CFLAGS="${CFLAGS:+${CFLAGS} }-ffile-prefix-map=${HOME}=/home/user -ffile-prefix-map=${CARGO_HOME:-$HOME/.cargo}=/cargo -ffile-prefix-map=${PWD}=/src"

echo "--> Compiling release binary with Cargo..."
cargo build --release -p stakhal-ui

BIN_SRC="${REPO_ROOT}/target/release/stakhal-ui"
if [ ! -f "${BIN_SRC}" ]; then
    echo "[ERROR] Release binary not found at ${BIN_SRC}"
    exit 1
fi

# 2. Prepare staging directory structure
STAGE_DIR="${REPO_ROOT}/target/deb_staging/${DEB_NAME}"
rm -rf "${STAGE_DIR}"
mkdir -p "${STAGE_DIR}/DEBIAN"
mkdir -p "${STAGE_DIR}/usr/bin"
mkdir -p "${STAGE_DIR}/usr/share/applications"
mkdir -p "${STAGE_DIR}/usr/share/icons/hicolor/scalable/apps"
mkdir -p "${STAGE_DIR}/usr/share/doc/${PKG_NAME}"

# 3. Copy binary (installed as `stakhal` on PATH)
cp "${BIN_SRC}" "${STAGE_DIR}/usr/bin/stakhal"
chmod 755 "${STAGE_DIR}/usr/bin/stakhal"

# 4. Copy desktop entry and icon
cp "${SCRIPT_DIR}/stakhal.desktop" "${STAGE_DIR}/usr/share/applications/stakhal.desktop"
chmod 644 "${STAGE_DIR}/usr/share/applications/stakhal.desktop"

cp "${SCRIPT_DIR}/stakhal.svg" "${STAGE_DIR}/usr/share/icons/hicolor/scalable/apps/stakhal.svg"
chmod 644 "${STAGE_DIR}/usr/share/icons/hicolor/scalable/apps/stakhal.svg"

# 5. Copy license & changelog
cp "${REPO_ROOT}/LICENSE" "${STAGE_DIR}/usr/share/doc/${PKG_NAME}/copyright"
chmod 644 "${STAGE_DIR}/usr/share/doc/${PKG_NAME}/copyright"

# Resolve runtime Depends via dpkg-shlibdeps when available, enforcing the
# minimum versions required by Cargo features (gtk4 v4_14, libadwaita v1_5,
# sourceview5 v5_12) and serialport's libudev1 dependency.
compute_deb_depends() {
    local bin_path="$1"
    local raw_deps=""

    if command -v dpkg-shlibdeps >/dev/null 2>&1; then
        local shlib_tmp
        shlib_tmp="$(mktemp -d)"
        mkdir -p "${shlib_tmp}/debian"
        printf 'Source: %s\n\nPackage: %s\nArchitecture: %s\n' \
            "${PKG_NAME}" "${PKG_NAME}" "${PKG_ARCH}" > "${shlib_tmp}/debian/control"
        raw_deps="$(
            cd "${shlib_tmp}" && \
            dpkg-shlibdeps -O "${bin_path}" 2>/dev/null | sed -n 's/^shlibs:Depends=//p' || true
        )"
        rm -rf "${shlib_tmp}"
    fi

    if [ -z "${raw_deps}" ]; then
        echo "libc6 (>= 2.34), libgtk-4-1 (>= 4.14.0), libadwaita-1-0 (>= 1.5.0), libgtksourceview-5-0 (>= 5.12.0), libudev1"
        return 0
    fi

    local -a deps=()
    local IFS=','
    read -ra raw_items <<< "${raw_deps}"
    local item
    for item in "${raw_items[@]}"; do
        item="${item#"${item%%[![:space:]]*}"}"
        item="${item%"${item##*[![:space:]]}"}"
        if [ -n "${item}" ]; then
            deps+=("${item}")
        fi
    done

    enforce_min_dep() {
        local pkg="$1"
        local min_ver="$2"
        local i pkg_entry existing_ver
        for i in "${!deps[@]}"; do
            pkg_entry="${deps[$i]}"
            if [[ "${pkg_entry}" == "${pkg}" || "${pkg_entry}" == "${pkg} "* ]]; then
                if [ -n "${min_ver}" ]; then
                    local ver_re='>=[[:space:]]*([^)[:space:]]+)'
                    if [[ "${pkg_entry}" =~ ${ver_re} ]]; then
                        existing_ver="${BASH_REMATCH[1]}"
                        if command -v dpkg >/dev/null 2>&1 && \
                           dpkg --compare-versions "${existing_ver}" lt "${min_ver}"; then
                            deps[$i]="${pkg} (>= ${min_ver})"
                        fi
                    else
                        deps[$i]="${pkg} (>= ${min_ver})"
                    fi
                fi
                return 0
            fi
        done
        if [ -n "${min_ver}" ]; then
            deps+=("${pkg} (>= ${min_ver})")
        else
            deps+=("${pkg}")
        fi
    }

    enforce_min_dep "libc6" "2.34"
    enforce_min_dep "libgtk-4-1" "4.14.0"
    enforce_min_dep "libadwaita-1-0" "1.5.0"
    enforce_min_dep "libgtksourceview-5-0" "5.12.0"
    enforce_min_dep "libudev1" ""

    local out=""
    for item in "${deps[@]}"; do
        if [ -z "${out}" ]; then
            out="${item}"
        else
            out="${out}, ${item}"
        fi
    done
    echo "${out}"
}

# 6. Generate DEBIAN/control file
INSTALLED_SIZE=$(du -sk "${STAGE_DIR}/usr" | cut -f1)
DEB_DEPENDS="$(compute_deb_depends "${STAGE_DIR}/usr/bin/stakhal")"

cat <<CONTROL > "${STAGE_DIR}/DEBIAN/control"
Package: ${PKG_NAME}
Version: ${PKG_VERSION}
Section: embedded
Priority: optional
Architecture: ${PKG_ARCH}
Installed-Size: ${INSTALLED_SIZE}
Maintainer: STAKXX002 <contact@stakhal.dev>
Depends: ${DEB_DEPENDS}
Recommends: stlink-tools, cmake, ninja-build, fonts-jetbrains-mono, fonts-ibm-plex
Suggests: gcc-arm-none-eabi, libnewlib-arm-none-eabi
Description: Hardware Abstraction Inspector & Firmware Workbench for STM32
 StakHAL is a native developer workbench for STM32 embedded firmware.
 It inspects STM32CubeMX hardware configurations, visualizes application
 state machines with Sugiyama swimlane layouts and pinout connectors, and
 provides an integrated, non-blocking one-click Build & Flash toolchain
 supporting Makefile, CMake, and Ninja projects.
CONTROL

chmod 644 "${STAGE_DIR}/DEBIAN/control"
chmod 755 "${STAGE_DIR}/DEBIAN"

# 7. Post-install and Post-remove triggers (cache & desktop updates)
cat <<'POSTINST' > "${STAGE_DIR}/DEBIAN/postinst"
#!/bin/sh
set -e
if [ "$1" = "configure" ]; then
    if which update-desktop-database >/dev/null 2>&1; then
        update-desktop-database -q /usr/share/applications || true
    fi
    if which gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -q /usr/share/icons/hicolor || true
    fi
fi
exit 0
POSTINST
chmod 755 "${STAGE_DIR}/DEBIAN/postinst"

cat <<'POSTRM' > "${STAGE_DIR}/DEBIAN/postrm"
#!/bin/sh
set -e
if which update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if which gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q /usr/share/icons/hicolor || true
fi
exit 0
POSTRM
chmod 755 "${STAGE_DIR}/DEBIAN/postrm"

# 8. Build Debian package using dpkg-deb
DIST_DIR="${REPO_ROOT}/dist"
mkdir -p "${DIST_DIR}"
OUTPUT_DEB="${DIST_DIR}/${DEB_NAME}.deb"

echo "--> Packaging with dpkg-deb..."
dpkg-deb --build --root-owner-group "${STAGE_DIR}" "${OUTPUT_DEB}"

echo "============================================================"
echo "[SUCCESS] Generated: ${OUTPUT_DEB}"
ls -lh "${OUTPUT_DEB}"
echo "============================================================"
