import { expect, test } from 'bun:test';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { foreignImports } from './package.ts';
import { mdxContributions, projectInfoResponse, readJsonc, removedTs7Option, useTsrs, workspaceRemovedOption } from './tsrs.js';

const settings = (values: Record<string, unknown>, scope = 'globalValue') => ({
	get: (name: string, fallback?: unknown) => values[name] ?? fallback,
	inspect: (name: string) => ({ [scope]: values[name] }),
});

test('the bundled tsrs is the default unless the window needs tsserver', () => {
	expect(useTsrs(settings({}), [])).toBe(true);
	expect(useTsrs(settings({ 'js/ts.experimental.useTsrs': false }), [])).toBe(false);
	expect(useTsrs(settings({}), [{ name: 'plugin' }])).toBe(false);
	for (const key of ['js/ts.tsdk.path', 'typescript.tsdk', 'js/ts.tsserver.node.path', 'typescript.tsserver.nodePath']) {
		expect(useTsrs(settings({ [key]: 'custom' }), [])).toBe(false);
	}
});

test('a setting that only tsserver reads selects it', () => {
	for (const [key, standard, other] of [
		['js/ts.hover.maximumLength', 500, 2000],
		['typescript.suggest.completeFunctionCalls', false, true],
		['javascript.suggest.names', true, false],
		['typescript.preferences.includePackageJsonAutoImports', 'auto', 'off'],
	] as const) {
		expect(useTsrs(settings({ [key]: standard }), [])).toBe(true);
		expect(useTsrs(settings({ [key]: other }), [])).toBe(false);
	}
});

test('MDX is mapped by the files of the MDX extension, and by none when it is disabled', () => {
	expect(mdxContributions(undefined)).toEqual([]);
	const [{ inferredProjectContribution: { manifest, options } }] = mdxContributions({ id: 'unifiedjs.vscode-mdx', extensionPath: '/mdx' });
	expect(manifest.exec).toEqual([process.execPath, join('/mdx/dist/mdx-content-mapper.js')]);
	expect(options.remarkPlugins).toEqual([join('/mdx/dist/remark-frontmatter.js'), join('/mdx/dist/remark-gfm.js')]);
});

test('a workspace SDK selects tsserver only after the user picked the workspace version', () => {
	for (const key of ['js/ts.tsdk.path', 'typescript.tsdk']) {
		for (const scope of ['workspaceValue', 'workspaceFolderValue']) {
			expect(useTsrs(settings({ [key]: 'node_modules/typescript/lib' }, scope), [], false)).toBe(true);
			expect(useTsrs(settings({ [key]: 'node_modules/typescript/lib' }, scope), [], true)).toBe(false);
		}
	}
	expect(useTsrs(settings({}), [], true)).toBe(true);
	expect(useTsrs(settings({ 'js/ts.tsserver.node.path': 'node' }, 'workspaceValue'), [], false)).toBe(false);
});

test('project info maps to the tsserver response, no config to an implicit project', () => {
	expect(projectInfoResponse({ configFilePath: '/p/tsconfig.json' })).toEqual({ type: 'response', body: { configFileName: '/p/tsconfig.json' } });
	expect(projectInfoResponse({ configFilePath: '' }).body.configFileName).toStartWith('/dev/null/');
});

test('the client bundle may only import what the package ships', () => {
	expect(foreignImports('require("vscode"); require("vscode-languageclient/node"); require("fs"); require("node:path");')).toEqual([]);
	expect(foreignImports('require("@typescript/typescript/vscode"); import("left-pad"); require("vscode-languageclient-x");')).toEqual(['@typescript/typescript/vscode', 'left-pad', 'vscode-languageclient-x']);
});

const find = (files: Record<string, unknown>, file = '/p/tsconfig.json') => removedTs7Option(file, path => files[path] as object | undefined);

test('a root config with an option TypeScript 7 removed is found', () => {
	expect(find({})).toBeUndefined();
	expect(find({ '/p/tsconfig.json': { compilerOptions: { baseUrl: 'src' } } })).toBe('baseUrl');
	for (const value of ['Node', 'node10', 'classic']) {
		expect(find({ '/p/tsconfig.json': { compilerOptions: { moduleResolution: value } } })).toBe(`moduleResolution: ${value}`);
	}
	for (const value of ['bundler', 'nodenext']) {
		expect(find({ '/p/tsconfig.json': { compilerOptions: { moduleResolution: value } } })).toBeUndefined();
	}
});

test('relative extends are followed, package extends are not, cycles end', () => {
	const removed = { compilerOptions: { baseUrl: '.' } };
	expect(find({ '/p/tsconfig.json': { extends: './base' }, '/p/base.json': removed })).toBe('baseUrl');
	expect(find({ '/p/tsconfig.json': { extends: ['@x/a', '../shared/tsconfig.json'] }, '/shared/tsconfig.json': removed })).toBe('baseUrl');
	expect(find({ '/p/tsconfig.json': { extends: '@x/base' }, '/p/node_modules/@x/base.json': removed })).toBeUndefined();
	expect(find({ '/p/tsconfig.json': { extends: './a' }, '/p/a.json': { extends: './tsconfig.json' } })).toBeUndefined();
});

test('extends resolve and merge as TypeScript does', () => {
	const node = { compilerOptions: { moduleResolution: 'node' } };
	const bundler = { compilerOptions: { moduleResolution: 'bundler' } };
	expect(find({ '/p/tsconfig.json': { extends: './tsconfig.base' }, '/p/tsconfig.base.json': { compilerOptions: { baseUrl: 'src' } } })).toBe('baseUrl');
	expect(find({ '/p/tsconfig.json': { extends: './shared' }, '/p/shared': node })).toBe('moduleResolution: node');
	expect(find({ '/p/tsconfig.json': { extends: './base', compilerOptions: bundler.compilerOptions }, '/p/base.json': node })).toBeUndefined();
	const both = { '/p/legacy.json': node, '/p/modern.json': bundler };
	expect(find({ '/p/tsconfig.json': { extends: ['./legacy', './modern'] }, ...both })).toBeUndefined();
	expect(find({ '/p/tsconfig.json': { extends: ['./modern', './legacy'] }, ...both })).toBe('moduleResolution: node');
	expect(find({ '/p/tsconfig.json': { extends: './base', compilerOptions: { baseUrl: null } }, '/p/base.json': { compilerOptions: { baseUrl: 'src' } } })).toBeUndefined();
	const shared = { compilerOptions: { baseUrl: '.' } };
	expect(find({ '/p/tsconfig.json': { extends: ['./a', './b'] }, '/p/a.json': { extends: './c' }, '/p/b.json': { extends: './c' }, '/p/c.json': shared })).toBe('baseUrl');
});

test('module amd, umd, system or none with no moduleResolution implies classic', () => {
	expect(find({ '/p/tsconfig.json': { compilerOptions: { module: 'AMD' } } })).toBe('module: AMD');
	expect(find({ '/p/tsconfig.json': { compilerOptions: { module: 'esnext' } } })).toBeUndefined();
	expect(find({ '/p/tsconfig.json': { compilerOptions: { module: 'amd', moduleResolution: 'bundler' } } })).toBeUndefined();
});

test('the first workspace folder config with a removed option is reported', () => {
	const files = { '/b/jsconfig.json': { compilerOptions: { baseUrl: '.' } }, '/a/tsconfig.json': {} };
	const read = (path: string) => files[path as keyof typeof files];
	expect(workspaceRemovedOption(['/a', '/b'], read)).toEqual({ name: 'jsconfig.json', option: 'baseUrl' });
	expect(workspaceRemovedOption(['/a'], read)).toBeUndefined();
});

test('an empty exact base is read, not skipped for its .json sibling', () => {
	expect(find({ '/p/tsconfig.json': { extends: './shared' }, '/p/shared': {}, '/p/shared.json': { compilerOptions: { baseUrl: '.' } } })).toBeUndefined();
});

test('layered extends read each file once', () => {
	const files: Record<string, unknown> = { '/p/tsconfig.json': { extends: ['./l0a', './l0b'] } };
	for (let layer = 0; layer < 10; layer++) {
		const next = layer === 9 ? { compilerOptions: { baseUrl: '.' } } : { extends: [`./l${layer + 1}a`, `./l${layer + 1}b`] };
		files[`/p/l${layer}a.json`] = next;
		files[`/p/l${layer}b.json`] = next;
	}
	let reads = 0;
	expect(removedTs7Option('/p/tsconfig.json', path => (reads++, files[path] as object | undefined))).toBe('baseUrl');
	expect(reads).toBeLessThanOrEqual(2 * Object.keys(files).length);
});

let hasJsonc = true;
try {
	require.resolve('jsonc-parser');
} catch {
	hasJsonc = false;
}

test.skipIf(!hasJsonc)('a comment-only config reads as an empty object (needs jsonc-parser, which the extension ships)', () => {
	const dir = mkdtempSync(join(tmpdir(), 'tsrs-'));
	try {
		writeFileSync(join(dir, 'tsconfig.json'), '// nothing yet\n');
		expect(readJsonc(join(dir, 'tsconfig.json'))).toEqual({});
		expect(readJsonc(join(dir, 'missing.json'))).toBeUndefined();
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
});

test.skipIf(hasJsonc)('a missing jsonc-parser is logged once and reads as no config', () => {
	const errors: unknown[][] = [];
	const original = console.error;
	console.error = (...args: unknown[]) => void errors.push(args);
	try {
		expect(readJsonc('/p/tsconfig.json')).toBeUndefined();
		expect(readJsonc('/p/jsconfig.json')).toBeUndefined();
	} finally {
		console.error = original;
	}
	expect(errors).toEqual([['tsrs: cannot load jsonc-parser, skipping the TypeScript 7 options check']]);
});
