#!/usr/bin/env bash
# Install the .deb and the .rpm in clean containers, use them as a normal user,
# and remove them again. Needs docker, and packages for this machine's CPU.
#
# Usage: test_packages.sh <dir>
#   <dir>  has claude-focus-<arch>.deb and claude-focus-<arch>.rpm
set -euo pipefail

if [ "${1:-}" != --inside ]; then
    [ $# -eq 1 ] || { sed -n '5,6p' "$0" >&2; exit 1; }
    dir="$(cd "$1" && pwd)"
    self="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/${BASH_SOURCE[0]##*/}"
    logs="$(mktemp -d)"
    trap 'rm -rf "$logs"' EXIT
    try() {
        docker run --rm -v "$dir:/dist:ro" -v "$self:/test.sh:ro" "$1" \
            bash /test.sh --inside "$2" >"$logs/$2" 2>&1
    }
    try ubuntu:latest deb & deb=$!
    try fedora:latest rpm & rpm=$!
    failed=0
    wait "$deb" || { failed=1; echo "The .deb failed on Ubuntu." >&2; }
    wait "$rpm" || { failed=1; echo "The .rpm failed on Fedora." >&2; }
    for format in deb rpm; do
        echo "== .$format"
        if [ "$failed" -eq 0 ]; then grep '^ok' "$logs/$format"; else cat "$logs/$format"; fi
    done
    exit "$failed"
fi

# ---- In the container, as root ------------------------------------------------

format="$2"
package="/dist/claude-focus-$(uname -m).$format"
if [ "$format" = deb ]; then
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -q
    install=(apt-get install -qy --no-install-recommends "$package")
    remove=(apt-get remove -qy claude-focus)
    by_hand="sudo apt install ./claude-focus-$(uname -m).deb"
else
    install=(dnf install -qy --setopt=install_weak_deps=False "$package")
    remove=(dnf remove -qy claude-focus)
    by_hand="sudo dnf install https://"
fi

# has <what> <text> <part of it>
has() {
    case "$2" in
        *"$3"*) echo "ok: $1" ;;
        *) printf 'FAILED: %s\nmissing: %s\nin: %s\n' "$1" "$3" "$2" >&2; exit 1 ;;
    esac
}

"${install[@]}"
has "comes with notify-send" "$(command -v notify-send)" /notify-send

useradd -m tester
# Fedora's image has no su or runuser.
as_user() { chroot --userspec=tester:tester / env -C /home/tester HOME=/home/tester "$@"; }
# Where Claude Code's own installer puts it. Setup asks it for its version.
as_user mkdir -p .local/bin
as_user tee .local/bin/claude >/dev/null <<<$'#!/bin/sh\necho "2.1.200 (Claude Code)"'
as_user chmod +x .local/bin/claude
settings=/home/tester/.claude/settings.json

has "runs" "$(as_user claude-focus --version)" "claude-focus "
has "setup adds the hooks" "$(as_user claude-focus setup)" "PermissionRequest hook added"
has "the hooks run the package's" "$(cat "$settings")" '"command": "/usr/bin/claude-focus"'
has "makes the user's config" "$(as_user claude-focus config)" "# /home/tester/.config/claude-focus/config.toml"
as_user /usr/bin/claude-focus <<<'{"hook_event_name":"Notification","notification_type":"permission_prompt"}'
has "doctor finds the hooks" "$(as_user claude-focus doctor || true)" "[PASS] Notification hook registered"
has "refuses to replace itself" "$(as_user claude-focus update --force 2>&1 || true)" "$by_hand"
has "no setup with sudo" "$(SUDO_USER=tester claude-focus setup 2>&1 || true)" "without sudo"
[ ! -e /root/.claude ]

as_user claude-focus setup --remove
has "setup --remove leaves no hooks" "$(tr -d ' \n' <"$settings")" '{}'
"${remove[@]}"
left="$(find /usr /etc /var/lib -path '*claude*focus*' -o -name 'focus-by-pid*' | grep -v '^/var/lib/\(dpkg\|rpm\|dnf\)' || true)"
has "leaves no files [$left]" "[$left]" "[]"
