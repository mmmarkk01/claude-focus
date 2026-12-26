# Claude Focus

Auto-focus your terminal and play a sound alert when Claude Code needs your attention. Never miss a permission prompt, question, or idle input request again.

## What It Does

When Claude Code needs input — a permission prompt, a question, or it's waiting idle — **claude-focus** will:

1. **Send a desktop notification** with a contextual title that includes the project directory (e.g. "Claude Code — Permission Required · my-project"), so you can tell which session needs attention when several are running
2. **Play a sound alert** so you hear it even if your screen is off or you're looking elsewhere. This is off by default: turn it on with `claude-focus config set play_sound true`
3. **Bring the terminal to the foreground** (auto-focus) on GNOME, KDE Plasma, Sway and any desktop on X11, and flash a border around it, green or [any other color](#options) (see [Supported desktops](#supported-desktops))

![An alert: a banner says that Claude Code needs permission in my-project, the session's terminal is in front with a green border around it, and the top bar shows that one session waits](https://raw.githubusercontent.com/mmmarkk01/claude-focus/staging/docs/images/alert.png)

For a permission prompt, question or plan that happens [about a second](#how-soon-it-alerts) after it opens.

All three behaviors are independently configurable, and the whole thing can be switched on and off — from the GNOME Quick Settings menu, a settings window, or the command line (see [Turning it on/off and configuring it](#turning-it-onoff-and-configuring-it)).

## Right window, every time (multiple sessions)

`gnome-terminal` runs every window under one `gnome-terminal-server` process, so
matching by PID alone can raise the wrong window. That's why claude-focus adds a
short mark to the terminal's title while Claude waits for you:

| Claude is… | Title |
|---|---|
| working | `◐ Fix login bug` |
| waiting for you | `✳ Fix login bug [cf:1a2b3c4d]` |

- The mark is the start of the session id. claude-focus raises the window that has
  it in its title.
- When Claude goes on, it writes its own title again and the mark is gone.
- Claude Code sets the title for claude-focus (a hook's `terminalSequence`
  output), so there is nothing to add to your shell.
- If no title has the mark, for example because Claude runs in a background tab,
  claude-focus raises the window you last typed to that session in. This needs GNOME
  and [the list of waiting sessions](#which-sessions-are-waiting), which is on by default.
- If it doesn't know that window either, for example right after you log in, it
  raises the terminal window you used last, which can be the wrong one.
- Right after an update, GNOME Shell keeps running the old extension until you
  log out. Focus keeps working meanwhile (against an extension too old to match
  by session, the binary falls back to its PID matching), and
  `claude-focus doctor` warns that an older extension is still loaded.

### No alert while you're looking at Claude

With `mode = both`, you get no banner, sound or flashing border when the window in
front is the one that has the mark: you're already looking at the session. If you
look away from a prompt without answering it, Claude Code's own notification,
about 6 seconds after the prompt opened, still alerts you. `test` always alerts.
You do get an alert while the screen is locked or GNOME's overview is open.

When claude-focus isn't sure, you get the alert:

- Claude runs in a background tab of the window in front.
- **In tmux**, another tmux window or pane is active. tmux only passes the mark on
  to the terminal's title with `set -g allow-passthrough on`; without that, you
  get every alert.
- With `mode = notify-only`, claude-focus doesn't look at your windows at all.

**Limits**

- claude-focus can't see whether you're at your desk. If you walk away with Claude's
  window in front and the screen unlocked, you won't hear it.
- In tmux, the terminal's title keeps the mark until something else sets it, even
  after Claude exits. Resume that session in another terminal, and its alerts can
  be dropped while you're looking at the old one.

**Did you turn on precise window matching in an older version?** You don't need it
any more. Remove `CLAUDE_CODE_DISABLE_TERMINAL_TITLE` from `env` in
`~/.claude/settings.json` to get Claude's own titles back.

## How soon it alerts

Claude Code sends its own notification about 6 seconds after a permission prompt, question or plan opens. claude-focus doesn't wait for it: if the prompt is still open after 1 second, you get the alert, and the session shows up in the [list](#which-sessions-are-waiting). Answer sooner and there is no alert. When Claude has finished and waits for your next message, the alert comes with Claude Code's notification, after about a minute.

Change the delay with `alert_delay_ms`, for example `claude-focus config set alert_delay_ms 3000`. With `10000` you get the alert from Claude Code's notification, as before.

- This needs `waiting_list` on and the [hooks for that list](#which-sessions-are-waiting). Without them, alerts come with Claude Code's notification.
- With auto-focus on, it takes at least 0.4 seconds: that's how long it takes before claude-focus can see whether you're [looking at the prompt](#no-alert-while-youre-looking-at-claude).
- Approving a tool sends nothing until the tool is done. claude-focus sees that a Bash command has started, but another tool that you approve within the delay can still cause an alert if it runs longer than that.
- When several agents of one session ask at the same time, you can get a second alert about 5 seconds after the first, by default [only a banner](#when-many-alerts-come-at-once).
- With `0`, you're also alerted for requests that are settled without you, such as those `claude -p` denies.

## When many alerts come at once

With several sessions, or one that asks for one thing after another, alerts can follow each other quickly. The first one does everything: it raises the window, shows the banner and plays the sound. For 10 seconds after that, other alerts of the same type only show their banner, so they don't pull you to another window while you answer the first. A permission prompt isn't held back by an alert that Claude has finished, or the other way around.

Every alert still gives a sign. Where no banner would show, with `mode = "focus-only"`, Do Not Disturb, quiet hours or urgency `"low"`, it raises the window as before (if `mode` includes focus).

Change the time with `alert_interval_ms`, for example `claude-focus config set alert_interval_ms 30000`. With `0`, every alert does everything.

After an update from a version without this, log out and back in. Until then the old extension can still raise the window each time.

## Which sessions are waiting

While claude-focus is on, its top bar icon shows how many sessions need you. Click it for the list: permission prompts, questions and plans first, then sessions that finished about a minute ago or more. Click a session to go to its window, on any workspace, and to its tmux pane if it has one. It stays listed until you answer it.

From a terminal: `claude-focus list` (add `--json` for scripts) and `claude-focus focus <session>`.

Two settings: `waiting_list` turns the menu off, `waiting_details` hides the command or question from it.

**Requirements.** The list needs Claude Code 2.1.101 or newer and a few more hooks. A new install adds them. So does `claude-focus update` or the **Install** button in Settings. If you update from source, run `make hooks` once. Older Claude Code versions ignore your whole settings file when it has hooks they don't know, so the installer leaves these out there.

**Limits**

- With Claude Code before 2.1.335, a prompt you dismiss with Esc stays listed until your next message in that session.
- An approved tool that runs long, other than a Bash command, stays listed until it finishes.
- Terminals like gnome-terminal run all windows in one process. If Claude is in a background *tab*, claude-focus goes to the window you last typed to that session in, but it can't switch to the tab.

**What it stores.** One small file per session, with the pending command or question, in `$XDG_RUNTIME_DIR/claude-focus/`, and one with the time of the last alerts. Only you can read it, and it's gone when the session ends or you log out. With `waiting_details = false` the text is still kept there, but not shown. Nothing is sent anywhere.

## Turning it on/off and configuring it

**Quick Settings tile.** After installing (and one log-out/in), a **Claude Focus** tile appears in the top-right system menu:

- **Click the tile** to turn claude-focus on or off. While it's on, a small target icon shows in the top bar.
- **Click the arrow** for the mode (Focus + notify / Focus only / Notify only), *Play sound*, *Send test notification*, and *Claude Focus Settings…*.

**Settings window.** Open it from the tile's menu or the Extensions app (`gnome-extensions prefs focus-by-pid@claude.local`). The *General* tab has every option in the config file. The [settings per type](#settings-per-type) are inside each type under *Alert me for*: tick the type, then click its arrow. *Diagnostics* has a test button, the `claude-focus doctor` results and the [debug log](#debug-log).

**Command line.** The UI drives these same commands, so they work over SSH or without GNOME:

```bash
claude-focus off                      # stop alerting (the hook stays installed)
claude-focus on
claude-focus config                   # show the effective settings
claude-focus config set mode notify-only
claude-focus config set notify_types permission_prompt,idle_prompt
claude-focus config set quiet_hours 22:00-08:00
claude-focus config set border_color ff8800
claude-focus config set extra_terminals code # another terminal, here VS Code's
claude-focus config unset quiet_hours # back to the default
claude-focus config get --json        # machine-readable (what the UI reads)
claude-focus config set debug_log true # log what alerts do (see Troubleshooting)
claude-focus update --check           # is a newer release out?
claude-focus update                   # install it (release installs only)
claude-focus update --download .      # save the new .deb or .rpm here (package installs only)
```

`config set` checks the value before writing, keeps the comments in your file, and writes atomically. A bad value exits non-zero and changes nothing. Changes take effect on the next notification — nothing to restart. The tile and the settings window watch the file, so a change made in one place shows up in the others.

"Off" means the Notification hook returns immediately. Only the title at the start of a session is still set.

## How It Works

Claude Code supports [hooks](https://code.claude.com/docs/en/hooks) — shell commands that run in response to lifecycle events. Claude-focus registers itself as a **Notification hook** in `~/.claude/settings.json`. Whenever Claude Code emits a notification event, it pipes a JSON payload to `claude-focus` via stdin.

For permission prompts, questions and plans it uses the **PermissionRequest hook**, which comes as soon as one opens. That hook starts a small background process that waits for `alert_delay_ms`, checks that the prompt is still open, and then does the same as below. Claude doesn't wait for it.

The flow:

```
Claude Code emits notification, or a prompt has been open for alert_delay_ms
    → pipes JSON to claude-focus via stdin
        → reads config from ~/.config/claude-focus/config.toml
        → checks if notification_type matches configured types
        → adds the mark to the terminal's title
        → attempts auto-focus via the GNOME Shell extension, KWin, Sway or X11, unless there was
          just another alert
        → sends desktop notification via notify-send, unless you're looking at that session
        → plays sound via the first available player (pw-play → paplay → canberra-gtk-play → ffplay),
          unless there was just another alert
        → always exits 0, after 4 seconds at most (never blocks Claude Code)
```

### Architecture

```
┌─────────────────────┐
│     Claude Code     │
│                     │
│  Notification hook  │──stdin JSON──▶┌──────────────┐
│                     │               │ claude-focus  │
└─────────────────────┘               │  (Rust CLI)   │
                                      └──┬───┬───┬───┘
                                         │   │   │
                          ┌──────────────┘   │   └──────────────┐
                          ▼                  ▼                  ▼
                    ┌───────────┐    ┌──────────────┐    ┌─────────────┐
                    │ GNOME     │    │ notify-send  │    │ sound player│
                    │ extension,│    │ (desktop     │    │ (pw-play or │
                    │ KWin, Sway│    │  notification│    │  another)   │
                    │ or X11    │    │  )           │    │             │
                    └───────────┘    └──────────────┘    └─────────────┘
                    Auto-focus        Visual alert        Audio alert
```

**Three components:**

- **Rust CLI** (`~/.local/bin/claude-focus`, or `/usr/bin/claude-focus` from a package) — the hook binary. Reads JSON from stdin, loads config, dispatches notifications and focus requests. No runtime dependencies beyond standard Linux tools.
- **GNOME Shell Extension** (`focus-by-pid@claude.local`) — runs inside GNOME Shell, exposes D-Bus methods to raise a terminal window by session marker or PID (see [Security](#security)). Auto-focus on GNOME goes through it. On Wayland it can't do without, because a program outside the compositor can't raise another program's window there. On X11 it [can](#gnome-without-the-extension). On other desktops the CLI does this itself (see [Supported desktops](#supported-desktops)).
- **Config file** (`~/.config/claude-focus/config.toml`) — controls all behavior.

### Supported desktops

claude-focus picks the way to raise a window by the desktop it runs on. There is nothing to set.

| | GNOME | KDE Plasma on Wayland | Sway | Other desktops on X11 | Other desktops on Wayland |
|---|---|---|---|---|---|
| Notification and sound | ✓ | ✓ | ✓ | ✓ | ✓ |
| Brings the terminal to the front, also from another workspace | ✓ | ✓ | ✓ | ✓ | – |
| [No alert while you're looking at Claude](#no-alert-while-youre-looking-at-claude) | ✓ | ✓ | ✓ | ✓ | – |
| Flashing border | ✓ | ✓ | ✓ | ✓ | – |
| Tile, settings window and [list of waiting sessions](#which-sessions-are-waiting) in the top bar | ✓ | use the command line | use the command line | use the command line | use the command line |
| Do Not Disturb | no banner and no sound | up to the desktop; sound still plays | up to the desktop; sound still plays | up to the desktop; sound still plays | up to the desktop; sound still plays |
| How | the extension, or on X11 [without it](#gnome-without-the-extension) too | a script that KWin runs | Sway's IPC socket | a request to the window manager (`_NET_ACTIVE_WINDOW`) | |
| Versions | GNOME Shell 45 to 51, on X11 older ones too | tested with 5.27 and 6.6 | tested with 1.9 | tested with Openbox, Xfwm4 (Xfce), Marco (MATE), Muffin (Cinnamon), i3, Metacity and KWin | |

- It looks at these in order: `XDG_CURRENT_DESKTOP` names GNOME; `SWAYSOCK` is set; `WAYLAND_DISPLAY` is set (then `XDG_CURRENT_DESKTOP` has to name KDE); `DISPLAY` is set.
- Budgie and GNOME Flashback name GNOME too, but can't run the extension. They count as other desktops.
- The X11 support is built in: you don't need `wmctrl` or `xdotool`.
- The border goes along with the window, and clicks go through it. It's gone when the window closes, and hidden while that is minimized or on another workspace. On GNOME, a window in front of the terminal covers the border too. Elsewhere the border is on top of all windows, so it hides when you go to a window in front of the terminal.
- Change its look with `border_color` and `border_width`, or in the settings window. The width follows the scaling of your display, except on X11 without the GNOME extension. After an update from a version without these settings, GNOME shows the default border until you log out and back in.

#### GNOME without the extension

GNOME Shell can't run the extension before version 45, and otherwise only does so once you've logged out and back in after installing. Without it on X11, claude-focus raises the window as it does on [other desktops on X11](#supported-desktops): with the flashing border, and without an alert while you're looking at Claude. The tile, the settings window and the list of waiting sessions do need the extension, so use the command line for those.

This also goes for an extension that you've switched off yourself. If you don't want auto-focus, use `claude-focus config set mode notify-only`.

On Wayland, only the notification and the sound work without the extension.

### Process Tree Walking (tmux-aware)

To auto-focus, claude-focus needs to find the terminal window's PID. It walks `/proc/<pid>/stat` upward from Claude Code's process, checking each process name against known terminals (gnome-terminal, GNOME Console, Ptyxis, Ghostty, kitty, alacritty, wezterm, foot, konsole, etc.).

`claude-focus doctor`, run in a terminal, tells whether it knows that one. If not, it lists the names of the processes above it. Add the one that is your terminal, for example:

```bash
claude-focus config set extra_terminals code   # the terminal in VS Code
```

Without that, claude-focus still finds the window when its title has the [mark](#right-window-every-time-multiple-sessions). Adding a name can't help if the terminal starts your shell outside of itself, as Ptyxis does when it's installed as a Flatpak: then no process above Claude Code has the window.

If it encounters a **tmux server** in the process tree, it asks that server for its clients and continues walking from those, until it finds a terminal: from the ones that show the session, or from all of them if none does. It waits at most a second for each answer from tmux. A visited-PID set prevents infinite cycles.

To add a terminal to the known list, add it in both `src/process_tree.rs` and `extension/windowMatch.js`; a test fails if they differ.

### Security

The extension listens on your **session bus**, and claude-focus assumes a single-user session: every process that can connect to that bus runs as you, and is trusted. Callers are not authenticated. That would add little, since a program running as you can already read your files and run commands.

What the extension does limit is what a call can do:

- **By PID** (`ActivateByPid`, `HighlightByPid`, and the PID fallback in `RaiseSession`), it only raises windows whose process name is a known terminal or in your `extra_terminals`. Any other PID returns `false`. claude-focus itself never calls `ActivateByPid`, which is there for trying things out by hand. `HighlightByPid` is also kept for claude-focus versions from before `HighlightBySession`, and that one for versions from before `RaiseSession`.
- **By session marker** (`RaiseSession`, `HighlightBySession`, and `IsSessionFocused`, which only tells whether that window is focused), it only accepts a complete `[cf:<id8>]` tag, not arbitrary title text.

These limits prevent misuse, but they are not a security boundary. Another program in your session can still raise one of your terminals, give itself a terminal's process name, or put a marker in its own window title.

claude-focus calls the extension through GNOME Shell's own bus name, `org.gnome.Shell`, and trusts the answer: "already focused" skips the banner and sound. The extension also owns `org.gnome.Shell.Extensions.FocusByPid`, but claude-focus doesn't use it, because GNOME releases it whenever the screen locks and another program could then claim it. A program can still take over `org.gnome.Shell` itself by asking to replace the Shell, and could then receive the focus requests and suppress alerts.

On KDE Plasma, claude-focus trusts whatever owns `org.kde.KWin` in the same way. It gives KWin small scripts (`src/kwin.js`, and `src/kwin_border.qml` for the border) through a file in `$XDG_RUNTIME_DIR/claude-focus/` that only you can read, and removes it right after. On Sway and X11, any program of yours can list and raise windows by itself.

If you give untrusted software access to your session bus (for example a Flatpak app with `--socket=session-bus`), it can make these calls too.

## Requirements

- **Linux** with a desktop. Auto-focus needs any desktop on X11, or on Wayland GNOME Shell 45 to 51, KDE Plasma or Sway (see [Supported desktops](#supported-desktops))
- **Rust toolchain** 1.89 or newer, only when installing from source (release tarballs are prebuilt). With rustup, the first build downloads the version in `rust-toolchain.toml`, the one that CI and releases use
- **notify-send** (usually pre-installed)
- A sound player, if you turn on sound alerts — the first one found is used: **pw-play** (PipeWire), **paplay** (PulseAudio), **canberra-gtk-play**, or **ffplay**
- **Claude Code** with hooks support

## Installation

| | Install | Update | Remove |
|---|---|---|---|
| Ubuntu, Debian | [`.deb`](#ubuntu-and-debian-deb) | [**Download** in Settings](#updating-a-package), then install it | `claude-focus setup --remove`, then `sudo apt remove claude-focus` |
| Fedora | [`.rpm`](#fedora-rpm) | the same `dnf` command again, or [**Download** in Settings](#updating-a-package) | `claude-focus setup --remove`, then `sudo dnf remove claude-focus` |
| Any distribution, in your home folder | [tarball](#any-distribution-tarball) | `claude-focus update`, or **Install** in Settings | `uninstall.sh` |
| | [from source](#from-source) | `git pull && make update` | `make uninstall` |

None of these need Rust, except building from source. They are for x86_64 and aarch64.

Use one of them. If you have claude-focus from a tarball or from source and want the package, run `uninstall.sh` first: a copy in your home folder is used instead of the package's. `claude-focus doctor` warns when there are two.

### Ubuntu and Debian (.deb)

There are packages from the first release after 0.5.0.

```bash
ARCH=$(uname -m)
curl -fsSLO https://github.com/mmmarkk01/claude-focus/releases/latest/download/claude-focus-$ARCH.deb
sudo apt install ./claude-focus-$ARCH.deb
claude-focus setup        # as yourself, without sudo
```

### Fedora (.rpm)

```bash
sudo dnf install https://github.com/mmmarkk01/claude-focus/releases/latest/download/claude-focus-$(uname -m).rpm
claude-focus setup        # as yourself, without sudo
```

### What `claude-focus setup` does

A package is installed for everyone on the computer, and can't change your own settings. So each user runs `claude-focus setup` once. It:

1. creates the default config at `~/.config/claude-focus/config.toml`, if there is none
2. merges the hooks into `~/.claude/settings.json`, like [the installer](#what-the-installer-does)
3. enables the GNOME Shell extension, from your next log-in
4. runs `claude-focus doctor`

You can run it again at any time, such as when `doctor` says that a hook is missing.

**Before you remove the package, run `claude-focus setup --remove`.** It takes the hooks out again, disables the extension, and deletes the debug log and other files that aren't your config. Without it, Claude Code reports an error for each hook, as the program is gone. Did you forget? Install the package again, run it, and remove the package.

### Updating a package

There is no apt or dnf repository, so your system's updates don't include claude-focus. The Quick Settings menu shows *Update available* when there is a newer release. Click **Download** in Settings ▸ Diagnostics ▸ Updates: it saves the new package in your Downloads folder, checks it against `SHA256SUMS`, and shows the command that installs it. Installing takes your administrator password, so claude-focus doesn't do that itself.

In a terminal, on Ubuntu and Debian:

```bash
claude-focus update --download . && sudo apt install ./claude-focus-$(uname -m).deb
```

### Any distribution (tarball)

Pick your architecture (`uname -m` prints `x86_64` or `aarch64`), then download, verify and install:

```bash
ARCH=$(uname -m)
curl -fsSLO https://github.com/mmmarkk01/claude-focus/releases/latest/download/claude-focus-$ARCH-linux.tar.gz
curl -fsSLO https://github.com/mmmarkk01/claude-focus/releases/latest/download/SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
tar xzf claude-focus-$ARCH-linux.tar.gz
./claude-focus/install.sh
```

`SHA256SUMS`, which has the packages too, only shows that a download isn't damaged. To check that this repository's release workflow built it, use the [GitHub CLI](https://cli.github.com), also for a package (older releases, 0.5.0 among them, don't have this):

```bash
gh attestation verify claude-focus-$ARCH-linux.tar.gz --repo mmmarkk01/claude-focus
```

The binary is fully static, so it runs on any Linux distribution. The tools under [Requirements](#requirements) still come from your system.

**Updating:** run `claude-focus update`, or click **Install** in Settings ▸ Diagnostics ▸ Updates. When a newer release is out, the Quick Settings menu also shows *Update available*. The update:
1. downloads the release for your CPU and checks it against the release's `SHA256SUMS`
2. runs that release's `install.sh --bin --ext`, then `install.sh --hooks`

Your config is left as it is. In your Claude Code settings it only adds claude-focus hooks that are missing. You're only asked to log out if a part of the extension that GNOME Shell loads changed; a new settings window only needs closing and reopening. Doing it by hand works too: download the new tarball as above and run `./claude-focus/install.sh --bin --ext --hooks`.

**Update checks:** the tile asks the GitHub API for the latest release about once every 6 hours. That is a plain request with nothing about you or your setup. Turn it off in Settings ▸ Diagnostics, or with `claude-focus config set check_for_updates false`. `claude-focus update --check` works either way.

`claude-focus update` only replaces binaries installed from a release's tarball. One from a package or built from source leaves itself alone and says how to update it. Pass `--force` to switch a build from source to the prebuilt release.

**Uninstalling:** `./claude-focus/uninstall.sh` (from any release's tarball).

### From source

```bash
git clone https://github.com/mmmarkk01/claude-focus ~/git_repos/claude-focus
cd ~/git_repos/claude-focus
./scripts/install.sh      # or: make install
```

Update with `git pull && make update` (see [Updating & Development](#updating--development)).

### What the installer does

1. Build the Rust binary (`cargo build --release`), or use the prebuilt one in a release tarball
2. Copy it to `~/.local/bin/claude-focus`
3. Install the GNOME Shell extension to `~/.local/share/gnome-shell/extensions/focus-by-pid@claude.local/`
4. Create the default config at `~/.config/claude-focus/config.toml` (skips if it already exists)
5. Merge the hooks into `~/.claude/settings.json`: Notification, SessionStart, and those for the [list of waiting sessions](#which-sessions-are-waiting) (safe merge, won't overwrite existing settings)
6. Enable the GNOME Shell extension

### Post-Install

- **Desktop notifications** work immediately, and so does sound once you [turn it on](#turning-it-onoff-and-configuring-it)
- On GNOME, **auto-focus** and the **Claude Focus tile** in the top-right system menu require a logout/login (or GNOME Shell restart) to load the extension. On X11, auto-focus [works without it](#gnome-without-the-extension)
- On other [supported desktops](#supported-desktops), **auto-focus** works immediately. The installer puts the extension there too, but only GNOME uses it

### Verify the Extension (GNOME, after re-login)

```bash
gnome-extensions info focus-by-pid@claude.local

# Test the D-Bus interface: look for "extension answering on D-Bus"
claude-focus doctor
```

## Updating & Development

Already installed and just want your local changes live? The two artifacts update very differently:

- **The binary** (`src/*.rs`) hot-swaps instantly — the Notification hook spawns a fresh process on every event, so a rebuilt binary is used on the very next notification. No restart.
- **The GNOME extension** (everything in `extension/` but `prefs.js`) needs GNOME Shell to reload it. On **Wayland** that means **log out and back in** (`Alt+F2 → r` is X11-only). The tooling only nags you to log back in when one of these actually changed. A new version number in `metadata.json` doesn't count when it comes with a settings window change and nothing else, and a new `version-name` never does.
- **The settings window** (`prefs.js`) runs in its own process: just close it, wait a few seconds and reopen it. If the Extensions app is open, close that too, or you get the old window again. `make ext` says so instead of asking for a log-out when only `prefs.js` and the version number changed. Until your next log-in, the window's Version row keeps showing the old number and `claude-focus doctor` still warns that the running extension is older than the installed one: `doctor` compares version numbers and can't see which files changed.

A `Makefile` wraps `scripts/install.sh` with granular targets:

| Command | What it does | When |
|---|---|---|
| `make update` | rebuild + reinstall binary **and** extension | everyday "deploy what I changed" |
| `make bin` | rebuild + reinstall the binary only | the common Rust change — live instantly |
| `make ext` | reinstall the extension only | changed anything in `extension/` (prints log-out/in notice only if the Shell needs it) |
| `make hooks` | add missing Claude Code hooks | once, after updating to a version that needs more |
| `make install` | full install (binary + extension + config + hook + enable) | first-time setup |
| `make watch` | auto-rebuild + reinstall the binary on every source save | tight inner loop (needs `cargo install cargo-watch`) |
| `make uninstall` | remove everything (config preserved) | |
| `make check` | run the dependency-free test suite | before committing |
| `make help` | list all targets | |

`scripts/install.sh` still works directly with no arguments (full install) for anyone not using `make`; it also accepts `--bin`, `--ext` and `--hooks`.

## Versioning

claude-focus carries **two independent version numbers on purpose** — they use incompatible schemes and are *not* meant to match:

| Artifact | Field | Scheme | Tracks |
|---|---|---|---|
| CLI binary | `Cargo.toml` `version` | semver `MAJOR.MINOR.PATCH` (e.g. `0.1.0`) | the released tool — printed by `claude-focus --version` |
| GNOME extension | `extension/metadata.json` `version` | bare integer (e.g. `1`), **mandated by GNOME**, which rejects non-integer extension versions | the extension revision GNOME Shell has loaded |

`extension/metadata.json` also has a `version-name`, which is the CLI's version again. GNOME's Extensions app shows it instead of the integer. Nothing in claude-focus reads it.

**Bump rule:** whenever you change anything under `extension/` (any `.js` file, the stylesheet, the icon, or `metadata.json` itself), increment the `metadata.json` integer `version` by one. Only `version-name` doesn't count: [release-please](#releasing) sets it for every release. The crate's semver in `Cargo.toml` is unrelated to the extension integer: [release-please](#releasing) bumps it, so don't edit it by hand.

CI enforces both halves: `tests/version_truth.rs` checks each scheme stays well-formed and that `Cargo.toml` matches release-please's manifest and the `version-name`, and a pull-request check fails if a file in `extension/`, `metadata.json` included, changed without the `metadata.json` integer being bumped.

The settings UI and the binary are separate pieces that can briefly disagree: the binary updates instantly, but GNOME Shell keeps the old extension until you log out. `claude-focus config get --json` reports an `api` number and the UI only drives a binary whose `api` matches its own exactly. If the binary is older, the tile says "Update needed"; if it's newer, "Log out to finish update". Bump `API_VERSION` in `src/config_cmd.rs` (and `REQUIRED_API` in `extension/cliOutput.js`) when that JSON shape or a key's meaning changes incompatibly.

## Releasing

Releases come from `staging`, and [release-please](https://github.com/googleapis/release-please) does the version, changelog and tag.

1. Merge pull requests into `staging`. Their titles decide the next version (see [CONTRIBUTING.md](https://github.com/mmmarkk01/claude-focus/blob/staging/CONTRIBUTING.md)). Leave the title as it is in the merge box: release-please reads the commit, which the title check doesn't see.
2. release-please opens a pull request titled `chore(staging): release X.Y.Z` and keeps it up to date. It bumps `Cargo.toml`, `Cargo.lock`, `.release-please-manifest.json` and the `version-name` in `extension/metadata.json`, and adds to `CHANGELOG.md`. Types that don't release, such as `docs` and `ci`, don't open one.
3. On that pull request, click **Approve workflows to run** to start its checks. GitHub asks for this again each time release-please updates it.
4. Merge it when you want to release. First wait for the Release Please run of your last merge to finish, and check that the pull request lists that change (if its type releases). Merge too early and the change ships under the old version, missing from every changelog. `.github/workflows/release-please.yml` tags `vX.Y.Z` and creates a draft release with the changelog, then calls `.github/workflows/release.yml`, which:
   - checks that the tag matches `Cargo.toml`
   - runs the full CI suite
   - builds static x86_64 and aarch64 binaries
   - packages them with `scripts/package-release.sh`, which adds the licenses of everything compiled into the binary and stops if a crate has none
   - makes a `.deb` and an `.rpm` from each tarball, with `scripts/package-native.sh`
   - test-installs each tarball with no Rust present, and each package in a clean Ubuntu or Fedora container (`tests/test_packages.sh`)
   - signs a record of where the files were built (build provenance), for `gh attestation verify`
   - attaches the files and `SHA256SUMS`, then publishes the release

Don't push version tags by hand. To choose the version yourself, such as 1.0.0, add `Release-As: 1.0.0` in the merge box, as the last line of the message, below any `Co-authored-by` lines.

The release stays a draft until its files are attached, so `claude-focus update` and the install links never see one without them. Don't publish the draft yourself while it builds.

The integer `version` in `extension/metadata.json` isn't part of this. Bump it by hand in the pull request that changes the extension (see [Versioning](#versioning)).

**If a build fails**, the release stays a draft and users keep getting the previous one. Run it again for the same tag:

```bash
gh workflow run release.yml --ref vX.Y.Z -f tag=vX.Y.Z
```

- `--ref` uses the workflow files from that tag, so a CI step added later can't fail the old code. Leave it out only when the workflow itself was broken.
- If only the build failed, "Re-run failed jobs" on the Release Please run works too. "Re-run all jobs" doesn't: it ends green without publishing, because release-please has nothing left to create.
- If the `release PR` job failed, use "Re-run failed jobs". If that ends green and the release is still a draft without files, use the command above. If a second draft for the version appears, delete the one without files on the Releases page.
- If the code in that tag is the problem, running it again won't help. Merge a `fix:` pull request, release the next version, and delete the stuck draft on the Releases page. Its changes stay in `CHANGELOG.md`.
- If only the last step fails, with a 403 or 404, GitHub may be refusing to let the workflow publish because the workflow files changed on `staging` after the tag. Check that `gh release view vX.Y.Z` lists a tarball, a `.deb` and an `.rpm` for both architectures, and `SHA256SUMS`. If it does, publish with `gh release edit vX.Y.Z --draft=false` (your `gh` login needs the `workflow` scope), adding `--latest=false` if a newer version is already published. If not, run the workflow again.
- If a draft was published by hand before its files were attached, the workflow refuses to fill it. Run `gh release edit vX.Y.Z --draft`, then run the workflow again.

The asset names (`claude-focus-<arch>-linux.tar.gz`, `claude-focus-<arch>.deb` and `.rpm`, no version in the name) are what make the `releases/latest/download/…` links in [Installation](#installation) and `claude-focus update` work. Keep them stable. Release binaries are built with `CLAUDE_FOCUS_CHANNEL=release`, which is what lets `claude-focus update` replace them. The packages have the same binary. It knows that it's from a package by `share/claude-focus/channel` next to its `bin` folder, which holds `deb` or `rpm`. If you package claude-focus yourself, for the AUR for example, put that file in too, with a name of your own: then it leaves updating to the package manager, and `claude-focus setup` has the hooks run your binary.

The repository needs two settings for this:
- **Settings ▸ Actions ▸ General ▸ Allow GitHub Actions to create and approve pull requests** is on. Without it release-please can't open its pull request.
- The `staging` ruleset requires the `conventional title` check.

## Using It Globally with Claude Code

The install script configures claude-focus as a **global** hook — it applies to all Claude Code sessions, in every project directory. The hook is registered in your user-level settings file:

**`~/.claude/settings.json`**
```json
{
  "hooks": {
    "Notification": [
      {
        "matcher": "*",
        "hooks": [
          {
            "type": "command",
            "command": "/home/<you>/.local/bin/claude-focus"
          }
        ]
      }
    ]
  }
}
```

The `"matcher": "*"` means it triggers for all notification types. Filtering is handled by claude-focus itself via the config file, so you only need one hook entry for alerts. `install.sh` also adds `SessionStart` ([window titles](#right-window-every-time-multiple-sessions)) and the hooks for the [list of waiting sessions](#which-sessions-are-waiting).

### Manual Setup (if not using install.sh)

If you prefer to set it up manually, add the hook to `~/.claude/settings.json`:

```bash
# Build
cd ~/git_repos/claude-focus
cargo build --release

# Copy binary
cp target/release/claude-focus ~/.local/bin/

# Add to Claude Code settings (edit manually or use jq)
# Add the hooks.Notification entry shown above to ~/.claude/settings.json
```

With only that entry you get alerts, but no [list of waiting sessions](#which-sessions-are-waiting), and prompts alert [a few seconds later](#how-soon-it-alerts). `./scripts/install.sh --hooks` adds all the hooks and nothing else. `claude-focus setup` adds them too, with the [rest that you need](#what-claude-focus-setup-does).

Whenever the scripts or `claude-focus setup` change `settings.json`, they keep the previous version next to it, in `settings.json.claude-focus.bak`. A hook for a claude-focus that is installed elsewhere is changed to the new one, so that you don't get two alerts.

### One project

The settings are the same for every project. Claude Code [adds a project's hooks to your global ones](https://code.claude.com/docs/en/hooks), so a claude-focus hook in the project's `.claude/settings.json` can't replace or narrow the global hook.

To silence one project, turn off hooks there. This goes for all hooks, not only those of claude-focus. In the project's `.claude/settings.local.json`:

```json
{
  "disableAllHooks": true
}
```

## Configuration

Use the settings window or `claude-focus config set` (above), or edit `~/.config/claude-focus/config.toml` by hand:

```toml
# Master switch. false = do nothing on notifications (hook stays installed).
# Toggle from the GNOME Quick Settings menu or `claude-focus on` / `off`.
enabled = true

# Mode: "both", "focus-only", "notify-only"
mode = "both"

# Which notification types trigger action
# Available: permission_prompt, idle_prompt, auth_success, elicitation_dialog
notify_types = ["permission_prompt", "idle_prompt", "elicitation_dialog"]

# How long the border around the window flashes (ms), up to a minute. Also the
# timeout of the banner, but GNOME decides that by itself.
notification_timeout_ms = 5000

# The border's width in pixels, up to 50, and its color. 0 = no border.
border_width = 3
border_color = "#00ff41"

# How long a permission prompt, question or plan may stay open before the alert
# (ms). Answer sooner and there is none. 10000 = wait for Claude Code's own
# notification, about 6 seconds. Needs waiting_list = true.
alert_delay_ms = 1000

# After an alert, others of the same type only show a banner for this long (ms):
# they don't raise the window or play the sound again. 0 = every alert does.
alert_interval_ms = 10000

# Sound alert
play_sound = false
sound_file = "/usr/share/sounds/freedesktop/stereo/bell.oga"

# Quiet hours: suppress banner + sound during this local-time window
# (auto-focus still runs). Format "HH:MM-HH:MM", may wrap past midnight.
# quiet_hours = "22:00-08:00"

# List the sessions that are waiting for you in the GNOME top bar.
waiting_list = true

# Show the command or question in that list. false = only the project and why
# it's waiting.
waiting_details = true

# Terminals that claude-focus doesn't know by itself, by the name of their process.
# `claude-focus doctor` tells whether it knows yours. Example: ["code"] for the
# terminal in VS Code.
extra_terminals = []

# Let the GNOME Quick Settings tile check GitHub for a newer release (about
# every 6 hours; it sends nothing but the request). `claude-focus update
# --check` works either way.
check_for_updates = true

# Write down what every alert does and why, for when one doesn't come. The log is
# ~/.local/state/claude-focus/debug.log. It leaves out what Claude asks or says.
debug_log = false

# Settings for one type of notification, instead of the ones above or its own
# banner. Whether it alerts at all is up to notify_types. Keep these at the end:
# what comes after a [notify.…] line belongs to it.
#
# urgency: "low" (GNOME shows no banner, only an entry in its list), "normal", or
#   "critical" (stays until you close it, also over a fullscreen window)
# title: the project's name still comes after it
# sound: a file, or "none". play_sound = false turns this off too
# ignore_dnd: alert during Do Not Disturb too. Needs urgency = "critical"
#
# [notify.permission_prompt]
# urgency = "critical"
# title = "Claude needs you"
# sound = "/usr/share/sounds/freedesktop/stereo/dialog-warning.oga"
# ignore_dnd = true
```

### Options

| Option | Values | Default | Description |
|---|---|---|---|
| `enabled` | `true` / `false` | `true` | Master switch. `false` = ignore notifications (the hook stays installed) |
| `mode` | `"both"`, `"focus-only"`, `"notify-only"` | `"both"` | What actions to take |
| `notify_types` | Array of type strings | `["permission_prompt", "idle_prompt", "elicitation_dialog"]` | Which notification types to act on |
| `notification_timeout_ms` | Integer (ms), up to `600000` | `5000` | How long the border around the window flashes, but never more than `60000`. Also the timeout of the banner, but GNOME decides that by itself |
| `border_width` | Integer (pixels), up to `50` | `3` | How wide that border is. `0` = no border: the window still comes to the front |
| `border_color` | `"#rrggbb"` | `"#00ff41"` | Its color. In a shell, put it in quotes or leave out the `#` |
| `alert_delay_ms` | Integer (ms), up to `60000` | `1000` | How long a permission prompt, question or plan may stay open [before the alert](#how-soon-it-alerts) |
| `alert_interval_ms` | Integer (ms), up to `600000` | `10000` | How long after an alert others of the same type [only show a banner](#when-many-alerts-come-at-once) |
| `play_sound` | `true` / `false` | `false` | Whether to play an audio alert |
| `sound_file` | File path | `"/usr/share/sounds/freedesktop/stereo/bell.oga"` | Path to the `.oga` sound file |
| `waiting_list` | `true` / `false` | `true` | Track [waiting sessions](#which-sessions-are-waiting) and list them in the top bar |
| `waiting_details` | `true` / `false` | `true` | Show the command or question in that list |
| `extra_terminals` | Array of process names | `[]` | [Terminals that claude-focus doesn't know](#process-tree-walking-tmux-aware) by itself |
| `check_for_updates` | `true` / `false` | `true` | Let the Quick Settings tile check GitHub for a newer release (about every 6 hours) |
| `debug_log` | `true` / `false` | `false` | Keep a [debug log](#debug-log) of what every alert does and why |
| `quiet_hours` | `"HH:MM-HH:MM"` or unset | unset | Suppress banner + sound during this local-time window (auto-focus still runs, when `mode` includes focus); may wrap past midnight |
| `[notify.<type>]` | Table | none | [Settings for one type](#settings-per-type) of notification |

### Notification Types

| Type | When It Fires |
|---|---|
| `permission_prompt` | Claude Code needs permission to run a tool (file edit, bash command, etc.), asks you a question, or has a plan to review |
| `idle_prompt` | Claude Code has finished and is waiting for your next message |
| `elicitation_dialog` | An MCP server asks you for input |
| `auth_success` | Authentication completed |

Permission prompts fire as **critical** (persistent) notifications so they cut through; the other types fire as **normal**. You can [change that](#settings-per-type).

### Settings per type

Each type can have its own urgency, title and sound. Set them in the settings window, or:

```bash
# Get permission prompts during Do Not Disturb too
claude-focus config set notify.permission_prompt.ignore_dnd true

# Another sound for permission prompts, and none when Claude has finished
claude-focus config set play_sound true
claude-focus config set notify.permission_prompt.sound /usr/share/sounds/freedesktop/stereo/dialog-warning.oga
claude-focus config set notify.idle_prompt.sound none

# Back to the default, and see the result
claude-focus config unset notify.idle_prompt.sound
claude-focus test permission_prompt
```

| Setting | Values | Without it |
|---|---|---|
| `urgency` | `"low"`: GNOME shows no banner, only an entry in its list of notifications. `"normal"`: a banner, but not over a fullscreen window. `"critical"`: always a banner, which stays until you close it | `"critical"` for `permission_prompt`, else `"normal"` |
| `title` | Text. The project's name still comes after it | The type's own title, like "Claude Code — Permission Required" |
| `sound` | File path, or `"none"`. With `play_sound = false` there is no sound at all | `sound_file` |
| `ignore_dnd` | `true`: alert during Do Not Disturb too. Only with urgency `"critical"`, since GNOME shows no other banners then. Quiet hours still count | `false` |

These settings don't turn alerts for a type on: `notify_types` does that. In the settings window, each type under *Alert me for* opens to show them. In the file, put them at the end, as in the example [above](#configuration): what comes after a `[notify.…]` line belongs to that type. `claude-focus doctor` and the settings window warn about a setting that ended up there by mistake.

### Available Sounds

The default freedesktop sounds are at `/usr/share/sounds/freedesktop/stereo/`. Some good options:

| Sound | File |
|---|---|
| Bell (default) | `bell.oga` |
| Complete | `complete.oga` |
| Warning | `dialog-warning.oga` |
| Window attention | `window-attention.oga` |
| Alarm | `alarm-clock-elapsed.oga` |

Preview them with: `pw-play /usr/share/sounds/freedesktop/stereo/bell.oga`

## Testing

```bash
# Try out an alert of each type, or only one. This raises the window and shows
# the banner whatever `mode` says, and plays the sound if play_sound is on
claude-focus test
claude-focus test permission_prompt

# Do what Claude Code does: send the hook a notification
echo '{"notification_type":"permission_prompt","message":"Test alert"}' | ~/.local/bin/claude-focus

# Test with different notification types
echo '{"notification_type":"idle_prompt","message":"Claude is waiting"}' | ~/.local/bin/claude-focus

# Test that ignored types are silent
echo '{"notification_type":"auth_success","message":"Logged in"}' | ~/.local/bin/claude-focus
```

## Uninstalling

A package: `claude-focus setup --remove`, then remove it with your [package manager](#installation). A tarball: its `uninstall.sh`. From source:

```bash
cd ~/git_repos/claude-focus
./scripts/uninstall.sh
```

The script takes its hooks out of Claude Code settings first, and stops if it can't. Then it removes the binary, GNOME extension, update-check cache, debug log and list of waiting sessions. Other tools' hooks are left alone. So is `CLAUDE_CODE_DISABLE_TERMINAL_TITLE`, which you or an older version can have set: the script tells you if it's there, and removing it gives Claude's own terminal title back. Your config file at `~/.config/claude-focus/config.toml` is preserved (delete it manually if you want).

Did you set `BIN_DIR`, `EXT_DIR`, `CONFIG_DIR` or `SETTINGS_FILE` for `install.sh`? Then set the same ones for this script.

## Troubleshooting

Start with `claude-focus doctor`. It checks what alerts use in your `mode` and on your desktop: nothing about notifications and sound with `focus-only`, nothing about auto-focus with `notify-only`, and nothing about the GNOME extension outside GNOME. If it finds nothing, the debug log tells what happened.

For scripts, `claude-focus doctor --json` prints the same checks as JSON. Both exit with 1 if a check fails, but not for a warning.

### Debug log

Turn on *Keep a debug log* in Settings ▸ Diagnostics, or run `claude-focus config set debug_log true`. It works at once, also for sessions that are already open. Wait for the alert that goes wrong, then read `~/.local/state/claude-focus/debug.log` (or the same under `$XDG_STATE_HOME`):

- each hook event, and why there was no alert for it
- the settings, desktop and session type the alert went by
- the search for the terminal, process by process, and what came of raising its window
- every program that was started or couldn't be, and the errors it printed, on lines without a time (for example `notify-send` without a notification daemon)

What Claude asks or says isn't in it, but session ids, process names and file paths are. Only you can read it, and nothing is sent anywhere. Times are in UTC.

The log stays small: past 1 MB it's renamed to `debug.log.old`, over the one that was there, and a new one starts. To delete both, use the bin next to *Log file* in the settings window, or `rm ~/.local/state/claude-focus/debug.log*`. You can do that while the log is on.

To log a single session, or when the config file itself is broken, start Claude Code with `CLAUDE_FOCUS_DEBUG=1 claude`. The variable goes before the setting, so `CLAUDE_FOCUS_DEBUG=0` keeps a session out of the log.

### Common problems

**Nothing happens at all?**
- Check it isn't switched off: `claude-focus config` should show `enabled = true` (turn it on with `claude-focus on` or the Quick Settings tile). `claude-focus doctor` warns when it's off.

**Your settings are ignored?**
- If `config.toml` can't be read, for example because of a missing quote or a `mode` that doesn't exist, every setting goes back to its default until you fix it, so that you don't miss alerts. Each alert says so, and the Quick Settings tile shows *Config error*
- A misspelled name, or a number that is too high, only affects that setting
- `claude-focus doctor` and the settings window say what's wrong in both cases

**No Claude Focus tile in Quick Settings?**
- Log out and back in after installing or updating the extension
- Check for errors: `journalctl /usr/bin/gnome-shell -b | grep claude-focus` — if the tile fails to load, auto-focus keeps working
- If the tile says **Not installed** or **Update needed**, run `make install` / `make update`, then open the tile's menu again

**No sound?**
- Check that `play_sound = true` in your config
- Did another alert come just before? Then [only a banner](#when-many-alerts-come-at-once) is normal
- Run `claude-focus doctor` — it reports which sound player was found
- Test the player directly, e.g. `pw-play /usr/share/sounds/freedesktop/stereo/bell.oga` (or `paplay …`)
- If no player is found, install one: `sudo apt install pipewire-bin` (PipeWire) or `sudo apt install pulseaudio-utils` (PulseAudio)
- Some sound files are very quiet — try `bell.oga` or `alarm-clock-elapsed.oga`

**No notification popup?**
- Test `notify-send` directly: `notify-send "Test" "Hello"`
- claude-focus **respects** GNOME Do Not Disturb: while DND is on, banners and sound are suppressed (auto-focus still works, when `mode` includes focus). Turn DND off, or check `quiet_hours` in your config, if you expect a banner and see none. To get some alerts during DND, use [`ignore_dnd`](#settings-per-type).
- With urgency `"low"`, GNOME only adds it to its list of notifications

**Auto-focus not working?**
- Run `claude-focus doctor`. It tells whether auto-focus works on your desktop, and warns when it doesn't: see [Supported desktops](#supported-desktops). With `mode = focus-only` that's a failure, because alerts then do nothing at all
- Is your desktop supported, but not recognized? Claude Code has to run with the desktop's own `XDG_CURRENT_DESKTOP`, `WAYLAND_DISPLAY`, `DISPLAY` and `SWAYSOCK`, which it may lack in a tmux server from an earlier login
- Does `doctor` warn about *terminal recognized*? Then [add yours](#process-tree-walking-tmux-aware). Run it in the terminal you use for Claude Code: elsewhere it can't tell

On GNOME:
- Log out and back in after installing (required to load the GNOME Shell extension, which auto-focus needs on Wayland)
- Verify the extension is enabled: `gnome-extensions info focus-by-pid@claude.local`
- Check extension logs: `journalctl /usr/bin/gnome-shell -f`
- Stopped after a distro upgrade? GNOME Shell doesn't load an extension that isn't made for its version, and doesn't say so. `claude-focus doctor` names the running version, and says what to update if the installed extension doesn't support it

**Hook not triggering?**
- Verify the hook is in `~/.claude/settings.json`
- Check that the program it runs exists and is executable: `~/.local/bin/claude-focus`, or `/usr/bin/claude-focus` from a package
- Run `claude-focus` manually with test JSON to check for errors

## Project Structure

```
claude-focus/
├── LICENSE                     # MIT
├── CHANGELOG.md                # What changed in each release (written by release-please)
├── Cargo.toml                  # Rust dependencies (serde, serde_json, toml, toml_edit, anyhow, semver, zbus, x11rb, rustix) and clippy lints
├── Makefile                    # Shortcuts for scripts/install.sh and the tests
├── rust-toolchain.toml         # The Rust version that CI and releases use
├── src/
│   ├── main.rs                 # Entry point — argv dispatch, reads stdin JSON
│   ├── config.rs               # TOML config loading and defaults
│   ├── config_cmd.rs           # `config get/set/unset`, `on`/`off` (what the UI calls)
│   ├── quiet_hours.rs          # the quiet-hours window: parsing it, and whether a time is in it
│   ├── notification.rs         # Claude Code's notification types, and the banner for each
│   ├── claude_settings.rs      # Claude Code's settings.json: which of our hooks are in it
│   ├── hooks_cmd.rs            # `hooks install/uninstall`: adds and removes them, for the scripts and `setup`
│   ├── claude_code.rs          # Claude Code's version, which decides which hooks are safe to add
│   ├── setup.rs                # `setup [--remove]`: the hooks, config and extension for one user
│   ├── extension.rs            # The GNOME extension: where its files are, switching it on and off
│   ├── installed.rs            # Whether this is from a package, a release or source, and where its files are
│   ├── files.rs                # Safe changes to a settings file: atomic, through symlinks
│   ├── update.rs               # `update [--check]`: GitHub Releases check + verified install
│   ├── doctor.rs               # `doctor` self-diagnosis (deps, config, desktop, hook)
│   ├── sessions.rs             # Which sessions are waiting: `list`, `focus`, their state files
│   ├── process_tree.rs         # /proc walker to find terminal PID (tmux-aware)
│   ├── focus.rs                # Picks how to raise the window; the shared PATH and desktop checks
│   ├── dbus.rs                 # GNOME: D-Bus calls to the GNOME Shell extension (zbus)
│   ├── gnome_x11.rs            # GNOME on X11 without the extension
│   ├── windows.rs              # Other desktops: which of the windows to raise
│   ├── kwin.rs                 # KDE Plasma on Wayland: has KWin run these two scripts
│   ├── kwin.js                 # Lists and raises windows inside KWin, node-tested
│   ├── kwin_border.qml         # The border around the window, drawn by KWin
│   ├── sway.rs                 # Sway's IPC socket
│   ├── x11.rs                  # Any other desktop on X11 (x11rb)
│   ├── border.rs               # The border on Sway and X11, from a process of its own
│   ├── wayland.rs              # Just enough of Wayland to draw it on Sway
│   ├── time_limit.rs           # stops waiting for a desktop that doesn't answer
│   ├── notify.rs               # notify-send + sound player fallback
│   ├── throttle.rs             # which alerts come too soon after another to raise the window and ring
│   ├── subprocess.rs           # runs helper programs: waiting up to a deadline, or in the background
│   ├── output.rs               # printing that copes with a closed pipe
│   ├── debug_log.rs            # the debug log: what alerts do and why
│   ├── dirs.rs                 # the home, config, cache and log folders
│   ├── text.rs                 # makes other programs' text safe to show on one line
│   └── title.rs                # the mark in the terminal's title while Claude waits
├── tests/
│   ├── smoke.rs                # end-to-end "always exit 0" hook contract
│   ├── burst.rs                # what alerts do that come right after another one
│   ├── play_sound.rs           # the preview of a sound in the settings window
│   ├── config_cli.rs           # on/off + config set/get --json round trips
│   ├── debug_log.rs            # what the debug log says about an alert
│   ├── doctor.rs               # what `doctor` reports for a given setup
│   ├── early_alert.rs          # the alert for a prompt that stays open, before Claude Code's notification
│   ├── extension_contract.rs   # the extension offers the D-Bus methods that the binary calls
│   ├── focus_cli.rs            # which window `focus` raises on each desktop, and what it says when it can't
│   ├── odd_surroundings.rs     # closed output, odd arguments, no HOME, a config that can't be read
│   ├── setup.rs                # `setup`, and what a claude-focus from a package does otherwise
│   ├── update_cli.rs           # update against a fake on-disk release (checksum, cache, refusal)
│   ├── pr_title.rs             # the pull request title check, run from its workflow file
│   ├── release_publish.rs      # the release workflow's publish step against a stub gh
│   ├── session_start.rs        # SessionStart title tagging
│   ├── skip_alert.rs           # when an "already focused" answer, Do Not Disturb or quiet hours drop the alert
│   ├── test_update_flow.sh     # `make check`: the install and update flow in a sandbox
│   ├── test_packages.sh        # the .deb and .rpm in clean containers (needs docker)
│   ├── extension/*.test.mjs    # `npm test`: cliOutput.js, windowMatch.js and metadata.json in extension/, and src/kwin.js
│   ├── third_party_licenses.rs # the licenses that go in the release tarballs
│   ├── version_truth.rs        # version-scheme invariants
│   └── common/mod.rs           # stub programs, and a fake session bus with GNOME or KWin, for the tests above
├── extension/
│   ├── metadata.json           # GNOME Shell extension metadata
│   ├── extension.js            # D-Bus window activation + Quick Settings tile
│   ├── prefs.js                # Settings window (libadwaita)
│   ├── cli.js                  # Shared: runs the claude-focus binary for the UI
│   ├── cliOutput.js            # Reads the binary's output (settings, doctor), node-tested
│   ├── highlight.js            # The border that flashes around a raised window on GNOME
│   ├── waitingMenu.js          # Top bar menu of the waiting sessions
│   ├── stylesheet.css          # Its looks
│   ├── windowMatch.js          # Pure window matching (session marker / PID), node-tested
│   └── claude-focus-symbolic.svg  # Tile / top-bar icon
├── config/
│   └── claude-focus.toml       # Default config template
├── scripts/
│   ├── install.sh              # Build + install everything
│   ├── uninstall.sh            # Remove everything
│   ├── package-release.sh      # Build a release tarball around a compiled binary
│   ├── package-native.sh       # Build the .deb and .rpm from that tarball
│   ├── install-nfpm.sh         # Download the tool that builds those
│   ├── third-party-licenses.py # The licenses of what's in that binary, for the tarball
│   └── check-extension-version.sh  # CI: enforce the metadata.json bump rule
├── packaging/                  # What is in the .deb and .rpm, and what they say when installed or removed
├── docs/                       # Designs and plans, and the picture above
├── licenses/
│   └── musl.txt                # Of the C library in the release binaries (musl 1.2.5's COPYRIGHT)
├── release-please-config.json  # Version bump and changelog rules
├── .release-please-manifest.json  # Last released version (written by release-please)
├── package.json                # ESLint and the JavaScript tests (development only)
├── eslint.config.js            # ESLint rules
├── CONTRIBUTING.md             # Pull request titles and checks
└── .github/
    ├── dependabot.yml          # Weekly update PRs: crates, Rust, GitHub Actions
    ├── pull_request_template.md
    └── workflows/
        ├── audit.yml           # known vulnerabilities in Cargo.lock: weekly, and when it changes
        ├── ci.yml              # fmt · clippy · build · tests · smoke · JS syntax, lint and tests · shellcheck · packages
        ├── pr-title.yml        # PR titles into staging follow Conventional Commits
        ├── release-please.yml  # on a push to staging: release PR; once merged, tag + draft release
        └── release.yml         # for a tag: CI, static builds, tarballs and packages, publish the draft
```

## License

MIT — see [LICENSE](LICENSE). Copyright (c) 2026 mmmarkk01.

The release tarballs also contain the licenses of the software compiled into the binary: `THIRD-PARTY-LICENSES` for the libraries and `THIRD-PARTY-LICENSES-RUST.html` for the Rust standard library.
