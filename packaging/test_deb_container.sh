#!/usr/bin/env bash
# Install-test a StakHAL .deb in clean Ubuntu containers.
# Usage: packaging/test_deb_container.sh <path/to/stakhal.deb> [release ...]
# Default releases: 22.04 24.04
# Env: KEEP_IMAGES=1 keeps images this script pulled (default: remove them).
# Only a temp copy of the .deb is mounted into the container.
set -euo pipefail

if [ "$#" -lt 1 ]; then
    echo "usage: $0 <path/to/stakhal.deb> [release ...]" >&2
    exit 2
fi

deb="$(realpath "$1")"
shift
[ -f "$deb" ] || { echo "not found: $deb" >&2; exit 2; }

releases=("$@")
if [ "${#releases[@]}" -eq 0 ]; then
    releases=(22.04 24.04)
fi

DOCKER="docker"
if ! docker info >/dev/null 2>&1; then
    DOCKER="sudo docker"
fi

stage="$(mktemp -d)"
cp "$deb" "$stage/stakhal.deb"
chmod 755 "$stage"
chmod 644 "$stage/stakhal.deb"

pulled=()

cleanup() {
    rm -rf "$stage"
    if [ "${KEEP_IMAGES:-0}" != "1" ]; then
        for img in "${pulled[@]:-}"; do
            if [ -n "$img" ]; then
                $DOCKER rmi "$img" >/dev/null 2>&1 || true
            fi
        done
    fi
}
trap cleanup EXIT
trap 'exit 130' INT TERM

fail=0
for rel in "${releases[@]}"; do
    img="ubuntu:$rel"
    if ! $DOCKER image inspect "$img" >/dev/null 2>&1; then
        echo "== pulling $img"
        $DOCKER pull "$img"
        pulled+=("$img")
    fi

    echo "== testing on $img"
    if $DOCKER run --rm \
        -v "$stage":/w:ro \
        -e DEBIAN_FRONTEND=noninteractive \
        "$img" bash -euc '
            echo "Depends: $(dpkg-deb -f /w/stakhal.deb Depends)"
            apt-get update -qq
            apt-get install -y /w/stakhal.deb
            missing=$(ldd /usr/bin/stakhal | grep "not found" || true)
            if [ -n "$missing" ]; then
                echo "MISSING LIBS:"
                echo "$missing"
                exit 1
            fi
            stakhal --help
        '; then
        echo "PASS $img"
    else
        echo "FAIL $img"
        fail=1
    fi
done

exit "$fail"