// Reads what the claude-focus binary prints. No imports, so it runs under plain
// node for the tests in tests/extension/ (cli.js and prefs.js, which use it,
// can't be imported outside GNOME).

// The `config get --json` API version this UI was written for. A binary that
// reports a lower `api` (or predates the config command entirely) is "outdated".
export const REQUIRED_API = 1;

// Current settings, or why they can't be shown, from the result of running
// `config get --json` (see `run` in cli.js).
// status: 'ok' | 'missing' (no binary) | 'outdated' (binary older than this
// UI) | 'ui-outdated' (binary newer than this UI: the extension needs
// reinstalling/reloading). An `api` bump means an incompatible change in
// either direction, so only an exact match is safe to drive.
export function stateOf(result) {
    if (result.missing)
        return {status: 'missing'};
    let data = null;
    try {
        data = JSON.parse(result.stdout);
    } catch {
        // A binary from before `config` existed prints help and no JSON.
    }
    if (!result.ok || !data || !(data.api >= REQUIRED_API))
        return {status: 'outdated'};
    if (data.api !== REQUIRED_API)
        return {status: 'ui-outdated'};
    return {status: 'ok', ...data};
}

// `load`, for when calls can overlap: an answer that comes in after the answer
// to a later call is out of date, and becomes null.
export function newestOnly(load) {
    let calls = 0;
    let answered = 0;
    return async (...args) => {
        const call = ++calls;
        const result = await load(...args);
        if (call < answered)
            return null;
        answered = call;
        return result;
    };
}

// `claude-focus doctor` prints "  [PASS] label" lines, with FAIL/WARN followed
// by an indented "fix: …" or note line.
export function parseDoctor(stdout) {
    const out = [];
    for (const line of stdout.split('\n')) {
        const m = line.match(/^\s*\[(PASS|FAIL|WARN)\]\s+(.*)$/);
        if (m) {
            out.push({level: m[1], label: m[2], note: ''});
        } else if (out.length && line.trim() && /^\s{4,}/.test(line)) {
            const last = out[out.length - 1];
            last.note = (last.note ? `${last.note} ` : '') + line.trim().replace(/^fix:\s*/, 'Fix: ');
        }
    }
    return out;
}
