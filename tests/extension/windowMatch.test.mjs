// Tests for extension/windowMatch.js (pure; runs under `node --test`).
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {isKnownTerminal, isSessionMarker, rememberedWindow, resolveWindow} from '../../extension/windowMatch.js';

const win = (name, {title = '', pid = 100, time = 0, id = 0} = {}) => ({
    name,
    get_id: () => id,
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

test('no marker, exactly one window with the PID: still not certain', () => {
    // It may be showing another tab (or tmux window) than the session's (#68).
    const mine = win('mine', {pid: 100});
    const r = resolveWindow([mine, win('else', {pid: 200, time: 9})], '', 100);
    assert.equal(r.win, mine);
    assert.equal(r.certain, false);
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

test('a malformed marker never matches a title, and leaves the PID match a guess', () => {
    for (const bad of ['e', 'Online banking', '[cf:', '[cf:]', '[cf:123456789]', `x${MARKER}`, `${MARKER}x`]) {
        // The title contains the bad marker, so only the shape check rejects it.
        const w = win('w', {title: `Online banking ${bad}`, pid: 100});
        assert.equal(resolveWindow([w], bad, 0).win, null, bad);
        assert.deepEqual(resolveWindow([w], bad, 100), {win: w, certain: false}, bad);
    }
});

test('isSessionMarker accepts what the binary sends', () => {
    assert.ok(isSessionMarker(MARKER));
    assert.ok(isSessionMarker('[cf:abc]')); // ids shorter than 8 chars
    assert.ok(!isSessionMarker(''));
});

test('isKnownTerminal: exact names and 15-char truncated ones only', () => {
    assert.ok(isKnownTerminal('kitty'));
    assert.ok(isKnownTerminal('gnome-terminal-')); // gnome-terminal-server in /proc
    for (const other of ['', 'firefox', 'kitt', 'gnome', 'gnome-termina', 'gnome-shell'])
        assert.ok(!isKnownTerminal(other), other);
});

test('isKnownTerminal: also the user\'s own additions, by the same rule', () => {
    const extra = ['code', 'a-terminal-with-a-long-name'];
    for (const comm of ['code', 'a-terminal-with', 'kitty'])
        assert.ok(isKnownTerminal(comm, extra), comm);
    for (const comm of ['', 'cod', 'codes', 'a-terminal-wit', 'firefox'])
        assert.ok(!isKnownTerminal(comm, extra), comm);
    // A binary from before the setting reports none.
    assert.ok(!isKnownTerminal('code', undefined));
});

test('the title comes first, then the remembered window, then the most recent one', () => {
    // gnome-terminal: one PID for all windows, and the user moved on to another.
    const recent = win('recent', {id: 1, time: 9});
    const mine = win('mine', {id: 2, time: 1});
    const tagged = win('tagged', {id: 3, title: `x ${MARKER}`});
    const pick = (windows, pid, id) => resolveWindow(windows, MARKER, pid, id);
    assert.deepEqual(pick([recent, mine, tagged], 100, 2), {win: tagged, certain: true});
    // Never certain: the window may be showing another tab.
    assert.deepEqual(pick([recent, mine], 100, 2), {win: mine, certain: false});
    assert.deepEqual(pick([recent, mine], 100, undefined), {win: recent, certain: false});
    assert.deepEqual(pick([], 100, 2), {win: null, certain: false});
});

test('a remembered window counts only if it belongs to the terminal', () => {
    // Window 2 closed and its id now is another app's, or the prompt was sent
    // from elsewhere while that app had the focus.
    const other = win('other', {id: 2, pid: 200});
    const mine = win('mine', {id: 1});
    assert.equal(resolveWindow([other, mine], '', 100, 2).win, mine);
    assert.equal(resolveWindow([other], '', 0, 2).win, null);
});

test('a session is remembered by the marker that the binary sends', () => {
    const sessions = new Map([
        ['deadbeef-7490', {windowId: 1}],
        ['50613d2b-7490', {windowId: 2}],
        ['abc', {windowId: 3}],
    ]);
    assert.equal(rememberedWindow(sessions, MARKER), 2);
    assert.equal(rememberedWindow(sessions, '[cf:abc]'), 3);
    for (const unknown of ['', '[cf:]', '[cf:12345678]'])
        assert.equal(rememberedWindow(sessions, unknown), undefined, unknown);
});
