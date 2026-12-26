// Shared by extension.js (inside GNOME Shell) and prefs.js (separate process).
// The UI never parses or writes config.toml itself: it asks the claude-focus
// binary, which owns the one parser and validator. Only Gio/GLib and
// cliOutput.js (which imports nothing) here, so both processes can import it.

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import {stateOf} from './cliOutput.js';

export const MODES = [
    ['both', 'Focus + notify'],
    ['focus-only', 'Focus only'],
    ['notify-only', 'Notify only'],
];

// Claude's own questions and plans come as permission_prompt too. An elicitation
// is a question from an MCP server.
export const TYPES = [
    ['permission_prompt', 'Permissions, questions and plans', 'Claude needs your answer to go on'],
    ['idle_prompt', 'Waiting for input', 'Claude finished and is idle'],
    ['elicitation_dialog', 'Questions from MCP servers', 'An MCP server asks for your input'],
    ['auth_success', 'Sign-in complete', 'Authentication succeeded'],
];

Gio._promisify(Gio.Subprocess.prototype, 'communicate_utf8_async', 'communicate_utf8_finish');

// GNOME Shell's PATH often lacks ~/.local/bin, so look there first.
export function findBinary() {
    const local = GLib.build_filenamev([GLib.get_home_dir(), '.local', 'bin', 'claude-focus']);
    if (GLib.file_test(local, GLib.FileTest.IS_EXECUTABLE))
        return local;
    return GLib.find_program_in_path('claude-focus');
}

// Run the binary; never throws. {ok, stdout, stderr, missing}
export async function run(args, cancellable = null) {
    const bin = findBinary();
    if (!bin)
        return {ok: false, missing: true, stdout: '', stderr: 'claude-focus binary not found'};
    try {
        const proc = Gio.Subprocess.new(
            [bin, ...args],
            Gio.SubprocessFlags.STDOUT_PIPE | Gio.SubprocessFlags.STDERR_PIPE
        );
        const [stdout, stderr] = await proc.communicate_utf8_async(null, cancellable);
        return {
            ok: proc.get_successful(),
            missing: false,
            stdout: stdout ?? '',
            stderr: (stderr ?? '').trim(),
        };
    } catch (e) {
        return {ok: false, missing: false, stdout: '', stderr: e.message};
    }
}

// Current settings, or why they can't be shown: see `stateOf`.
export async function loadState(cancellable = null) {
    return stateOf(await run(['config', 'get', '--json'], cancellable));
}

// Writes run one at a time: each is read-modify-write on the file, so two
// overlapping ones (quick clicks) could otherwise undo each other.
let writeChain = Promise.resolve();
function serialWrite(args) {
    const result = writeChain.then(() => run(args));
    writeChain = result;
    return result;
}

export const setValue = (key, value) => serialWrite(['config', 'set', key, String(value)]);
export const unsetValue = key => serialWrite(['config', 'unset', key]);
export const setEnabled = on => serialWrite([on ? 'on' : 'off']);
export const sendTest = () => run(['test', 'permission_prompt']);

// {current, latest, update_available, channel, how_to_update, release_url, error} or
// {error} when the binary predates `update` or the check failed. `refresh`
// skips the binary's 6-hour cache (it otherwise asks GitHub at most that often).
export async function checkUpdate(refresh = false, cancellable = null) {
    const args = ['update', '--check', '--json'];
    if (refresh)
        args.push('--refresh');
    return parseJson(await run(args, cancellable), 'Update checks need a newer claude-focus');
}

// {checks: [{level, label, note or fix}]} or {error}: see `doctorRows`.
export async function doctor() {
    return parseJson(await run(['doctor', '--json']), 'The health check needs a newer claude-focus');
}

// {version, install: the command to install it with} or {error}. Only for a
// claude-focus from a .deb or .rpm, which can't install its own update.
export async function downloadUpdate(folder) {
    return parseJson(await run(['update', '--download', folder, '--json']), 'Downloading needs a newer claude-focus');
}

// {updated, from, to, relogin_needed} or {error}.
export async function installUpdate() {
    return parseJson(await serialWrite(['update', '--json']), 'Updating needs a newer claude-focus');
}

function parseJson(r, oldBinaryMessage) {
    try {
        const data = JSON.parse(r.stdout);
        if (data && typeof data === 'object')
            return data;
    } catch {
        // fall through
    }
    return {error: r.missing ? r.stderr : (r.stderr && !r.ok ? r.stderr : oldBinaryMessage)};
}

// {dir, hooks_ok, sessions: [{id, project, reason, label, detail, since}],
// prompts: {id: ms}} from `claude-focus list`, or null when it failed or its
// format isn't the one this UI knows.
export async function listWaiting(cancellable = null) {
    const r = await run(['list', '--json'], cancellable);
    const data = parseJson(r, 'unreadable');
    return r.ok && data.api === 1 ? data : null;
}

// Show the session's tmux pane, if it has one. {pid, marker, duration_ms,
// border_width, border_color} for the window to raise, or {error}. Older binaries
// leave out the last two.
export async function focusTarget(id) {
    const r = await run(['focus', id, '--target']);
    if (!r.ok)
        return {error: r.stderr.replace(/^claude-focus: /, '') || 'Command failed'};
    return parseJson(r, 'Unreadable answer from claude-focus');
}

export function modeLabel(id) {
    return (MODES.find(([m]) => m === id) ?? MODES[0])[1];
}

// The files to watch for a loaded state: the config path and, when it's a
// symlink, the file it points at (`config set` replaces the target, which
// lives in another directory, so watching the link alone misses it).
export function watchPathsOf(state) {
    return state.watch_paths ?? [state.path];
}

// Call `callback` (debounced) whenever any of `paths` changes, including
// `claude-focus on/off` from a terminal and the atomic rename `config set`
// does. Returns a function that stops watching.
export function watchConfig(paths, callback) {
    let timeoutId = 0;
    const onChange = () => {
        if (timeoutId)
            GLib.source_remove(timeoutId);
        timeoutId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 150, () => {
            timeoutId = 0;
            callback();
            return GLib.SOURCE_REMOVE;
        });
    };
    const monitors = paths.map(path => {
        const monitor = Gio.File.new_for_path(path)
            .monitor_file(Gio.FileMonitorFlags.WATCH_MOVES, null);
        return [monitor, monitor.connect('changed', onChange)];
    });
    return () => {
        if (timeoutId)
            GLib.source_remove(timeoutId);
        for (const [monitor, id] of monitors) {
            monitor.disconnect(id);
            monitor.cancel();
        }
    };
}
