# claude-focus — is a background daemon worth it? (evaluation)

**Issue:** [#19](https://github.com/mmmarkk01/claude-focus/issues/19) · **Part of:** [#1](https://github.com/mmmarkk01/claude-focus/issues/1)
**Date:** 2026-12-26, at version 0.5.0

## Decision

**No daemon.** Each hook event stays a process of its own that ends when it is done.

The issue named two reasons to look again. Neither holds:

| Reason to build one | Now |
|---|---|
| Startup is still too slow after the cheap fixes | Apart from waits we chose, an event takes 1.3–1.9 ms, of which 0.9 ms is what Linux needs to start any program. A daemon can't save that part. |
| We want state that outlives an event (dedup, caches) | We have it, in small files: `src/sessions.rs` and `src/throttle.rs`. |

## What an event costs

Median of 1000 runs of the release build, start to exit:

| Process | Time |
|---|---|
| `/bin/true`, which does nothing | 0.9 ms |
| `claude-focus --version` | 1.2 ms |
| `PostToolUse`, sent after every tool call | 1.3 ms |
| `PostToolUse` with 260 kB of input | 1.9 ms |
| `Stop` | 1.4 ms |
| `UserPromptSubmit`, which writes the session's file | 1.7 ms |
| `list --json`, every 5 s while a session waits | 1.3 ms |

Claude Code starts a program for each event, so with a daemon it would start a
client. Even one as small as `/bin/true`, with a daemon that answers in no time,
would save 0.4 ms per tool call and 0.8 ms per prompt.

`PermissionRequest` is the exception: it takes 102 ms, because it waits 100 ms
(`title::AFTER_CLAUDE`) for Claude Code to write its own title first. A daemon's
client would have to wait too, since only the hook's output can set the title.

## What an alert costs

From the start of the hook to the start of `notify-send`:

| Alert | Banner after | Waits we chose | The rest |
|---|---|---|---|
| Permission prompt | 1007 ms | 1000 ms (`alert_delay_ms`) | 7 ms |
| Other types | 407 ms | 400 ms (`title::VISIBLE_AFTER`) | 7 ms |
| Other types, `notify-only` | 4 ms | none | 4 ms |

The waits give the user time to answer and Claude Code time to set the title. A
daemon would have to wait just as long. To alert sooner, look there first.

In "the rest", a D-Bus connection that is already open would save 0.13 ms (0.19 ms
to connect and call, 0.06 ms to only call). Knowing Do Not Disturb beforehand would
save a `gsettings` run of at least 2.4 ms, which partly overlaps with the search for
the window.

## What a daemon would cost

- **Lifecycle.** Something has to start it, restart it after a crash and replace it
  after an update. Now a new binary is live at the next event.
- **A second way to do everything.** The hook must work when the daemon doesn't, so
  the code of today would stay as the fallback.
- **A protocol.** The client still has to find Claude's process from its own
  parents, pass on its environment (tmux, desktop, session bus), and print the
  title for Claude Code. Client and daemon can be of different versions.
- **State that can be lost or stale.** The files are simply read again. They
  survive a crash, and `$XDG_RUNTIME_DIR` clears them at logout.

What does have to keep running already does: the GNOME extension, inside GNOME
Shell.

## When to look again

- Our own part of an event, on top of what `/bin/true` takes, grows past 10 ms.
- A feature has to react to something that is not a hook event, and neither the
  extension nor a process like `alert-if-open` can do it.

## How it was measured

On a cloud VM (4 cores, Xeon at 2.1 GHz, Linux 6.18), with the cases taking turns
so that a busy moment hits all of them. The whole series ran twice, and the medians
differed by less than 0.1 ms. The alerts are medians of 12 to 15 runs with a
`notify-send` that only writes down when it was started.

There was no GNOME on that machine. The session bus was real, but answered for the
missing Shell, and `gsettings` ended early because it had no GNOME settings to read.
On a desktop both take longer. For the Shell a daemon changes nothing. For
`gsettings` it could save more than the 2.4 ms above, but still little next to the
waits.
