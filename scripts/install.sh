#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_DIR="${PROJECT_DIR:-$(dirname "$SCRIPT_DIR")}"
BIN_DIR="${BIN_DIR:-$HOME/.local/bin}"
EXT_DIR="${EXT_DIR:-$HOME/.local/share/gnome-shell/extensions/focus-by-pid@claude.local}"
CONFIG_DIR="${CONFIG_DIR:-${XDG_CONFIG_HOME:-$HOME/.config}/claude-focus}"
SETTINGS_FILE="${SETTINGS_FILE:-$HOME/.claude/settings.json}"

# A release tarball ships a prebuilt binary at bin/claude-focus; a source
# checkout doesn't, and builds one with cargo.
PREBUILT_BIN="$PROJECT_DIR/bin/claude-focus"
PREBUILT=0
[ -f "$PREBUILT_BIN" ] && PREBUILT=1

do_build() {
    if [ "$PREBUILT" -eq 1 ]; then
        echo "==> Using prebuilt binary ($PREBUILT_BIN)..."
        # Catch a tarball for the wrong CPU before it replaces a working binary.
        if ! "$PREBUILT_BIN" --version >/dev/null 2>&1; then
            echo "    ERROR: the prebuilt binary doesn't run on this machine ($(uname -m))." >&2
            echo "    Download the tarball for your architecture, or build from source." >&2
            exit 1
        fi
        return
    fi
    echo "==> Building claude-focus..."
    ( cd "$PROJECT_DIR" && cargo build --release )
}

do_bin() {
    echo "==> Installing binary to $BIN_DIR..."
    mkdir -p "$BIN_DIR"
    local src="$PROJECT_DIR/target/release/claude-focus"
    [ "$PREBUILT" -eq 1 ] && src="$PREBUILT_BIN"
    # Copy then rename, so a Claude Code hook firing mid-update never runs a
    # half-written binary.
    cp "$src" "$BIN_DIR/.claude-focus.new"
    chmod +x "$BIN_DIR/.claude-focus.new"
    mv -f "$BIN_DIR/.claude-focus.new" "$BIN_DIR/claude-focus"
}

# Files GNOME Shell itself loads: a change needs a log-out/in on Wayland, except
# a new version in metadata.json that only comes with a settings window change.
SHELL_FILES=(metadata.json extension.js cli.js cliOutput.js waitingMenu.js windowMatch.js claude-focus-symbolic.svg stylesheet.css)
# Loaded by the separate preferences process: reopening the window is enough.
PREFS_FILES=(prefs.js)

# Whether two metadata.json files are the same apart from the version number.
# A layout this doesn't recognise, or a file it can't read, counts as a
# difference, which asks for a log-out.
same_but_version() {
    local version_line='^[[:space:]]*"version"[[:space:]]*:[[:space:]]*[0-9]+[[:space:]]*,?[[:space:]]*$'
    local new old
    new="$(grep -vE "$version_line" "$1")" && old="$(grep -vE "$version_line" "$2")" && [ "$new" = "$old" ]
}

do_ext() {
    echo "==> Installing GNOME Shell extension..."
    mkdir -p "$EXT_DIR"
    local shell_changed=0 prefs_changed=0 version_changed=0 f
    for f in "${SHELL_FILES[@]}"; do
        if [ ! -f "$EXT_DIR/$f" ]; then
            shell_changed=1
        elif ! cmp -s "$PROJECT_DIR/extension/$f" "$EXT_DIR/$f"; then
            if [ "$f" = metadata.json ] && same_but_version "$PROJECT_DIR/extension/$f" "$EXT_DIR/$f"; then
                version_changed=1
            else
                shell_changed=1
            fi
        fi
    done
    for f in "${PREFS_FILES[@]}"; do
        if [ ! -f "$EXT_DIR/$f" ] || ! cmp -s "$PROJECT_DIR/extension/$f" "$EXT_DIR/$f"; then
            prefs_changed=1
        fi
    done
    for f in "${SHELL_FILES[@]}" "${PREFS_FILES[@]}"; do
        cp "$PROJECT_DIR/extension/$f" "$EXT_DIR/"
    done
    # Every extension change raises the version, so next to a settings window
    # change a new version number alone is no reason to log out.
    if [ "$version_changed" -eq 1 ] && [ "$prefs_changed" -eq 0 ]; then
        shell_changed=1
    fi
    if [ "$shell_changed" -eq 1 ]; then
        echo "    Log out/in to load the updated extension."
    elif [ "$prefs_changed" -eq 1 ]; then
        echo "    Settings window updated — reopen it to see the change (no log-out needed)."
    else
        echo "    Extension unchanged — nothing to reload."
    fi
}

do_config() {
    echo "==> Installing config..."
    mkdir -p "$CONFIG_DIR"
    if [ ! -f "$CONFIG_DIR/config.toml" ]; then
        cp "$PROJECT_DIR/config/claude-focus.toml" "$CONFIG_DIR/config.toml"
        echo "    Created $CONFIG_DIR/config.toml"
    else
        echo "    Config already exists, skipping"
    fi
}

# Claude Code before this version ignores its whole settings file, every hook and
# setting in it, when it sees a hook name it doesn't know. Found by running
# releases from 2.0.30 up with our hooks: 2.1.100 breaks, 2.1.101 doesn't.
TRACKING_MIN_CLAUDE=2.1.101

# Print Claude Code's version, or nothing. An update started from the settings
# window has the desktop's PATH, which can lack what the user's shell adds (nvm,
# say), so try the native installer's location and then ask that shell.
claude_version() {
    local out bin
    for bin in claude "$HOME/.local/bin/claude"; do
        if command -v "$bin" &>/dev/null; then
            out="$(timeout 10 "$bin" --version 2>/dev/null </dev/null || true)"
            break
        fi
    done
    if [ -z "${out:-}" ]; then
        # setsid: an interactive shell would otherwise take over the terminal.
        out="$(timeout 10 setsid -w "${SHELL:-bash}" -ic 'claude --version' 2>/dev/null </dev/null || true)"
    fi
    # The shell's startup files may print things of their own.
    printf '%s\n' "$out" | sed -nE 's/^([0-9]+\.[0-9]+\.[0-9]+) \(Claude Code\).*/\1/p' | head -1
}

# Whether the hooks for the list of waiting sessions are safe to add. When we
# can't tell, no: a missing list is better than broken settings.
tracking_supported() {
    local version
    version="$(claude_version)"
    if [ -z "$version" ]; then
        echo "    [warn] can't tell your Claude Code version ('claude --version'), so not setting up"
        echo "           the list of waiting sessions. Alerts work. Later: install.sh --hooks"
        return 1
    fi
    if [ "$(printf '%s\n' "$TRACKING_MIN_CLAUDE" "$version" | sort -V | head -1)" != "$TRACKING_MIN_CLAUDE" ]; then
        echo "    [warn] the list of waiting sessions needs Claude Code $TRACKING_MIN_CLAUDE or newer (you have"
        echo "           $version). Alerts work. After updating Claude Code: install.sh --hooks"
        return 1
    fi
}

# With `hooks-only`, don't ask about precise matching: just add what's missing.
do_hook() {
    echo "==> Merging hooks into Claude Code settings..."
    mkdir -p "$(dirname "$SETTINGS_FILE")"

    # Opt-in: precise multi-window matching needs Claude's dynamic title OFF so
    # our session-id title tag persists. Prompt only on a real terminal;
    # non-interactive installs never change the user's Claude behavior.
    local disable_title=0 ans=""
    if [ "${1:-}" = hooks-only ]; then
        :
    elif [ -t 0 ]; then
        echo ""
        echo "    Precise multi-window matching tags each terminal's title with the Claude"
        echo "    session id and matches it. It needs Claude's own dynamic title OFF"
        echo "    (CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1); your title becomes e.g."
        echo "    'claude · myproject [cf:1a2b3c4d]'. Without it, claude-focus still works"
        echo "    but falls back to best-effort PID matching for gnome-terminal windows, and"
        echo "    in any terminal also alerts you for the session you're looking at."
        # `|| true`: EOF (Ctrl+D) makes read exit non-zero, which under
        # `set -e` would abort the install half-done — treat it as "default N".
        read -r -p "    Enable precise window matching? [y/N] " ans || true
        case "$ans" in [Yy]*) disable_title=1 ;; esac
    else
        echo "    (non-interactive: leaving Claude's title untouched; PID fallback in use)"
    fi

    local tracking=0
    if tracking_supported; then tracking=1; fi

    SETTINGS_FILE="$SETTINGS_FILE" BIN_DIR="$BIN_DIR" DISABLE_TITLE="$disable_title" TRACKING="$tracking" python3 - <<'PY'
import json, os, stat, tempfile
settings_file = os.environ['SETTINGS_FILE']
hook_command = os.path.join(os.environ['BIN_DIR'], 'claude-focus')
disable_title = os.environ.get('DISABLE_TITLE') == '1'

settings = {}
if os.path.exists(settings_file):
    try:
        with open(settings_file) as f:
            settings = json.load(f)
    except (ValueError, OSError) as e:
        raise SystemExit(
            "    ERROR: %s is not valid JSON (%s).\n"
            "    Fix it or back it up, then re-run install. Left it untouched."
            % (settings_file, e)
        )
    if not isinstance(settings, dict):
        raise SystemExit(
            "    ERROR: %s is valid JSON but not a JSON object.\n"
            "    Fix it or back it up, then re-run install. Left it untouched."
            % settings_file
        )

changed = False


def ensure_hook(event, with_matcher=False, timeout=None):
    global changed
    entries = settings.setdefault('hooks', {}).setdefault(event, [])
    if not isinstance(entries, list):
        raise SystemExit(
            "    ERROR: %s has a non-list hooks.%s.\n"
            "    Fix it or back it up, then re-run install. Left it untouched."
            % (settings_file, event)
        )
    present = any(
        any(h.get('command') == hook_command for h in entry.get('hooks', []))
        for entry in entries
    )
    if present:
        print('    %s hook already present, skipping' % event)
        return
    hook = {'type': 'command', 'command': hook_command}
    if timeout:
        hook['timeout'] = timeout
    entry = {'hooks': [hook]}
    if with_matcher:
        entry['matcher'] = '*'
    entries.append(entry)
    print('    %s hook added' % event)
    changed = True


ensure_hook('Notification', with_matcher=True)
ensure_hook('SessionStart')
# These tell which sessions are waiting (TRACKING_EVENTS in src/sessions.rs).
# They take milliseconds; the timeout is so that they can never hold up Claude.
if os.environ['TRACKING'] == '1':
    for event in ('UserPromptSubmit', 'PermissionRequest', 'PostToolUse',
                  'PostToolUseFailure', 'PostToolBatch', 'Stop', 'SubagentStop',
                  'Interrupt', 'SessionEnd'):
        ensure_hook(event, timeout=5)

if disable_title:
    env = settings.setdefault('env', {})
    if env.get('CLAUDE_CODE_DISABLE_TERMINAL_TITLE') != '1':
        env['CLAUDE_CODE_DISABLE_TERMINAL_TITLE'] = '1'
        print('    Set CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1 (precise window matching enabled)')
        changed = True
    else:
        print('    CLAUDE_CODE_DISABLE_TERMINAL_TITLE already set')
else:
    print('    Left Claude title behavior unchanged')

if changed:
    # Atomic write: temp file in the same dir + os.replace, so a crash never
    # truncates the user's Claude settings.
    d = os.path.dirname(settings_file) or '.'
    fd, tmp = tempfile.mkstemp(dir=d, prefix='.settings.', suffix='.tmp')
    try:
        with os.fdopen(fd, 'w') as f:
            json.dump(settings, f, indent=2)
        # mkstemp creates 0600; preserve the original file's mode so the merge
        # doesn't silently downgrade an existing settings.json's permissions.
        if os.path.exists(settings_file):
            os.chmod(tmp, stat.S_IMODE(os.stat(settings_file).st_mode))
        os.replace(tmp, settings_file)
    except BaseException:
        if os.path.exists(tmp):
            os.remove(tmp)
        raise
    print('    Wrote', settings_file)
else:
    print('    No settings changes needed')
PY
}

do_enable() {
    echo "==> Enabling GNOME Shell extension..."
    if command -v gnome-extensions &>/dev/null; then
        gnome-extensions enable focus-by-pid@claude.local 2>/dev/null || true
        echo "    Extension enabled (may require log out/in to take effect)"
    else
        echo "    gnome-extensions not found, skip enabling"
    fi
}

preflight() {
    echo "==> Checking dependencies..."
    local missing_hard=0 dep pkg
    if [ "$PREBUILT" -eq 0 ] && ! command -v cargo &>/dev/null; then
        echo "    [FAIL] cargo not found — install Rust: https://rustup.rs" >&2
        echo "           (or install a prebuilt release instead: see README 'Installation')" >&2
        missing_hard=1
    fi
    for dep in notify-send gdbus; do
        if ! command -v "$dep" &>/dev/null; then
            case "$dep" in
                notify-send) pkg="libnotify-bin" ;;
                gdbus)       pkg="libglib2.0-bin" ;;
            esac
            echo "    [warn] $dep not found — sudo apt install $pkg"
        fi
    done
    # Sound works with any player the hook knows (SOUND_PLAYERS in
    # src/notify.rs, same order); only warn when none is installed.
    local player found_player=""
    for player in pw-play paplay canberra-gtk-play ffplay; do
        if command -v "$player" &>/dev/null; then
            found_player="$player"
            break
        fi
    done
    if [ -z "$found_player" ]; then
        echo "    [warn] no sound player found (pw-play, paplay, canberra-gtk-play or ffplay) — sudo apt install pipewire-bin (or set play_sound=false)"
    fi
    # Budgie and GNOME Flashback name GNOME too, but don't run GNOME Shell.
    # Keep in step with is_gnome in src/focus.rs.
    if [ "${XDG_SESSION_TYPE:-}" != "wayland" ] || ! grep -qi gnome <<<"${XDG_CURRENT_DESKTOP:-}" ||
        grep -qiE 'budgie|gnome-flashback' <<<"${XDG_CURRENT_DESKTOP:-}"; then
        echo "    [warn] auto-focus needs GNOME/Wayland; desktop notifications still work elsewhere"
    fi
    if [ "$missing_hard" -eq 1 ]; then
        echo "    Aborting: install the hard requirement(s) above and re-run." >&2
        exit 1
    fi
}

print_full_summary() {
    echo ""
    echo "  Binary:    $BIN_DIR/claude-focus"
    echo "  Config:    $CONFIG_DIR/config.toml"
    echo "  Extension: $EXT_DIR/"
    echo ""
    echo "==> Verifying install (claude-focus doctor):"
    # doctor reports each leg as PASS/FAIL and always exits 0 in real use; the
    # `|| true` also keeps a non-real binary from aborting the script.
    "$BIN_DIR/claude-focus" doctor || true
}

usage() {
    cat <<'EOF'
Usage: install.sh [--bin] [--ext] [--hooks]

  (no flags)   Full install: build + binary + extension + config + hook + enable
  --bin        Rebuild and reinstall the binary only (live immediately)
               (from a release tarball: installs its prebuilt binary, no build)
  --ext        Reinstall the GNOME extension only (log-out notice only if GNOME Shell needs it)
  --hooks      Add missing Claude Code hooks only (needed once after updating from
               a version without the list of waiting sessions)
  -h, --help   Show this help

Env overrides (testing): PROJECT_DIR BIN_DIR EXT_DIR CONFIG_DIR SETTINGS_FILE
EOF
}

main() {
    local want_bin=0 want_ext=0 want_hooks=0 do_all=1
    while [ $# -gt 0 ]; do
        case "$1" in
            --bin) want_bin=1; do_all=0 ;;
            --ext) want_ext=1; do_all=0 ;;
            --hooks) want_hooks=1; do_all=0 ;;
            -h|--help) usage; exit 0 ;;
            *) echo "Unknown option: $1" >&2; echo >&2; usage >&2; exit 1 ;;
        esac
        shift
    done

    if [ "$do_all" -eq 1 ]; then
        preflight
        do_build; do_bin; do_ext; do_config; do_hook; do_enable
        print_full_summary
    else
        if [ "$want_bin" -eq 1 ]; then do_build; do_bin; fi
        if [ "$want_ext" -eq 1 ]; then do_ext; fi
        if [ "$want_hooks" -eq 1 ]; then do_hook hooks-only; fi
    fi
}

main "$@"
