#!/usr/bin/env bash
set -euo pipefail

# The same as in install.sh, to find what that installed.
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_DIR="${PROJECT_DIR:-$(dirname "$SCRIPT_DIR")}"
BIN_DIR="${BIN_DIR:-$HOME/.local/bin}"
EXT_DIR="${EXT_DIR:-$HOME/.local/share/gnome-shell/extensions/focus-by-pid@claude.local}"
CONFIG_DIR="${CONFIG_DIR:-${XDG_CONFIG_HOME:-$HOME/.config}/claude-focus}"
SETTINGS_FILE="${SETTINGS_FILE:-$HOME/.claude/settings.json}"

# Before anything is deleted: Claude Code reports an error for each hook whose
# binary is gone. If this fails, everything stays.
remove_hooks() {
    echo "==> Removing hooks from Claude Code settings..."
    local bin
    # A release's own binary first, since the installed one can be older. A version
    # that doesn't know the command shows its help and exits 0.
    for bin in "$PROJECT_DIR/bin/claude-focus" "$BIN_DIR/claude-focus" "$PROJECT_DIR/target/release/claude-focus"; do
        if [[ "$("$bin" hooks 2>&1)" == *"hooks uninstall"* ]]; then
            "$bin" hooks uninstall "$SETTINGS_FILE" "$BIN_DIR/claude-focus"
            return
        fi
    done
    if grep -qs "/claude-focus\"" "$SETTINGS_FILE"; then
        echo "    ERROR: found no claude-focus that can remove its hooks from $SETTINGS_FILE." >&2
        echo "    Nothing was removed. Install this version first, then try again:" >&2
        echo "    $PROJECT_DIR/scripts/install.sh --bin" >&2
        exit 1
    fi
    echo "    Hook not found, skipping"
}
remove_hooks

echo "==> Disabling GNOME Shell extension..."
if command -v gnome-extensions &>/dev/null; then
    gnome-extensions disable focus-by-pid@claude.local 2>/dev/null || true
fi

echo "==> Removing binary..."
[ -e "$BIN_DIR/claude-focus" ] || echo "    Not found in $BIN_DIR, skipping"
rm -f "$BIN_DIR/claude-focus"

echo "==> Removing GNOME Shell extension..."
# GNOME Shell only loads it from a folder with this name. One with another name
# can have the user's own files in it.
if [ "${EXT_DIR##*/}" = focus-by-pid@claude.local ]; then
    rm -rf "$EXT_DIR"
else
    echo "    Left $EXT_DIR alone: its name isn't the extension's (remove manually if desired)."
fi

echo "==> Removing update-check cache..."
rm -rf "${XDG_CACHE_HOME:-$HOME/.cache}/claude-focus"

echo "==> Removing the debug log..."
rm -rf "${XDG_STATE_HOME:-$HOME/.local/state}/claude-focus"

echo "==> Removing the list of waiting sessions..."
rm -rf "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/claude-focus"

echo ""
echo "Uninstalled. Config left at $CONFIG_DIR/config.toml (remove manually if desired)."
echo "You may need to log out/in to fully unload the GNOME Shell extension."
