#!/usr/bin/env bash
# Dependency-free test suite for the local update flow (install.sh flags + Makefile).
# Runs every install path in a sandbox: overridable env vars redirect all writes into
# a tempdir, and fake cargo/gnome-extensions on PATH avoid real builds / real GNOME state.
set -uo pipefail   # deliberately NOT -e: run all tests, tally failures

# The output is captured, so a question from install.sh would wait unseen: no keyboard.
exec </dev/null
# install.sh may ask $SHELL for claude's version. Never start the user's own shell.
export SHELL=false

# Both scripts use these if they're set. Each run here gets its own.
unset PROJECT_DIR BIN_DIR EXT_DIR CONFIG_DIR SETTINGS_FILE

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
INSTALL="$REPO/scripts/install.sh"
PASS=0; FAIL=0

# The stub binaries leave the settings to the real one.
( cd "$REPO" && cargo build --quiet --locked --target-dir target ) || exit 1
export REAL_BIN="$REPO/target/debug/claude-focus"

ok()  { PASS=$((PASS+1)); echo "  ok   - $1"; }
bad() { FAIL=$((FAIL+1)); echo "  FAIL - $1"; }
assert_contains()     { case "$2" in *"$3"*) ok "$1";; *) bad "$1 (missing: '$3')";; esac; }
assert_not_contains() { case "$2" in *"$3"*) bad "$1 (unexpected: '$3')";; *) ok "$1";; esac; }
assert_present()      { if [ -e "$2" ]; then ok "$1"; else bad "$1 ($2 missing)"; fi; }
assert_absent()       { if [ ! -e "$2" ]; then ok "$1"; else bad "$1 ($2 exists)"; fi; }
assert_eq()           { if [ "$2" = "$3" ]; then ok "$1"; else bad "$1 (got '$2' want '$3')"; fi; }

# What `claude-focus update` reads: the sentence up to 0.5.0, the line since then.
assert_relogin()    { assert_contains     "$1" "$OUT" "Log out/in to load"
                      assert_contains     "$1 (update)" "$OUT" $'\nrelogin_needed=true'; }
assert_no_relogin() { assert_not_contains "$1" "$OUT" "Log out/in"
                      assert_contains     "$1 (update)" "$OUT" $'\nrelogin_needed=false'; }

make_sandbox() {
  SB="$(mktemp -d)"
  PROJECT_DIR="$SB/project"; BIN_DIR="$SB/bin"; EXT_DIR="$SB/ext"
  CONFIG_DIR="$SB/config"; SETTINGS_FILE="$SB/claude/settings.json"
  mkdir -p "$PROJECT_DIR/extension" "$PROJECT_DIR/config"
  cp "$REPO"/extension/* "$PROJECT_DIR/extension/"
  cp "$REPO/config/claude-focus.toml" "$PROJECT_DIR/config/"
  mkdir -p "$SB/fakebin"
  # Fake cargo writes an executable stub binary that answers `doctor` (so the
  # end-of-install doctor run is observable, and fails, as before the log-out)
  # and otherwise exits 0.
  cat > "$SB/fakebin/cargo" <<'CARGO'
#!/usr/bin/env bash
mkdir -p target/release
cat > target/release/claude-focus <<'BIN'
#!/usr/bin/env bash
case "$1" in hooks|enable-extension) exec "$REAL_BIN" "$@" ;; esac
[ "$1" = doctor ] && { echo "claude-focus doctor (stub) — DOCTOR RAN"; exit 1; }
exit 0
BIN
chmod +x target/release/claude-focus
CARGO
  printf '#!/usr/bin/env bash\nexit 0\n' > "$SB/fakebin/gnome-extensions"
  chmod +x "$SB/fakebin/cargo" "$SB/fakebin/gnome-extensions"
  fake_claude "2.1.101 (Claude Code)"
}

# A `claude` whose --version prints $1.
fake_claude() {
  printf '#!/usr/bin/env bash\necho "%s"\n' "$1" > "$SB/fakebin/claude"
  chmod +x "$SB/fakebin/claude"
}

# Run install.sh inside the sandbox. Captures combined output in $OUT and exit code in $RC.
# What the installer says depends on the desktop. Here it can't tell, except where
# a test sets these.
unset XDG_CURRENT_DESKTOP WAYLAND_DISPLAY DISPLAY SWAYSOCK

run_install() {
  OUT="$(PATH="$SB/fakebin:$PATH" PROJECT_DIR="$PROJECT_DIR" BIN_DIR="$BIN_DIR" \
         EXT_DIR="$EXT_DIR" CONFIG_DIR="$CONFIG_DIR" SETTINGS_FILE="$SETTINGS_FILE" \
         bash "$INSTALL" "$@" 2>&1)"; RC=$?
}

echo "== install.sh: full install (no flags) =="
make_sandbox
run_install
assert_eq       "full install exits 0"              "$RC" "0"
assert_present  "full install creates binary"        "$BIN_DIR/claude-focus"
assert_present  "full install creates extension.js"  "$EXT_DIR/extension.js"
assert_present  "full install creates metadata.json" "$EXT_DIR/metadata.json"
assert_present  "full install creates prefs.js"      "$EXT_DIR/prefs.js"
assert_present  "full install creates cli.js"        "$EXT_DIR/cli.js"
assert_present  "full install creates cliOutput.js"  "$EXT_DIR/cliOutput.js"
assert_present  "full install creates windowMatch.js" "$EXT_DIR/windowMatch.js"
assert_present  "full install creates icon"         "$EXT_DIR/claude-focus-symbolic.svg"
assert_contains "config template has master switch" "$(cat "$CONFIG_DIR/config.toml")" "enabled = true"
assert_contains "config template has update checks" "$(cat "$CONFIG_DIR/config.toml")" "check_for_updates = true"
assert_present  "full install creates config"        "$CONFIG_DIR/config.toml"
assert_present  "full install writes settings"       "$SETTINGS_FILE"
assert_contains "settings reference the hook path"   "$(cat "$SETTINGS_FILE")" "$BIN_DIR/claude-focus"
assert_contains "full install runs doctor"           "$OUT" "DOCTOR RAN"
rm -rf "$SB"

echo "== install.sh: --bin (binary only) =="
make_sandbox
run_install --bin
assert_eq      "--bin exits 0"            "$RC" "0"
assert_present "--bin installs binary"     "$BIN_DIR/claude-focus"
assert_absent  "--bin skips extension"     "$EXT_DIR/extension.js"
assert_absent  "--bin skips config"        "$CONFIG_DIR/config.toml"
assert_absent  "--bin skips settings"      "$SETTINGS_FILE"
rm -rf "$SB"

echo "== install.sh: --ext (extension only) =="
make_sandbox
run_install --ext
assert_eq      "--ext exits 0"             "$RC" "0"
assert_present "--ext installs extension"   "$EXT_DIR/extension.js"
assert_absent  "--ext skips binary"         "$BIN_DIR/claude-focus"
assert_absent  "--ext skips config"         "$CONFIG_DIR/config.toml"
rm -rf "$SB"

echo "== install.sh: --bin --ext (combined) =="
make_sandbox
run_install --bin --ext
assert_present "combo installs binary"      "$BIN_DIR/claude-focus"
assert_present "combo installs extension"   "$EXT_DIR/extension.js"
assert_absent  "combo skips config"         "$CONFIG_DIR/config.toml"
rm -rf "$SB"

echo "== install.sh: --help =="
make_sandbox
run_install --help
assert_eq       "--help exits 0"           "$RC" "0"
assert_contains "--help prints usage"      "$OUT" "Usage:"
assert_absent   "--help installs nothing"  "$BIN_DIR/claude-focus"
rm -rf "$SB"

echo "== install.sh: unknown flag =="
make_sandbox
run_install --nope
assert_eq       "unknown flag exits 1"     "$RC" "1"
assert_contains "unknown flag warns"       "$OUT" "Unknown option"
rm -rf "$SB"

echo "== install.sh: --ext smart notice =="
make_sandbox
run_install --ext                                   # first install: files are new
assert_relogin    "first --ext says relogin"
assert_eq "first --ext installs every file"  "$(cd "$EXT_DIR" && ls -A)" "$(ls -A "$REPO/extension")"
run_install --ext                                   # second install: identical
assert_no_relogin "unchanged --ext skips relogin"
assert_contains "unchanged --ext says nothing to reload" "$OUT" "nothing to reload"
echo "// changed" >> "$PROJECT_DIR/extension/extension.js"
run_install --ext                                   # now the source differs
assert_relogin    "changed --ext says relogin"
echo "// prefs only" >> "$PROJECT_DIR/extension/prefs.js"
run_install --ext                                   # only the settings window changed
assert_contains     "prefs-only --ext says reopen"      "$OUT" "reopen it"
assert_no_relogin "prefs-only --ext skips relogin"
echo "// cli" >> "$PROJECT_DIR/extension/cli.js"
run_install --ext                                   # cli.js is loaded by the Shell too
assert_relogin    "cli.js change says relogin"
echo "// new" > "$PROJECT_DIR/extension/new.js"
run_install --ext                                   # nobody told install.sh about it
assert_present  "a new file is installed"           "$EXT_DIR/new.js"
assert_relogin    "a new file says relogin"
# Every extension change raises the version, so metadata.json changes along.
META="$PROJECT_DIR/extension/metadata.json"
set_version() { sed -i -E "s/\"version\": [0-9]+/\"version\": $1/" "$META"; }
echo "// prefs" >> "$PROJECT_DIR/extension/prefs.js"; set_version 901
run_install --ext
assert_contains     "prefs + version says reopen"       "$OUT" "reopen it"
assert_no_relogin "prefs + version skips relogin"
assert_contains     "prefs + version installs the new version" "$(cat "$EXT_DIR/metadata.json")" '"version": 901'
set_version 902
run_install --ext
assert_relogin    "version alone says relogin"
# Every release has a new version-name, also when nothing in the extension changed.
set_name() { sed -i -E "s/\"version-name\": \"[^\"]*\"/\"version-name\": \"$1\"/" "$META"; }
set_name 9.0.1
run_install --ext
assert_no_relogin "version-name alone skips relogin"
assert_contains     "version-name alone is installed"   "$(cat "$EXT_DIR/metadata.json")" '"version-name": "9.0.1"'
echo "// prefs" >> "$PROJECT_DIR/extension/prefs.js"; set_version 9021; set_name 9.0.2
run_install --ext
assert_contains     "prefs + version + version-name says reopen"   "$OUT" "reopen it"
assert_no_relogin "prefs + version + version-name skips relogin"
set_version 9022; set_name 9.0.3
run_install --ext
assert_relogin    "version + version-name says relogin"
echo "// ext" >> "$PROJECT_DIR/extension/extension.js"
echo "// prefs" >> "$PROJECT_DIR/extension/prefs.js"; set_version 903
run_install --ext
assert_relogin    "extension.js + prefs + version says relogin"
sed -i 's/"shell-version": \[/"shell-version": ["98", /' "$META"
run_install --ext
assert_relogin    "shell-version alone says relogin"
sed -i 's/"shell-version": \[/"shell-version": ["99", /' "$META"
echo "// prefs" >> "$PROJECT_DIR/extension/prefs.js"; set_version 904
run_install --ext
assert_relogin    "shell-version + prefs + version says relogin"
echo "// prefs" >> "$PROJECT_DIR/extension/prefs.js"; rm "$EXT_DIR/metadata.json"
run_install --ext
assert_relogin    "metadata.json not installed says relogin"
# Without grep the version can't be set aside when comparing, so it must not promise "no log-out".
NOGREP="$SB/nogrep"; mkdir -p "$NOGREP"
for t in bash env dirname cp mkdir chmod cmp cat; do ln -sf "$(type -P "$t")" "$NOGREP/$t"; done
sed -i 's/"shell-version": \[/"shell-version": ["100", /' "$META"
echo "// prefs" >> "$PROJECT_DIR/extension/prefs.js"; set_version 905
OUT="$(PATH="$NOGREP" PROJECT_DIR="$PROJECT_DIR" EXT_DIR="$EXT_DIR" bash "$INSTALL" --ext </dev/null 2>&1)"; RC=$?
assert_eq       "no grep: --ext exits 0"                "$RC" "0"
assert_relogin    "no grep: says relogin"
rm -rf "$SB"

echo "== check-extension-version.sh: any extension/ file counts =="
VB="$(mktemp -d)"
if ! (
  cd "$VB" && git init -q && git config user.email t@t && git config user.name t
  mkdir extension && cp "$REPO"/extension/* extension/
  git add -A && git -c commit.gpgsign=false commit -qm base
); then
  bad "check-extension-version setup: scratch git commit failed"
fi
echo "// x" >> "$VB/extension/prefs.js"
VOUT="$(cd "$VB" && bash "$REPO/scripts/check-extension-version.sh" HEAD 2>&1)"; VRC=$?
assert_eq       "prefs.js change without bump fails" "$VRC" "1"
assert_contains "failure names the rule"             "$VOUT" "did not increase"
sed -i -E 's/"version": ([0-9]+)/"version": 999/' "$VB/extension/metadata.json"
VOUT="$(cd "$VB" && bash "$REPO/scripts/check-extension-version.sh" HEAD 2>&1)"; VRC=$?
assert_eq       "prefs.js change with bump passes"   "$VRC" "0"
# metadata.json is an extension file too.
git -C "$VB" checkout -q -- extension
sed -i 's/"shell-version": \[/"shell-version": ["99", /' "$VB/extension/metadata.json"
VOUT="$(cd "$VB" && bash "$REPO/scripts/check-extension-version.sh" HEAD 2>&1)"; VRC=$?
assert_eq       "metadata.json change without bump fails" "$VRC" "1"
assert_contains "metadata.json failure names the rule"    "$VOUT" "did not increase"
sed -i -E 's/"version": ([0-9]+)/"version": 999/' "$VB/extension/metadata.json"
VOUT="$(cd "$VB" && bash "$REPO/scripts/check-extension-version.sh" HEAD 2>&1)"; VRC=$?
assert_eq       "metadata.json change with bump passes"   "$VRC" "0"
assert_contains "metadata.json bump was checked"          "$VOUT" "version bumped"
# The release pull request sets version-name, which is no change to the extension.
git -C "$VB" checkout -q -- extension
sed -i -E 's/"version-name": "[^"]*"/"version-name": "9.9.9"/' "$VB/extension/metadata.json"
VOUT="$(cd "$VB" && bash "$REPO/scripts/check-extension-version.sh" HEAD 2>&1)"; VRC=$?
assert_eq       "version-name change needs no bump"       "$VRC" "0"
assert_contains "version-name change is recognised"       "$VOUT" "nothing to enforce"
echo "// x" >> "$VB/extension/prefs.js"
VOUT="$(cd "$VB" && bash "$REPO/scripts/check-extension-version.sh" HEAD 2>&1)"; VRC=$?
assert_eq       "version-name + prefs.js still needs a bump" "$VRC" "1"
rm -rf "$VB"

echo "== install.sh: malformed settings.json fails loudly, leaves file intact =="
make_sandbox
mkdir -p "$(dirname "$SETTINGS_FILE")"
printf '{ this is not valid json ' > "$SETTINGS_FILE"
before="$(cat "$SETTINGS_FILE")"
run_install
assert_eq       "malformed settings aborts nonzero"  "$RC" "1"
assert_contains "malformed settings explains why"    "$OUT" "not valid JSON"
assert_eq       "malformed settings left intact"     "$(cat "$SETTINGS_FILE")" "$before"
rm -rf "$SB"

echo "== install.sh: merges into existing valid settings, preserving keys =="
make_sandbox
mkdir -p "$(dirname "$SETTINGS_FILE")"
printf '{"otherKey": 42}' > "$SETTINGS_FILE"
run_install
assert_eq       "merge exits 0"                "$RC" "0"
assert_contains "merge preserves existing key" "$(cat "$SETTINGS_FILE")" "otherKey"
assert_contains "merge adds hook"              "$(cat "$SETTINGS_FILE")" "$BIN_DIR/claude-focus"
# The merged file must be STRUCTURALLY valid JSON with the hook in place — a
# substring check alone would pass a non-atomic/truncating write. (atomicity gate)
PARSE_RC=0
python3 -c '
import json, sys
s = json.load(open(sys.argv[1]))
ok = s.get("otherKey") == 42 and any(
    h.get("command", "").endswith("claude-focus")
    for e in s["hooks"]["Notification"] for h in e.get("hooks", [])
)
sys.exit(0 if ok else 1)
' "$SETTINGS_FILE" || PARSE_RC=$?
assert_eq "merged settings is valid JSON with hook in place" "$PARSE_RC" "0"
assert_eq "no stray temp file after merge" \
  "$(find "$(dirname "$SETTINGS_FILE")" -name '.settings.*.tmp' | wc -l | tr -d ' ')" "0"
rm -rf "$SB"

echo "== install.sh: malformed settings leaves no stray temp file =="
make_sandbox
mkdir -p "$(dirname "$SETTINGS_FILE")"
printf '{ this is not valid json ' > "$SETTINGS_FILE"
run_install
assert_eq "no stray temp file after malformed abort" \
  "$(find "$(dirname "$SETTINGS_FILE")" -name '.settings.*.tmp' | wc -l | tr -d ' ')" "0"
rm -rf "$SB"

echo "== install.sh: re-install over an existing hook is idempotent =="
make_sandbox
run_install                                  # first install: hook appended
run_install                                  # second install: already present
assert_eq       "reinstall exits 0"               "$RC" "0"
assert_contains "reinstall says already present"  "$OUT" "already present"
# Count per event: Notification and SessionStart both use the same command,
# so a raw line count would see two even when each is present once.
hook_count() {
  python3 -c '
import json, sys
s = json.load(open(sys.argv[1]))
print(sum(h.get("command") == sys.argv[3]
          for e in s["hooks"].get(sys.argv[2], []) for h in e.get("hooks", [])))
' "$SETTINGS_FILE" "$1" "$BIN_DIR/claude-focus"
}
assert_eq       "Notification hook present exactly once" "$(hook_count Notification)" "1"
assert_eq       "SessionStart hook present exactly once" "$(hook_count SessionStart)" "1"
for e in UserPromptSubmit PermissionRequest PostToolUse PostToolUseFailure PostToolBatch Stop SubagentStop Interrupt SessionEnd; do
  assert_eq     "$e hook present exactly once" "$(hook_count "$e")" "1"
done
rm -rf "$SB"

echo "== install.sh: preflight hard-fails when cargo is missing =="
make_sandbox
# Build a clean PATH with the real tools install.sh needs but deliberately NO
# cargo — independent of where the real cargo lives. type -P bypasses any shell
# function/alias so the symlinks resolve to actual binaries.
CLEAN="$SB/cleanbin"; mkdir -p "$CLEAN"
for t in bash env sh dirname cp mkdir chmod cmp grep cat mktemp rm; do
  p="$(type -P "$t" 2>/dev/null || true)"; [ -n "$p" ] && ln -sf "$p" "$CLEAN/$t"
done
cp "$SB/fakebin/gnome-extensions" "$CLEAN/gnome-extensions"   # present; NB: no cargo
OUT="$(PATH="$CLEAN" PROJECT_DIR="$PROJECT_DIR" BIN_DIR="$BIN_DIR" \
       EXT_DIR="$EXT_DIR" CONFIG_DIR="$CONFIG_DIR" SETTINGS_FILE="$SETTINGS_FILE" \
       bash "$INSTALL" 2>&1)"; RC=$?
assert_eq       "missing cargo exits 1"        "$RC" "1"
assert_contains "missing cargo names rustup"   "$OUT" "rustup"
assert_absent   "missing cargo builds nothing" "$BIN_DIR/claude-focus"
rm -rf "$SB"

# Put the stub binary in place, as an earlier install would have.
have_binary() {
  ( cd "$SB" && fakebin/cargo && mkdir -p "$BIN_DIR" && mv target/release/claude-focus "$BIN_DIR/" )
}

echo "== install.sh --hooks: adds only the missing hooks =="
make_sandbox
have_binary
touch -d @1 "$BIN_DIR/claude-focus"
mkdir -p "$(dirname "$SETTINGS_FILE")"
printf '{"hooks":{"Notification":[{"matcher":"*","hooks":[{"type":"command","command":"%s/claude-focus"}]}]}}' "$BIN_DIR" > "$SETTINGS_FILE"
run_install --hooks
assert_eq       "--hooks exits 0"                    "$RC" "0"
assert_eq       "--hooks keeps one Notification hook" "$(hook_count Notification)" "1"
assert_eq       "--hooks adds the tracking hooks"    "$(hook_count Stop)" "1"
assert_eq       "--hooks installs no binary"         "$(stat -c %Y "$BIN_DIR/claude-focus")" "1"
assert_not_contains "--hooks doesn't build"          "$OUT" "Building claude-focus"
rm -rf "$SB"

echo "== install.sh --hooks: no hooks for a binary that is missing or too old =="
for old in missing old; do
  make_sandbox
  if [ "$old" = old ]; then
    mkdir -p "$BIN_DIR"
    printf '#!/usr/bin/env bash\necho "Usage: claude-focus" >&2\n' > "$BIN_DIR/claude-focus"
    chmod +x "$BIN_DIR/claude-focus"
  fi
  run_install --hooks
  assert_eq       "$old binary: fails"               "$RC" "1"
  assert_contains "$old binary: says what to do"     "$OUT" "install.sh --bin --hooks"
  assert_absent   "$old binary: no settings written" "$SETTINGS_FILE"
  rm -rf "$SB"
done

echo "== install.sh: a hook for a claude-focus elsewhere is corrected, not joined =="
make_sandbox
mkdir -p "$(dirname "$SETTINGS_FILE")"
printf '{"hooks":{"Notification":[{"hooks":[{"type":"command","command":"/opt/claude-focus"}]}]}}' > "$SETTINGS_FILE"
chmod 600 "$SETTINGS_FILE"
before="$(cat "$SETTINGS_FILE")"
run_install
assert_eq           "elsewhere: one hook, for this binary"  "$(hook_count Notification)" "1"
assert_not_contains "elsewhere: old path is gone"           "$(cat "$SETTINGS_FILE")" "/opt/claude-focus"
assert_eq           "previous settings are backed up"       "$(cat "$SETTINGS_FILE.claude-focus.bak")" "$before"
assert_eq           "backup is as private as the settings"  "$(stat -c %a "$SETTINGS_FILE.claude-focus.bak")" "600"
assert_eq           "settings are as private as before"     "$(stat -c %a "$SETTINGS_FILE")" "600"
run_install
assert_eq           "nothing to change: backup is kept"     "$(cat "$SETTINGS_FILE.claude-focus.bak")" "$before"
rm -rf "$SB"

echo "== install.sh: settings.json can be a symlink, and paths can hold quotes =="
make_sandbox
SETTINGS_FILE="$SB/it's \"odd\" \\ dir/settings.json"
mkdir -p "$(dirname "$SETTINGS_FILE")" "$SB/dotfiles"
echo '{"otherKey": 42}' > "$SB/dotfiles/settings.json"
ln -s "$SB/dotfiles/settings.json" "$SETTINGS_FILE"
run_install
assert_eq       "odd path: exits 0"                  "$RC" "0"
assert_eq       "symlink stays one"                  "$(readlink "$SETTINGS_FILE")" "$SB/dotfiles/settings.json"
assert_contains "the file it points at has the hook" "$(cat "$SB/dotfiles/settings.json")" "$BIN_DIR/claude-focus"
assert_present  "backup is next to the link"         "$SETTINGS_FILE.claude-focus.bak"
rm -rf "$SB"

echo "== install.sh: no tracking hooks for a Claude Code that would choke on them =="
for v in "2.1.100 (Claude Code)" "2.0.30 (Claude Code)" "" "command not found"; do
  make_sandbox
  fake_claude "$v"
  run_install
  assert_eq     "'$v': install still exits 0"        "$RC" "0"
  assert_eq     "'$v': Notification hook added"      "$(hook_count Notification)" "1"
  assert_eq     "'$v': no tracking hook"             "$(hook_count PermissionRequest)" "0"
  assert_contains "'$v': says how to add them later" "$OUT" "claude-focus setup"
  rm -rf "$SB"
done
make_sandbox
have_binary
fake_claude "2.2.0 (Claude Code)"
run_install --hooks
assert_eq       "2.2.0 gets the tracking hooks"      "$(hook_count PermissionRequest)" "1"
rm -rf "$SB"

echo "== install.sh: finds a claude that isn't in the desktop's PATH =="
# Like a settings window started by GNOME: no claude in PATH.
run_hooks_desktop() {
  OUT="$(env HOME="$SB/home" SHELL="$SB/shell" PATH="$SB/path" PROJECT_DIR="$PROJECT_DIR" BIN_DIR="$BIN_DIR" \
         SETTINGS_FILE="$SETTINGS_FILE" "$(command -v bash)" "$INSTALL" --hooks 2>&1)"; RC=$?
}
make_desktop_sandbox() {
  make_sandbox
  have_binary
  mkdir -p "$SB/home/.local/bin" "$SB/path"
  local t
  for t in bash env timeout setsid grep sed head sort mkdir dirname cat id; do
    ln -s "$(command -v "$t")" "$SB/path/$t"
  done
  printf '#!/usr/bin/env bash\necho "command not found: claude" >&2; exit 127\n' > "$SB/shell"
  chmod +x "$SB/shell"
}
make_desktop_sandbox
run_hooks_desktop
assert_eq       "nowhere: exits 0"                   "$RC" "0"
assert_eq       "nowhere: no tracking hook"          "$(hook_count PermissionRequest)" "0"
rm -rf "$SB"
make_desktop_sandbox
cp "$SB/fakebin/claude" "$SB/home/.local/bin/claude"
run_hooks_desktop
assert_eq       "in ~/.local/bin: tracking hooks"    "$(hook_count PermissionRequest)" "1"
rm -rf "$SB"
make_desktop_sandbox
printf '#!/usr/bin/env bash\necho "9.9.9 is my motd"; echo "2.1.200 (Claude Code)"\n' > "$SB/shell"
run_hooks_desktop
assert_eq       "only in the user's shell: tracking hooks" "$(hook_count PermissionRequest)" "1"
rm -rf "$SB"
make_desktop_sandbox
printf '#!/usr/bin/env bash\necho "9.9.9 is my motd"; echo "2.1.100 (Claude Code)"\n' > "$SB/shell"
run_hooks_desktop
assert_eq       "old one in the user's shell: none"  "$(hook_count PermissionRequest)" "0"
rm -rf "$SB"

echo "== uninstall.sh: removes our hooks, keeps other hooks =="
make_sandbox
UH="$SB/home"; mkdir -p "$UH/.claude"
printf '{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"other-tool"}]}]}}' > "$UH/.claude/settings.json"
OUT="$(env -u XDG_CONFIG_HOME HOME="$UH" PATH="$SB/fakebin:$PATH" PROJECT_DIR="$PROJECT_DIR" bash "$INSTALL" </dev/null 2>&1)"
assert_contains "sandbox install registered SessionStart" "$(cat "$UH/.claude/settings.json")" "$UH/.local/bin/claude-focus"
# Simulate: another tool's hook sharing an entry with ours, and Claude's own
# title turned off, by the user or by an older install.sh.
python3 - "$UH/.claude/settings.json" "$UH/.local/bin/claude-focus" <<'PY'
import json, sys
p, cmd = sys.argv[1], sys.argv[2]
s = json.load(open(p))
s["hooks"]["Notification"] = [{"matcher": "*", "hooks": [
    {"type": "command", "command": cmd},
    {"type": "command", "command": "shared-entry-tool"}]}]
s.setdefault("env", {})["CLAUDE_CODE_DISABLE_TERMINAL_TITLE"] = "1"
json.dump(s, open(p, "w"))
PY
mkdir -p "$UH/.cache/claude-focus" && echo '{}' > "$UH/.cache/claude-focus/update-check.json"
mkdir -p "$UH/.local/state/claude-focus" && : > "$UH/.local/state/claude-focus/debug.log"
OUT="$(env -u XDG_CONFIG_HOME -u XDG_CACHE_HOME -u XDG_STATE_HOME XDG_RUNTIME_DIR="$UH/run" HOME="$UH" PATH="$SB/fakebin:$PATH" bash "$REPO/scripts/uninstall.sh" 2>&1)"; RC=$?
assert_eq           "uninstall exits 0"                  "$RC" "0"
assert_contains     "uninstall reports the hooks"        "$OUT" "Removed hooks: SessionStart, Notification, UserPromptSubmit"
assert_not_contains "no claude-focus hook left"          "$(cat "$UH/.claude/settings.json")" "$UH/.local/bin/claude-focus"
assert_contains     "unrelated hook kept"                "$(cat "$UH/.claude/settings.json")" "other-tool"
assert_contains     "hook sharing our entry kept"        "$(cat "$UH/.claude/settings.json")" "shared-entry-tool"
assert_contains     "terminal-title override kept"       "$(cat "$UH/.claude/settings.json")" "CLAUDE_CODE_DISABLE_TERMINAL_TITLE"
assert_contains     "uninstall tells about it"           "$OUT" "Remove it if you want Claude's own terminal title back"
assert_absent       "uninstall removes the extension"    "$UH/.local/share/gnome-shell/extensions/focus-by-pid@claude.local"
assert_absent       "uninstall removes the update cache" "$UH/.cache/claude-focus"
assert_absent       "uninstall removes the debug log"    "$UH/.local/state/claude-focus"
assert_present      "uninstall keeps the config"         "$UH/.config/claude-focus/config.toml"
rm -rf "$SB"

echo "== uninstall.sh: deletes nothing when it can't remove the hooks =="
# From a copy, so that it doesn't find a binary that was built in this repo.
run_uninstall() {
  OUT="$(env -u XDG_CONFIG_HOME -u XDG_CACHE_HOME -u XDG_STATE_HOME XDG_RUNTIME_DIR="$UH/run" HOME="$UH" \
         PATH="$SB/fakebin:$PATH" bash "$PROJECT_DIR/scripts/uninstall.sh" 2>&1)"; RC=$?
}
make_uninstall_sandbox() {
  make_sandbox
  UH="$SB/home"; BIN_DIR="$UH/.local/bin"; EXT_DIR="$UH/.local/share/gnome-shell/extensions/focus-by-pid@claude.local"
  SETTINGS_FILE="$UH/.claude/settings.json"
  mkdir -p "$PROJECT_DIR/scripts" "$UH"
  cp "$REPO/scripts/uninstall.sh" "$PROJECT_DIR/scripts/"
  run_install
  rm -rf "$PROJECT_DIR/target"
}
old_binary() { printf '#!/usr/bin/env bash\necho "Usage: claude-focus" >&2\n' > "$BIN_DIR/claude-focus"; }
make_uninstall_sandbox
printf '{ this is not valid json ' > "$SETTINGS_FILE"
run_uninstall
assert_eq       "broken settings: fails"             "$RC" "1"
assert_contains "broken settings: says why"          "$OUT" "not valid JSON"
assert_eq       "broken settings: left as they were" "$(cat "$SETTINGS_FILE")" "{ this is not valid json "
assert_present  "broken settings: binary kept"       "$BIN_DIR/claude-focus"
assert_present  "broken settings: extension kept"    "$EXT_DIR/extension.js"
rm -rf "$SB"
make_uninstall_sandbox
old_binary
run_uninstall
assert_eq       "old binary: fails"                  "$RC" "1"
assert_contains "old binary: says what to do"        "$OUT" "scripts/install.sh --bin"
assert_present  "old binary: kept"                   "$BIN_DIR/claude-focus"
# The one that comes with a release can do it.
mkdir -p "$PROJECT_DIR/bin" && ln -s "$REAL_BIN" "$PROJECT_DIR/bin/claude-focus"
run_uninstall
assert_eq       "old binary, release's own: exits 0" "$RC" "0"
assert_not_contains "old binary, release's own: no hook left" "$(cat "$SETTINGS_FILE")" "claude-focus"
assert_absent   "old binary, release's own: removed" "$BIN_DIR/claude-focus"
# Nothing is left to remove, and no binary to do it with.
rm -r "$PROJECT_DIR/bin"
run_uninstall
assert_eq       "uninstalling twice: exits 0"        "$RC" "0"
assert_contains "uninstalling twice: says so"        "$OUT" "Hook not found, skipping"
assert_contains "uninstalling twice: no binary"      "$OUT" "Not found in $BIN_DIR, skipping"
rm -rf "$SB"

echo "== uninstall.sh: finds what install.sh put elsewhere =="
folders() { sed -n '/^SCRIPT_DIR=/,/^SETTINGS_FILE=/p' "$1"; }
assert_contains "install.sh's folders"               "$(folders "$INSTALL")" "BIN_DIR="
assert_eq       "uninstall.sh has the same"          "$(folders "$REPO/scripts/uninstall.sh")" "$(folders "$INSTALL")"
# Install with a folder for everything, with the extension in $1. Another copy is
# in the usual places.
make_elsewhere_sandbox() {
  make_sandbox
  EXT_DIR="$SB/$1"; UH="$SB/home"
  USUAL_EXT="$UH/.local/share/gnome-shell/extensions/focus-by-pid@claude.local"
  mkdir -p "$UH/.local/bin" "$USUAL_EXT"
  : > "$UH/.local/bin/claude-focus"; : > "$USUAL_EXT/extension.js"
  run_install
  assert_present "$1: installed" "$EXT_DIR/extension.js"
}
uninstall_elsewhere() {
  OUT="$(env -u XDG_CONFIG_HOME -u XDG_CACHE_HOME -u XDG_STATE_HOME XDG_RUNTIME_DIR="$UH/run" HOME="$UH" \
         PATH="$SB/fakebin:$PATH" PROJECT_DIR="$PROJECT_DIR" BIN_DIR="$BIN_DIR" EXT_DIR="$EXT_DIR" \
         CONFIG_DIR="$CONFIG_DIR" SETTINGS_FILE="$SETTINGS_FILE" bash "$REPO/scripts/uninstall.sh" 2>&1)"; RC=$?
}
make_elsewhere_sandbox "ext/focus-by-pid@claude.local"
uninstall_elsewhere
assert_eq       "elsewhere: exits 0"                 "$RC" "0"
assert_absent   "elsewhere: binary removed"          "$BIN_DIR/claude-focus"
assert_absent   "elsewhere: extension removed"       "$EXT_DIR"
assert_not_contains "elsewhere: no hook left"        "$(cat "$SETTINGS_FILE")" "claude-focus"
assert_present  "elsewhere: config kept"             "$CONFIG_DIR/config.toml"
assert_contains "elsewhere: says where that is"      "$OUT" "$CONFIG_DIR/config.toml"
assert_present  "elsewhere: usual binary kept"       "$UH/.local/bin/claude-focus"
assert_present  "elsewhere: usual extension kept"    "$USUAL_EXT/extension.js"
rm -rf "$SB"
make_elsewhere_sandbox "my-folder"
uninstall_elsewhere
assert_eq       "folder with another name: exits 0"  "$RC" "0"
assert_present  "folder with another name: kept"     "$EXT_DIR/extension.js"
assert_contains "folder with another name: says so"  "$OUT" "Left $EXT_DIR alone"
rm -rf "$SB"

echo "== release tarball: package-release.sh + install without cargo =="
RB="$(mktemp -d)"
cat > "$RB/fake-bin" <<'BIN'
#!/usr/bin/env bash
case "$1" in
  --version) echo "claude-focus fake" ;;
  doctor) echo "claude-focus doctor (stub) — DOCTOR RAN"; exit 1 ;;
  hooks) exec "$REAL_BIN" "$@" ;;
esac
exit 0
BIN
chmod +x "$RB/fake-bin"
OUT="$(bash "$REPO/scripts/package-release.sh" "$RB/fake-bin" x86_64 "$RB/dist" 2>&1)"; RC=$?
TARBALL="$RB/dist/claude-focus-x86_64-linux.tar.gz"
assert_eq      "package-release exits 0"        "$RC" "0"
assert_present "tarball has the stable name"    "$TARBALL"
LIST="$(tar tzf "$TARBALL")"
for f in install.sh uninstall.sh bin/claude-focus scripts/install.sh extension/prefs.js extension/cli.js config/claude-focus.toml VERSION LICENSE THIRD-PARTY-LICENSES THIRD-PARTY-LICENSES-RUST.html; do
  assert_contains "tarball contains $f" "$LIST" "claude-focus/$f"
done
mkdir -p "$RB/x" && tar -C "$RB/x" -xzf "$TARBALL"
CARGO_VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$REPO/Cargo.toml" | head -n1)"
assert_eq "VERSION matches Cargo.toml" "$(cat "$RB/x/claude-focus/VERSION")" "$CARGO_VERSION"
OUT="$(bash "$REPO/scripts/package-release.sh" "$RB/fake-bin" sparc "$RB/dist" 2>&1)"; RC=$?
assert_eq "unknown arch rejected" "$RC" "1"

# A crate without a license text stops the release. This cargo knows one, "bare".
mkdir -p "$RB/fakecargo" "$RB/bare"
cat > "$RB/fakecargo/cargo" <<CARGO
#!/usr/bin/env bash
if [ "\$1" = tree ]; then echo "bare v1.0.0"; else
  echo '{"workspace_members": [], "packages": [{"name": "bare", "version": "1.0.0", "id": "bare",
         "license": "MIT", "license_file": null, "manifest_path": "$RB/bare/Cargo.toml"}]}'
fi
CARGO
chmod +x "$RB/fakecargo/cargo"
OUT="$(PATH="$RB/fakecargo:$PATH" bash "$REPO/scripts/package-release.sh" "$RB/fake-bin" x86_64 "$RB/bare-dist" 2>&1)"; RC=$?
assert_eq       "crate without a license text: fails"      "$RC" "1"
assert_contains "crate without a license text: is named"   "$OUT" "bare 1.0.0 has no license text"
assert_absent   "crate without a license text: no tarball" "$RB/bare-dist"

# Install from the unpacked tarball with no cargo anywhere on PATH.
RCLEAN="$RB/cleanbin"; mkdir -p "$RCLEAN"
for t in bash env sh dirname cp mkdir chmod cmp grep cat mktemp rm mv uname; do
  p="$(type -P "$t" 2>/dev/null || true)"; [ -n "$p" ] && ln -sf "$p" "$RCLEAN/$t"
done
RH="$RB/home"; mkdir -p "$RH"
rel_install() {
  OUT="$(env -u XDG_CONFIG_HOME HOME="$RH" PATH="$RCLEAN" bash "$RB/x/claude-focus/install.sh" "$@" </dev/null 2>&1)"; RC=$?
}
rel_install
assert_eq       "release install exits 0 without cargo" "$RC" "0"
assert_contains "release install uses prebuilt"         "$OUT" "Using prebuilt binary"
assert_not_contains "release install never builds"      "$OUT" "Building claude-focus"
assert_eq       "installed binary is the prebuilt one"  "$(cmp -s "$RB/fake-bin" "$RH/.local/bin/claude-focus" && echo same)" "same"
assert_present  "release install adds the extension"    "$RH/.local/share/gnome-shell/extensions/focus-by-pid@claude.local/prefs.js"
assert_contains "release install runs doctor"           "$OUT" "DOCTOR RAN"
assert_eq "no temp binary left behind" "$(find "$RH/.local/bin" -name '.claude-focus.new' | wc -l | tr -d ' ')" "0"

# Updating = running the next tarball's installer with --bin --ext.
rel_install --bin --ext
assert_eq       "update from tarball exits 0"           "$RC" "0"
assert_contains "same tarball: nothing to reload"       "$OUT" "nothing to reload"

# A tarball for the wrong CPU must not replace a working binary.
printf '#!/usr/bin/env bash\nexit 126\n' > "$RB/x/claude-focus/bin/claude-focus"
rel_install --bin
assert_eq       "wrong-arch binary aborts"              "$RC" "1"
assert_contains "wrong-arch explains"                   "$OUT" "doesn't run on this machine"
assert_eq       "working binary left in place"          "$(cmp -s "$RB/fake-bin" "$RH/.local/bin/claude-focus" && echo same)" "same"
rm -rf "$RB"

echo "== install.sh: sound-player preflight accepts any supported player =="
make_sandbox
SCLEAN="$SB/soundbin"; mkdir -p "$SCLEAN"
for t in bash env sh dirname cp mkdir chmod cmp grep cat mktemp rm mv uname; do
  p="$(type -P "$t" 2>/dev/null || true)"; [ -n "$p" ] && ln -sf "$p" "$SCLEAN/$t"
done
cp "$SB/fakebin/cargo" "$SB/fakebin/gnome-extensions" "$SCLEAN/"
sound_install() {
  OUT="$(PATH="$SCLEAN" PROJECT_DIR="$PROJECT_DIR" BIN_DIR="$BIN_DIR" EXT_DIR="$EXT_DIR" \
         CONFIG_DIR="$CONFIG_DIR" SETTINGS_FILE="$SETTINGS_FILE" bash "$INSTALL" </dev/null 2>&1)"; RC=$?
}
sound_install
assert_contains     "no player at all: warns"              "$OUT" "no sound player found"
assert_contains     "no player at all: says what it means" "$OUT" "won't play until you install one"
# The config this install creates already has sound off (#103).
assert_not_contains "no player at all: no advice to turn sound off" "$OUT" "play_sound=false"
printf '#!/usr/bin/env bash\nexit 0\n' > "$SCLEAN/paplay"; chmod +x "$SCLEAN/paplay"
sound_install
assert_eq           "paplay only: install exits 0"         "$RC" "0"
assert_not_contains "paplay only: no sound warning"        "$OUT" "sound player"
assert_not_contains "paplay only: no pw-play warning"      "$OUT" "pw-play not found"
rm -rf "$SB"

echo "== install.sh: warns on a desktop without auto-focus =="
make_sandbox
gnome_install() {
    local wayland="" x11=:0
    if [ "$1" = wayland ]; then wayland=wayland-0; fi
    if [ "$1" = none ]; then x11=""; fi
    WAYLAND_DISPLAY="$wayland" DISPLAY="$x11" SWAYSOCK="${3:-}" XDG_CURRENT_DESKTOP="$2" run_install
}
GNOME_WARN="auto-focus needs GNOME"
gnome_install wayland "ubuntu:GNOME"
assert_eq           "ubuntu:GNOME on Wayland: install exits 0"   "$RC" "0"
assert_not_contains "ubuntu:GNOME on Wayland: no warning"        "$OUT" "$GNOME_WARN"
gnome_install wayland "gnome-classic:GNOME"
assert_not_contains "gnome-classic:GNOME on Wayland: no warning" "$OUT" "$GNOME_WARN"
gnome_install wayland "KDE"
assert_not_contains "KDE on Wayland: no warning"                 "$OUT" "$GNOME_WARN"
gnome_install wayland "" /run/sway.sock
assert_not_contains "Sway: no warning"                           "$OUT" "$GNOME_WARN"
gnome_install wayland "Hyprland"
assert_contains     "Hyprland: warns"                            "$OUT" "$GNOME_WARN"
gnome_install wayland "Budgie:GNOME"
assert_contains     "Budgie on Wayland: warns"                   "$OUT" "$GNOME_WARN"
gnome_install wayland "GNOME-Flashback:GNOME"
assert_contains     "GNOME Flashback on Wayland: warns"          "$OUT" "$GNOME_WARN"
gnome_install wayland ""
assert_contains     "empty desktop name: warns"                  "$OUT" "$GNOME_WARN"
gnome_install x11 "ubuntu:GNOME"
assert_eq           "GNOME on X11: install exits 0"              "$RC" "0"
assert_not_contains "GNOME on X11: no warning"                   "$OUT" "$GNOME_WARN"
gnome_install x11 "Budgie:GNOME"
assert_not_contains "Budgie on X11: no warning"                  "$OUT" "$GNOME_WARN"
gnome_install x11 ""
assert_not_contains "X11 without a desktop name: no warning"     "$OUT" "$GNOME_WARN"
gnome_install none "KDE"
assert_contains     "KDE without a display: warns"               "$OUT" "$GNOME_WARN"
gnome_install none "ubuntu:GNOME"
assert_not_contains "GNOME without a display: no warning"        "$OUT" "$GNOME_WARN"
# Longer than a pipe holds (64 KB): with `printf | grep -q` under pipefail, grep
# exits at the match, printf is cut off, and the check wrongly reports no GNOME.
gnome_install wayland "GNOME"$'\n'"$(printf '%*s' 120000 '')"
assert_eq           "very long GNOME value: install exits 0"     "$RC" "0"
assert_not_contains "very long GNOME value: no warning"          "$OUT" "$GNOME_WARN"
rm -rf "$SB"

echo "== install.sh --ext: only GNOME needs a log-out for the extension =="
for desktop in KDE Hyprland Budgie:GNOME GNOME; do
    make_sandbox
    XDG_CURRENT_DESKTOP="$desktop" run_install --ext
    assert_present "$desktop: installs extension.js" "$EXT_DIR/extension.js"
    if [ "$desktop" = GNOME ]; then
        assert_relogin    "$desktop: says relogin"
    else
        assert_no_relogin "$desktop: no log-out"
        assert_contains     "$desktop: says why"     "$OUT" "Only GNOME uses it"
    fi
    rm -rf "$SB"
done
make_sandbox
SWAYSOCK=/run/sway.sock run_install --ext
assert_no_relogin "Sway: no log-out"
rm -rf "$SB"

echo "== Makefile: targets map to the right commands =="
cd "$REPO" || exit
assert_contains "bin -> install.sh --bin"        "$(make -n bin 2>&1)"       "scripts/install.sh --bin"
assert_contains "ext -> install.sh --ext"        "$(make -n ext 2>&1)"       "scripts/install.sh --ext"
assert_contains "update -> --bin --ext"          "$(make -n update 2>&1)"    "scripts/install.sh --bin --ext"
assert_contains "install -> install.sh"          "$(make -n install 2>&1)"   "scripts/install.sh"
assert_contains "uninstall -> uninstall.sh"      "$(make -n uninstall 2>&1)" "scripts/uninstall.sh"
assert_contains "watch -> cargo watch"           "$(make -n watch 2>&1)"     "cargo watch -w src"
assert_contains "watch guards cargo-watch"       "$(make -n watch 2>&1)"     "cargo install cargo-watch"
assert_contains "check -> test suite"            "$(make -n check 2>&1)"     "tests/test_update_flow.sh"
HELP="$(make help 2>&1)"
assert_contains "help lists update"  "$HELP" "update"
assert_contains "help lists watch"   "$HELP" "watch"
assert_contains "default goal = help" "$(make 2>&1)" "update"

echo "== README documents the update flow =="
READ="$(cat "$REPO/README.md")"
assert_contains "README has an Updating section" "$READ" "## Updating"
assert_contains "README documents make update"   "$READ" "make update"
assert_contains "README documents make watch"    "$READ" "make watch"

echo ""
echo "$PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
