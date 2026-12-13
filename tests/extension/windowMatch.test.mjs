// Tests for extension/windowMatch.js (pure; runs under `node --test`).
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {resolveWindow} from '../../extension/windowMatch.js';

const win = (name, {title = '', pid = 100, time = 0} = {}) => ({
    name,
    get_title: () => title,
    get_pid: () => pid,
    get_user_time: () => time,
});

const MARKER = '[cf:50613d2b]';

test('a tagged title wins over a more recently focused PID match', () => {
    const tagged = win('tagged', {title: `claude · proj ${MARKER}`, time: 1});
    const other = win('other', {title: 'claude · proj [cf:deadbeef]', time: 9});
    const r = resolveWindow([other, tagged], MARKER, 100);
    assert.equal(r.win, tagged);
    assert.equal(r.certain, true);
});

test('a marker match is certain even under a different PID', () => {
    const tagged = win('tagged', {title: `x ${MARKER}`, pid: 7});
    const r = resolveWindow([tagged], MARKER, 100);
    assert.equal(r.win, tagged);
    assert.equal(r.certain, true);
});

test('null titles are skipped, not thrown on', () => {
    const untitled = win('untitled', {title: null, time: 5});
    const r = resolveWindow([untitled], MARKER, 100);
    assert.equal(r.win, untitled); // PID fallback
    assert.equal(r.certain, false);
});

test('marker given but no title carries it: PID guess is never certain', () => {
    // The session's tab isn't the visible one, or Claude rewrote the title.
    const only = win('only', {title: 'claude · other tab', time: 3});
    const r = resolveWindow([only], MARKER, 100);
    assert.equal(r.win, only);
    assert.equal(r.certain, false);
});

test('no marker, several windows share the PID: most recent, not certain', () => {
    const older = win('older', {time: 1});
    const newer = win('newer', {time: 2});
    const r = resolveWindow([older, newer], '', 100);
    assert.equal(r.win, newer);
    assert.equal(r.certain, false);
});

test('no marker, exactly one window with the PID: certain', () => {
    const mine = win('mine', {pid: 100});
    const r = resolveWindow([mine, win('else', {pid: 200, time: 9})], '', 100);
    assert.equal(r.win, mine);
    assert.equal(r.certain, true);
});

test('nothing matches: no window', () => {
    assert.deepEqual(resolveWindow([win('a', {pid: 1})], MARKER, 100), {win: null, certain: false});
    assert.deepEqual(resolveWindow([], '', 100), {win: null, certain: false});
});

test('pid 0 (unknown) never matches windows that report pid 0', () => {
    const r = resolveWindow([win('nopid', {pid: 0})], '', 0);
    assert.equal(r.win, null);
});

test('two windows carrying the same marker: most recent, but not certain', () => {
    // e.g. a window kept the title of a session that ended there, and the
    // session was resumed (same id) in another window.
    const stale = win('stale', {title: `claude · proj ${MARKER}`, time: 9});
    const live = win('live', {title: `claude · proj ${MARKER}`, time: 1});
    const r = resolveWindow([live, stale], MARKER, 100);
    assert.equal(r.win, stale);
    assert.equal(r.certain, false);
});
