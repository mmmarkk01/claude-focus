#!/usr/bin/env bash
# Download nfpm, which builds the .deb and the .rpm (see package-native.sh).
#
# Usage: install-nfpm.sh <dir>
#   <dir>  where nfpm is written
#
# For a newer version, take the hashes from checksums.txt in its release.
set -euo pipefail

VERSION=2.49.2
case "$(uname -m)" in
    x86_64)  arch=x86_64 sum=494554fc9105c0bcea5c5e8e6cb9b4ac155ff5b22f27501c9e9e8d8803ca1c15 ;;
    aarch64) arch=arm64  sum=c8fbda66464c76d0dff238ac6edbca5d818c14b333a10611f7dd9a492b7cefde ;;
    *) echo "install-nfpm: no nfpm for $(uname -m)" >&2; exit 1 ;;
esac

if [ $# -ne 1 ]; then
    sed -n '4,5p' "$0" >&2
    exit 1
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
curl -fsSL --retry 3 -o "$tmp/nfpm.tar.gz" \
    "https://github.com/goreleaser/nfpm/releases/download/v$VERSION/nfpm_${VERSION}_Linux_$arch.tar.gz"
echo "$sum  $tmp/nfpm.tar.gz" | sha256sum --check --quiet
mkdir -p "$1"
tar -C "$1" -xzf "$tmp/nfpm.tar.gz" nfpm
"$1/nfpm" --version | sed -n 's/^GitVersion: */nfpm /p'
