import { expect, test } from 'bun:test';
import { globSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { distributionBuiltins, fetchedBuiltinNames, ownBuiltins, shipsFetchedFile } from './shipped-files.ts';

test("a package ships upstream's built-in extensions and the port's", () => {
	const tmp = mkdtempSync(join(tmpdir(), 'builtins-'));
	const [upstream, port] = [join(tmp, 'upstream.json'), join(tmp, 'port.json')];
	writeFileSync(upstream, JSON.stringify({ builtInExtensions: [{ name: 'ms-vscode.js-debug' }] }));
	writeFileSync(port, JSON.stringify({ portBuiltInExtensions: [{ name: 'tombi-toml.tombi' }] }));
	expect(fetchedBuiltinNames(upstream, port)).toEqual(['ms-vscode.js-debug', 'tombi-toml.tombi']);
	expect(fetchedBuiltinNames(port, port)).toEqual(['tombi-toml.tombi']);
	rmSync(tmp, { recursive: true, force: true });
});

test("a package ships js-debug's Windows module of its own target only", () => {
	const module = (arch: string) => `js-debug/src/win32-app-container-tokens.win32-${arch}-msvc-4ZJZ3U55.node`;
	expect([shipsFetchedFile(module('x64'), 'win32-x64'), shipsFetchedFile(module('arm64'), 'win32-x64')]).toEqual([true, false]);
	expect([shipsFetchedFile(module('x64'), 'linux-x64'), shipsFetchedFile(module('arm64'), 'darwin-arm64')]).toEqual([false, false]);
	expect([shipsFetchedFile('js-debug/src/extension.js', 'linux-x64'), shipsFetchedFile('js-debug/src/extension.js.map', 'linux-x64')]).toEqual([true, false]);
});

test('every extension names its author by GitHub login', () => {
	const root = join(import.meta.dir, '../../../extensions');
	const manifests = globSync(['*/package.json', '{builtin,examples}/*/package.json'], { cwd: root });
	expect(manifests).toContain('builtin/apache/package.json');
	// KnoxCoder's own two have no single author.
	const own = ['builtin/knox/package.json', 'builtin/knoxcoder-theme/package.json'];
	const unsigned = manifests.filter(path => !own.includes(path)).filter(path => {
		const { author } = JSON.parse(readFileSync(join(root, path), 'utf8'));
		return !author?.name || author.url !== `https://github.com/${author.name}`;
	});
	expect(unsigned).toEqual([]);
});

test('distribution ships only reviewed local builtins offline and rejects collisions', () => {
	const root = mkdtempSync(join(tmpdir(), 'distribution-'));
	try {
		const folder = join(root, 'theme');
		mkdirSync(folder);
		writeFileSync(join(folder, 'package.json'), JSON.stringify({ publisher: 'pub', name: 'theme', mode: 'recommended' }));
		const builtin = { mode: 'builtin', folder: 'theme' };
		const rules = { test: { 'pub.theme': builtin, 'pub.other': {}, 'pub.opt': { mode: 'optional' }, 'pub.tip': { mode: 'recommended' } } };
		expect(distributionBuiltins(root, {}, [], [])).toEqual([]);
		expect(distributionBuiltins(root, rules, [], [])).toEqual([folder]);
		expect(() => distributionBuiltins(root, rules, [], ['Pub.Theme'])).toThrow();
		expect(() => distributionBuiltins(root, rules, [folder], [])).toThrow();
		mkdirSync(join(root, 'vscode-api-tests'));
		writeFileSync(join(root, 'vscode-api-tests/package.json'), JSON.stringify({ publisher: 'pub', name: 'theme' }));
		expect(() => distributionBuiltins(root, { test: { 'pub.theme': { ...builtin, folder: 'vscode-api-tests' } } }, [], [])).toThrow(/reserved/);
		expect(() => distributionBuiltins(root, { test: { 'pub.wrong': builtin } }, [], [])).toThrow();
		expect(() => distributionBuiltins(root, { ...rules, other: rules.test }, [], [])).toThrow();
	} finally {
		rmSync(root, { recursive: true, force: true });
	}
});

test('every build ships RSCode Themes', () => {
	const root = join(import.meta.dir, '../../..');
	const { extensionDistribution } = JSON.parse(readFileSync(join(root, 'port/product.json'), 'utf8'));
	expect(distributionBuiltins(join(root, 'extensions'), extensionDistribution, [], [])).toEqual([join(root, 'extensions/rscode-theme')]);
});

test('the packaged product selects the offline theme even when the checkout has no distribution rules', () => {
	const root = mkdtempSync(join(tmpdir(), 'product-distribution-'));
	try {
		const product = join(root, 'product.json');
		const theme = { mode: 'builtin', folder: 'rscode-theme' };
		const extensionDistribution = { example: { 'rscode.theme': theme } };
		writeFileSync(product, JSON.stringify({ extensionDistribution }));
		expect(ownBuiltins(product, root).filter(path => path.endsWith('rscode-theme'))).toHaveLength(1);
		for (const key of ['builtInExtensions', 'portBuiltInExtensions']) {
			writeFileSync(product, JSON.stringify({ extensionDistribution, [key]: [{ name: 'rscode.theme' }] }));
			expect(() => ownBuiltins(product, root)).toThrow(/Duplicate or reserved built-in/);
		}
		writeFileSync(product, JSON.stringify({ extensionDistribution: {} }));
		expect(ownBuiltins(product, root).filter(path => path.endsWith('rscode-theme'))).toHaveLength(0);
	} finally {
		rmSync(root, { recursive: true, force: true });
	}
});
