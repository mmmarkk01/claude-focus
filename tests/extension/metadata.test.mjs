import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {test} from 'node:test';
import {URL} from 'node:url';

// release-please writes the whole file anew to set `version-name`. In any other
// layout that changes more lines, and the installer then asks for a log-out.
test('metadata.json is laid out as release-please writes it', () => {
    const text = readFileSync(new URL('../../extension/metadata.json', import.meta.url), 'utf8');
    assert.equal(text, `${JSON.stringify(JSON.parse(text), null, 2)}\n`);
});
