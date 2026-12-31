import { expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fetchGrammars, grammarFiles, grammarLicenses, grammarPackages, unpackGrammars } from './knox-grammars.ts';

async function inTemp(run: (dir: string) => Promise<void>) {
	const dir = mkdtempSync(join(tmpdir(), 'grammars-'));
	try {
		await run(dir);
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
}

test('every grammar is checked, or in the repository with its license', () => {
	const own = grammarPackages.filter(grammar => !grammar.sha512);
	expect(own.map(grammar => grammar.languages[0])).toEqual(['elisp', 'elm', 'ql', 'systemrdl']);
	expect(grammarFiles(undefined, own).filter(file => !existsSync(file))).toEqual([]);
	expect(grammarLicenses(undefined, own).filter(({ license }) => !/MIT License/.test(license))).toEqual([]);
	const languages = grammarPackages.flatMap(grammar => grammar.languages);
	expect(new Set(languages).size).toBe(languages.length);
});

test('an archive gives its grammars and its license, and a changed one gives nothing', () => inTemp(async dir => {
	const archive = await new Bun.Archive({ 'package/tree-sitter-a.wasm': 'a', 'package/tree-sitter-b.wasm': 'b', 'package/LICENSE.md': 'MIT License' }, { compress: 'gzip' }).bytes();
	const grammar = { name: '@scope/tree-sitter-a', version: '1.2.3', languages: ['a', 'b'], sha512: createHash('sha512').update(archive).digest('base64') };
	await expect(unpackGrammars({ ...grammar, sha512: 'other' }, archive, dir)).rejects.toThrow('instead of other');
	await expect(unpackGrammars({ ...grammar, languages: ['c'] }, archive, dir)).rejects.toThrow('@scope/tree-sitter-a has no grammar for c');
	expect(grammarFiles(dir, [grammar]).some(file => existsSync(file))).toBe(false);

	await unpackGrammars(grammar, archive, dir);
	expect(grammarFiles(dir, [grammar]).map(file => readFileSync(file, 'utf8'))).toEqual(['a', 'MIT License', 'b', 'MIT License']);
	expect(grammarLicenses(dir, [grammar])).toEqual([{ title: '@scope/tree-sitter-a 1.2.3', url: 'https://www.npmjs.com/package/@scope/tree-sitter-a', license: 'MIT License' }]);
	// Nothing is missing, so nothing is downloaded.
	await fetchGrammars(dir, [grammar]);
}));
