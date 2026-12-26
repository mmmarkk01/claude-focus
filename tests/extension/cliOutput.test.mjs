// Tests for extension/cliOutput.js (pure; runs under `node --test`).
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {URL} from 'node:url';
import {REQUIRED_API, doctorRows, howToUpdate, stateOf} from '../../extension/cliOutput.js';

// What `run` in cli.js returns once the binary has finished.
const finished = (stdout, ok = true) => ({ok, missing: false, stdout, stderr: ''});
const settings = (data, ok) => finished(JSON.stringify(data), ok);

test('no binary is "missing"', () => {
    const result = {ok: false, missing: true, stdout: '', stderr: 'claude-focus binary not found'};
    assert.deepEqual(stateOf(result), {status: 'missing'});
});

test('settings with the expected API are "ok" and passed on', () => {
    const data = {api: REQUIRED_API, version: '0.2.2', config: {enabled: true}};
    assert.deepEqual(stateOf(settings(data)), {status: 'ok', ...data});
});

test('a binary without the config command is "outdated"', () => {
    assert.deepEqual(stateOf(finished('claude-focus: usage…\n')), {status: 'outdated'});
    assert.deepEqual(stateOf(finished('')), {status: 'outdated'});
    assert.deepEqual(stateOf(finished('null')), {status: 'outdated'});
});

test('an older or absent API is "outdated"', () => {
    assert.deepEqual(stateOf(settings({api: REQUIRED_API - 1})), {status: 'outdated'});
    assert.deepEqual(stateOf(settings({})), {status: 'outdated'});
});

test('a newer API is "ui-outdated"', () => {
    assert.deepEqual(stateOf(settings({api: REQUIRED_API + 1})), {status: 'ui-outdated'});
});

test('a failed run is "outdated", whatever it printed', () => {
    assert.deepEqual(stateOf(settings({api: REQUIRED_API}, false)), {status: 'outdated'});
    assert.deepEqual(stateOf(settings({api: REQUIRED_API + 1}, false)), {status: 'outdated'});
});

test('the health check shows what doctor says, with each fix or note', () => {
    // tests/doctor.rs checks that doctor prints exactly this.
    const answer = JSON.parse(readFileSync(new URL('doctor.json', import.meta.url), 'utf8'));
    assert.deepEqual(doctorRows(answer), [
        {
            level: 'fail',
            label: 'config parses',
            // Without the lines after it, which show where in the file.
            note: 'Fix: fix the TOML error: TOML parse error at line 2, column 8: ' +
                'unknown variant `loud`, expected one of `both`, `focus-only`, `notify-only`',
        },
        {level: 'pass', label: 'claude-focus is on', note: ''},
        {level: 'fail', label: 'notify-send on PATH', note: 'Fix: install libnotify-bin'},
        {
            level: 'warn',
            label: 'auto-focus works on this desktop',
            note: 'auto-focus is off: on Wayland it needs GNOME, KDE Plasma or Sway, ' +
                "and XDG_CURRENT_DESKTOP isn't set",
        },
        {level: 'fail', label: 'Notification hook registered', note: 'Fix: claude-focus setup'},
    ]);
});

test('no report is a row that says why', () => {
    const label = 'Could not run claude-focus doctor';
    assert.deepEqual(doctorRows({error: 'too old'}), [{level: 'fail', label, note: 'too old'}]);
    assert.deepEqual(doctorRows({}), [{level: 'fail', label, note: ''}]);
});

test('a claude-focus from a package says how to update it', () => {
    const how = 'from the AUR: update claude-focus-bin the way you installed it';
    assert.equal(howToUpdate({channel: 'aur', how_to_update: how}), how);
    // Older ones only had something to say about a build from source.
    assert.match(howToUpdate({channel: 'source'}), /git pull && make update/);
});
