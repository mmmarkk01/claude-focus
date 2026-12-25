#!/usr/bin/env bash
set -euo pipefail

BIN_DIR="$HOME/.local/bin"
EXT_DIR="$HOME/.local/share/gnome-shell/extensions/focus-by-pid@claude.local"
CONFIG_DIR="$HOME/.config/claude-focus"
SETTINGS_FILE="$HOME/.claude/settings.json"

echo "==> Disabling GNOME Shell extension..."
if command -v gnome-extensions &>/dev/null; then
    gnome-extensions disable focus-by-pid@claude.local 2>/dev/null || true
fi

echo "==> Removing binary..."
rm -f "$BIN_DIR/claude-focus"

echo "==> Removing GNOME Shell extension..."
rm -rf "$EXT_DIR"

echo "==> Removing update-check cache..."
rm -rf "${XDG_CACHE_HOME:-$HOME/.cache}/claude-focus"

echo "==> Removing the debug log..."
rm -rf "${XDG_STATE_HOME:-$HOME/.local/state}/claude-focus"

echo "==> Removing the list of waiting sessions..."
rm -rf "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/claude-focus"

echo "==> Removing hooks from Claude Code settings..."
if [ -f "$SETTINGS_FILE" ]; then
    python3 -c "
import json

settings_file = '$SETTINGS_FILE'
hook_command = '$BIN_DIR/claude-focus'

with open(settings_file) as f:
    settings = json.load(f)

hooks = settings.get('hooks', {})
removed = []

# install.sh registers the same command under all these events. Remove only our
# own hook from each entry; an entry is dropped only once nothing is left in
# it, so other tools' hooks that share an entry with ours survive.
for event in ('Notification', 'SessionStart', 'UserPromptSubmit',
              'PermissionRequest', 'PostToolUse', 'PostToolUseFailure',
              'PostToolBatch', 'Stop', 'SubagentStop', 'Interrupt',
              'SessionEnd'):
    entries = hooks.get(event, [])
    kept = []
    found = False
    for entry in entries:
        inner = entry.get('hooks', [])
        others = [h for h in inner if h.get('command') != hook_command]
        if len(others) != len(inner):
            found = True
            if not others:
                continue
            entry = dict(entry, hooks=others)
        kept.append(entry)
    if found:
        removed.append(event)
        if kept:
            hooks[event] = kept
        else:
            del hooks[event]

# Older versions of install.sh could turn off Claude's own terminal title (they
# asked first); give it back.
env = settings.get('env', {})
title_restored = env.get('CLAUDE_CODE_DISABLE_TERMINAL_TITLE') == '1'
if title_restored:
    del env['CLAUDE_CODE_DISABLE_TERMINAL_TITLE']
    if not env:
        del settings['env']

if removed or title_restored:
    if not hooks:
        settings.pop('hooks', None)
    with open(settings_file, 'w') as f:
        json.dump(settings, f, indent=2)
if removed:
    print('    Removed hooks from %s: %s' % (settings_file, ', '.join(removed)))
else:
    print('    Hook not found, skipping')
if title_restored:
    print('    Removed CLAUDE_CODE_DISABLE_TERMINAL_TITLE (Claude\'s own terminal title is back)')
"
fi

echo ""
echo "Uninstalled. Config left at $CONFIG_DIR/config.toml (remove manually if desired)."
echo "You may need to log out/in to fully unload the GNOME Shell extension."
