// Tests for extension/cliOutput.js (pure; runs under `node --test`).
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {URL} from 'node:url';
import {REQUIRED_API, parseDoctor, stateOf} from '../../extension/cliOutput.js';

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

test('doctor lines become rows, with the fix or note of the line above', () => {
    const stdout = [
        'claude-focus doctor',
        '',
        '  [PASS] config parses',
        '  [FAIL] notify-send on PATH',
        '         fix: install libnotify-bin',
        '  [WARN] claude-focus is on',
        "         it's switched off",
        '',
    ].join('\n');
    assert.deepEqual(parseDoctor(stdout), [
        {level: 'PASS', label: 'config parses', note: ''},
        {level: 'FAIL', label: 'notify-send on PATH', note: 'Fix: install libnotify-bin'},
        {level: 'WARN', label: 'claude-focus is on', note: "it's switched off"},
    ]);
});

test('a note over several lines is joined', () => {
    const [row] = parseDoctor('  [FAIL] x\n         fix: first\n         second\n');
    assert.equal(row.note, 'Fix: first second');
});

test('a config mistake keeps its position and reason, without the source excerpt', () => {
    // tests/doctor.rs checks that doctor prints exactly this.
    const stdout = readFileSync(new URL('doctorConfigMistake.txt', import.meta.url), 'utf8');
    assert.deepEqual(parseDoctor(stdout), [{
        level: 'FAIL',
        label: 'config parses',
        note: 'Fix: fix the TOML error: TOML parse error at line 2, column 8: ' +
            'unknown variant `loud`, expected one of `both`, `focus-only`, `notify-only`',
    }]);
});

test('lines that belong to no row are dropped', () => {
    assert.deepEqual(parseDoctor(''), []);
    assert.deepEqual(parseDoctor('         indented before any row\n'), []);
    // The source excerpt of a TOML error is indented less than a note.
    assert.deepEqual(parseDoctor('  [PASS] x\n  | excerpt\n'), [{level: 'PASS', label: 'x', note: ''}]);
});
