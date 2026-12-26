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

// The rows of the health check, from the answer to `doctor --json` (see `doctor`
// in cli.js): {level: 'pass' | 'warn' | 'fail', label, note}.
export function doctorRows({checks, error}) {
    if (!Array.isArray(checks))
        return [{level: 'fail', label: 'Could not run claude-focus doctor', note: error ?? ''}];
    return checks.map(({level, label, note = '', fix}) => {
        const text = fix ? `Fix: ${fix}` : note;
        // The reason is on the first line. After it comes the wrong line in the
        // config, which is only readable in a terminal's font.
        return {level, label, note: text.split('\n')[0]};
    });
}

// Where a claude-focus that can't update itself comes from, and how to update it,
// from the answer to `update --check --json`. Binaries that leave it out are from
// before there were packages.
export function howToUpdate({how_to_update: how}) {
    return how ?? 'built from source: update with git pull && make update';
}
