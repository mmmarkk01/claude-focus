#!/usr/bin/env bash
# Build the .deb and the .rpm from a release tarball, so that they have the same
# files in them. Needs nfpm on PATH (see install-nfpm.sh).
#
# Usage: package-native.sh <tarball> <arch> <outdir>
#   <tarball>  what package-release.sh made for <arch>
#   <arch>     x86_64 | aarch64 (goes in the file name)
#   <outdir>   where claude-focus-<arch>.deb and claude-focus-<arch>.rpm are written
#
# Like the tarball's, the names have no version in them, for links to
# releases/latest/download/. Don't rename them.
set -euo pipefail

if [ $# -ne 3 ]; then
    sed -n '5,8p' "$0" >&2
    exit 1
fi
TARBALL="$1"
ARCH="$2"
OUTDIR="$3"
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# The names of these that packaging/nfpm.yaml wants. nfpm turns them into each
# format's own.
case "$ARCH" in
    x86_64)  export GOARCH=amd64 ;;
    aarch64) export GOARCH=arm64 ;;
    *) echo "package-native: unknown arch '$ARCH' (want x86_64 or aarch64)" >&2; exit 1 ;;
esac

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
tar -C "$STAGE" -xzf "$TARBALL"
mkdir -p "$OUTDIR"
OUTDIR="$(cd "$OUTDIR" && pwd)"
cd "$STAGE/claude-focus"
cp -r "$REPO/packaging" .
VERSION="$(cat VERSION)"
export VERSION
# Fixed, so that the same tarball gives the same packages.
export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-0}"

for format in deb rpm; do
    echo "$format" > channel
    out="$OUTDIR/claude-focus-$ARCH.$format"
    nfpm package --config packaging/nfpm.yaml --packager "$format" --target "$out" >&2
    echo "$out"
done
