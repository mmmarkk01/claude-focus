// Pure window-resolution logic for HighlightBySession. No `gi://` imports, so
// it runs under plain node for the tests in tests/extension/ (the Shell-bound
// code in extension.js can't be imported outside GNOME Shell).
//
// `windows` are Meta.Window-like objects: get_title(), get_pid(),
// get_user_time().

const byMostRecentlyFocused = (a, b) => b.get_user_time() - a.get_user_time();

// Pick the window a notification belongs to.
//
// Returns {win, certain}:
//   win      the chosen window, or null when nothing matches.
//   certain  whether `win` is known to be the session's window. Only a certain
//            match may be reported as "already focused": that report suppresses
//            the banner (4.3b), and a guess must never do that.
//
// 1. A window whose title carries `marker` (set by the SessionStart hook) is
//    the session's window: certain, if it's the only one. Two can carry it
//    when a window kept the title of a session that ended there and the
//    session was resumed in another window; then we pick the most recently
//    focused, which is a guess.
// 2. Otherwise fall back to the windows with this PID, most recently focused
//    first. That's a guess when there's more than one of them (gnome-terminal
//    runs every window in one server process), and also when a marker was
//    given but no title carries it: the session's tab isn't the visible one,
//    or Claude has rewritten the title, so the window we'd pick may well be a
//    different session's.
export function resolveWindow(windows, marker, pid) {
    if (marker) {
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
    return {win: byPid[0], certain: !marker && byPid.length === 1};
}
