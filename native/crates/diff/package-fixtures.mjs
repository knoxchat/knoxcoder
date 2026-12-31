// Run with Node from a compiled VS Code checkout (VSCODE_SRC) to refresh package.expected.json.
// Uses the same adapter as editor/test/node/diffing/fixtures.test.ts, including the move edits.
import { readFileSync, readdirSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { resolve } from 'node:path';
import assert from 'node:assert/strict';

const load = path => import(pathToFileURL(resolve(path)));
const { createExternalLinesDiffComputer } = await load('out/vs/editor/common/diff/externalLinesDiffComputer.js');
const pkg = await load('node_modules/@vscode/diff/dist/index.js');
const wasm = await createExternalLinesDiffComputer(pkg, true);
const ts = await createExternalLinesDiffComputer(pkg, false);
const lines = ({ original, modified }) => [original.startLineNumber, original.endLineNumberExclusive, modified.startLineNumber, modified.endLineNumberExclusive];
const range = r => [r.startLineNumber, r.startColumn, r.endLineNumber, r.endColumn];
const changes = list => list.map(c => [...lines(c), c.innerChanges.map(i => [...range(i.originalRange), ...range(i.modifiedRange)])]);
const format = d => [changes(d.changes), d.moves.map(m => [...lines(m.lineRangeMapping), changes(m.changes)])];

const root = 'src/vs/editor/test/node/diffing/fixtures';
const rows = [];
for (const name of readdirSync(root).sort()) {
    const dir = resolve(root, name);
    const read = prefix => readFileSync(resolve(dir, readdirSync(dir).find(f => f.startsWith(prefix))), 'utf8').split(/\r\n|\r|\n/);
    const original = read('1.'), modified = read('2.');
    const results = [false, true].map(ignoreTrimWhitespace => {
        const options = { ignoreTrimWhitespace, computeMoves: true, maxComputationTimeMs: 0 };
        const expected = format(wasm.computeDiff(original, modified, options));
        assert.deepEqual(format(ts.computeDiff(original, modified, options)), expected, name);
        return expected;
    });
    rows.push('  ' + JSON.stringify(name) + ': ' + JSON.stringify(results));
}
console.log('{\n' + rows.join(',\n') + '\n}');
