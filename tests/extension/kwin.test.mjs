// Tests for src/kwin.js, the script that claude-focus has KWin run.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {join} from 'node:path';
import {runInNewContext} from 'node:vm';

const script = readFileSync(join(import.meta.dirname, '../../src/kwin.js'), 'utf8');

const win = (id, pid = 1, normalWindow = true) =>
    ({internalId: {toString: () => id}, caption: `title ${id}`, pid, normalWindow, minimized: true});

/** The ids that the script gives, the focused one marked, and the call it makes. */
function run(workspace, wanted = null) {
    const calls = [];
    const callDBus = (...args) => calls.push(args);
    runInNewContext(script, {workspace, callDBus, caller: ':1.42', wanted});
    assert.equal(calls.length, 1);
    const [caller, path, iface, method, answer] = calls[0];
    assert.deepEqual([caller, path, iface, method], [':1.42', '/', 'local.ClaudeFocus', 'Answer']);
    return JSON.parse(answer);
}

const ids = answer => answer.map(w => (w.focused ? `${w.id}*` : w.id));

const [a, b, c] = [win('a'), win('b', 2), win('c')];
const panel = win('panel', 3, false);
// The lowest or the oldest window comes first.
const versions = {
    'Plasma 6': active => ({stackingOrder: [a, b, panel, c], activeWindow: active}),
    'Plasma 5': active => ({clientList: () => [a, b, panel, c], activeClient: active}),
};

for (const [name, workspace] of Object.entries(versions)) {
    const active = w => (name === 'Plasma 6' ? w.activeWindow : w.activeClient);

    test(`${name}: lists the normal windows, the active one first`, () => {
        const answer = run(workspace(b));
        assert.deepEqual(ids(answer), ['b*', 'c', 'a']);
        assert.deepEqual(answer[0], {id: 'b', title: 'title b', pid: 2, focused: true});
    });

    test(`${name}: works without an active window`, () => {
        const w = workspace(null);
        assert.deepEqual(ids(run(w)), ['c', 'b', 'a']);
        assert.equal(active(w), null);
    });

    test(`${name}: raises the wanted window`, () => {
        const w = workspace(b);
        assert.deepEqual(ids(run(w, 'a')), ['a*', 'c', 'b']);
        assert.equal(active(w), a);
    });

    test(`${name}: raises nothing when the wanted window is gone`, () => {
        const w = workspace(b);
        assert.deepEqual(ids(run(w, 'x')), ['b*', 'c', 'a']);
        assert.equal(active(w), b);
    });
}
