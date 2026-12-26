// Runs inside KWin: gives claude-focus the list of windows, after raising the one
// that it wants. KWin's scripts can't export anything, so src/kwin.rs puts two
// constants before this:
// - caller: the name of claude-focus on the session bus
// - wanted: the id of the window to raise, or null
//
// Plasma 6 has other names than Plasma 5 for most of what this uses.
const isPlasma5 = workspace.activeWindow === undefined;

// The highest first in Plasma 6. Plasma 5 doesn't tell, so there the newest first.
const windows = Array.from(isPlasma5 ? workspace.clientList() : workspace.stackingOrder)
    .filter(w => w.normalWindow).reverse();

const found = windows.find(w => String(w.internalId) === wanted);
if (found && isPlasma5)
    workspace.activeClient = found;
else if (found)
    workspace.activeWindow = found;

const active = isPlasma5 ? workspace.activeClient : workspace.activeWindow;
const answer = windows.map(w => ({
    id: String(w.internalId),
    title: String(w.caption),
    pid: w.pid,
    focused: w === active,
}));
// It isn't always on top.
answer.sort((a, b) => b.focused - a.focused);
callDBus(caller, '/', 'local.ClaudeFocus', 'Answer', JSON.stringify(answer));
