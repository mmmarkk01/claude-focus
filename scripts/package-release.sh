#!/usr/bin/env bash
# Build a release tarball around an already-compiled binary.
#
# Usage: package-release.sh <binary> <arch> <outdir>
#   <binary>  the compiled claude-focus for <arch>
#   <arch>    x86_64 | aarch64 (goes in the file name)
#   <outdir>  where claude-focus-<arch>-linux.tar.gz is written
#
# The asset name has no version in it on purpose: it lets
# releases/latest/download/claude-focus-<arch>-linux.tar.gz always point at the
# newest release, which the README's install steps (and a future
# `claude-focus update`) rely on. Don't rename it.
#
# Layout (unpacks to ./claude-focus/):
#   install.sh  uninstall.sh   wrappers for scripts/*.sh
#   bin/claude-focus           prebuilt binary (install.sh skips cargo)
#   extension/  config/  scripts/  README.md  LICENSE (if present)  VERSION
#   THIRD-PARTY-LICENSES*      of what is compiled into the binary (asks cargo)
set -euo pipefail

if [ $# -ne 3 ]; then
    sed -n '2,7p' "$0" >&2
    exit 1
fi
BINARY="$1"
ARCH="$2"
OUTDIR="$3"
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

case "$ARCH" in
    x86_64|aarch64) ;;
    *) echo "package-release: unknown arch '$ARCH' (want x86_64 or aarch64)" >&2; exit 1 ;;
esac
[ -f "$BINARY" ] || { echo "package-release: no binary at $BINARY" >&2; exit 1; }

# RELEASE_VERSION overrides (tests build fake releases with other versions).
VERSION="${RELEASE_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$REPO/Cargo.toml" | head -n1)}"
[ -n "$VERSION" ] || { echo "package-release: can't read version from Cargo.toml" >&2; exit 1; }

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
D="$STAGE/claude-focus"
mkdir -p "$D/bin" "$D/extension" "$D/config" "$D/scripts"

install -m 755 "$BINARY" "$D/bin/claude-focus"
cp "$REPO"/extension/* "$D/extension/"
cp "$REPO/config/claude-focus.toml" "$D/config/"
install -m 755 "$REPO/scripts/install.sh" "$REPO/scripts/uninstall.sh" "$D/scripts/"
cp "$REPO/README.md" "$D/"
[ -f "$REPO/LICENSE" ] && cp "$REPO/LICENSE" "$D/"
"$REPO/scripts/third-party-licenses.py" "$ARCH" "$D"
echo "$VERSION" > "$D/VERSION"

for s in install uninstall; do
    cat > "$D/$s.sh" <<EOF
#!/usr/bin/env bash
exec "\$(dirname "\${BASH_SOURCE[0]}")/scripts/$s.sh" "\$@"
EOF
    chmod 755 "$D/$s.sh"
done

mkdir -p "$OUTDIR"
OUT="$OUTDIR/claude-focus-$ARCH-linux.tar.gz"
# Fixed owner/order/mtime so the same inputs give the same tarball.
tar -C "$STAGE" --sort=name --owner=0 --group=0 --numeric-owner \
    --mtime="@${SOURCE_DATE_EPOCH:-0}" -czf "$OUT" claude-focus
echo "$OUT"
