// Pure window-resolution logic for the D-Bus methods. No `gi://` imports, so
// it runs under plain node for the tests in tests/extension/ (the Shell-bound
// code in extension.js can't be imported outside GNOME Shell).
//
// `windows` are Meta.Window-like objects: get_title(), get_pid(),
// get_user_time().

// Terminal emulators we agree to raise by PID. Must list the same names as
// KNOWN_TERMINALS in src/process_tree.rs (a Rust test compares the two): the
// binary only ever sends the PID of one of these, so refusing every other PID
// costs it nothing.
const KNOWN_TERMINALS = [
    'gnome-terminal-server',
    'gnome-terminal',
    'kitty',
    'alacritty',
    'wezterm-gui',
    'wezterm',
    'foot',
    'konsole',
    'xterm',
    'tilix',
    'terminator',
    'xfce4-terminal',
    'mate-terminal',
    'lxterminal',
    'sakura',
    'st',
    'urxvt',
    'rxvt',
];

// Whether a /proc/<pid>/comm name is a known terminal. The kernel cuts comm to
// 15 chars, so a 15-char name also matches a terminal that starts with it.
// Same rule as is_known_terminal in src/process_tree.rs.
export function isKnownTerminal(comm) {
    return KNOWN_TERMINALS.some(t =>
        comm === t || (comm.length === 15 && t.startsWith(comm)));
}

// Whether `marker` has the exact shape the binary sends: `[cf:<id8>]`, up to 8
// characters of the session id (session_marker in src/focus.rs). Anything else
// is ignored; matched as a bare substring, "e" would raise almost any window.
export function isSessionMarker(marker) {
    return /^\[cf:.{1,8}\]$/su.test(marker);
}

const byMostRecentlyFocused = (a, b) => b.get_user_time() - a.get_user_time();

// Pick the window a notification belongs to.
//
// Returns {win, certain}:
//   win      the chosen window, or null when nothing matches.
//   certain  whether the title says `win` is showing the session. Being the
//            session's window isn't enough: it may be showing another tab. Only
//            a certain match may be reported as "already focused": that report
//            suppresses the banner (4.3b), and a guess must never do that.
//
// 1. A window whose title carries `marker` (set by the SessionStart hook) is
//    the session's window: certain, if it's the only one. Two can carry it
//    when a window kept the title of a session that ended there and the
//    session was resumed in another window; then we pick the most recently
//    focused, which is a guess.
// 2. Otherwise fall back to the windows with this PID, most recently focused
//    first. That's always a guess. The window may be a different session's
//    (gnome-terminal runs every window in one server process), and even when
//    it's the only one, it may be showing another tab or tmux window: nothing
//    but the title says which one is visible.
export function resolveWindow(windows, marker, pid) {
    if (isSessionMarker(marker)) {
        const tagged = windows.filter(win => {
            const title = win.get_title();
            return typeof title === 'string' && title.includes(marker);
        });
        if (tagged.length > 0) {
            tagged.sort(byMostRecentlyFocused);
            return {win: tagged[0], certain: tagged.length === 1};
        }
    }

    const byPid = pid ? windows.filter(win => win.get_pid() === pid) : [];
    if (byPid.length === 0)
        return {win: null, certain: false};
    byPid.sort(byMostRecentlyFocused);
    return {win: byPid[0], certain: false};
}

// Pick the window to raise when the user clicks a waiting session, or null.
//
// Unlike above, `rememberedId` can help: the get_id() of the window that had
// the focus when the user last sent that session a prompt. That beats "most
// recently focused" among the windows of one gnome-terminal process. It says
// nothing about which tab is showing, so it must not feed into `certain`.
export function resolveClick(windows, marker, pid, rememberedId) {
    const tagged = resolveWindow(windows, marker, 0).win;
    if (tagged)
        return tagged;
    const remembered = pid && windows.find(
        win => win.get_id() === rememberedId && win.get_pid() === pid);
    return remembered || resolveWindow(windows, '', pid).win;
}
