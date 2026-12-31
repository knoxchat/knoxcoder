import { expect, test } from 'bun:test';
import { existsSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, relative } from 'node:path';
import { copyHoisted, rebuildNativeModule, writeDistEntry } from './app-files.ts';

// A pnpm store: each package in .pnpm/<name>@<version>/node_modules/<name>, its dependencies linked beside it.
function pnpmPackage(store: string, name: string, version: string, dependencies: Record<string, string>) {
	const dir = join(store, `${name}@${version}/node_modules/${name}`);
	mkdirSync(dir, { recursive: true });
	writeFileSync(join(dir, 'package.json'), JSON.stringify({ name, version, dependencies }));
	for (const [dependency, dependencyVersion] of Object.entries(dependencies)) {
		const at = join(store, `${name}@${version}/node_modules/${dependency}`);
		symlinkSync(relative(dirname(at), join(store, `${dependency}@${dependencyVersion}/node_modules/${dependency}`)), at);
	}
}

test('copyHoisted lays out real folders as npm hoists them, nesting a second version and ending cycles', () => {
	const tmp = mkdtempSync(join(tmpdir(), 'hoist-'));
	const store = join(tmp, 'source/node_modules/.pnpm');
	// a -> b -> c@2, b -> a (a cycle); the root also needs c@1.
	pnpmPackage(store, 'a', '1', { b: '1' });
	pnpmPackage(store, 'b', '1', { a: '1', c: '2' });
	pnpmPackage(store, 'c', '1', {});
	pnpmPackage(store, 'c', '2', {});
	for (const [name, version] of [['a', '1'], ['c', '1']]) {
		symlinkSync(relative(join(tmp, 'source/node_modules'), join(store, `${name}@${version}/node_modules/${name}`)), join(tmp, 'source/node_modules', name));
	}
	const root = join(tmp, 'out');
	const copied = copyHoisted(join(tmp, 'source'), ['c', 'a'], root);
	const version = (path: string) => JSON.parse(readFileSync(join(root, path, 'package.json'), 'utf8')).version;
	expect([...copied.keys()]).toEqual(['c', 'a']);
	expect([version('node_modules/a'), version('node_modules/b'), version('node_modules/c'), version('node_modules/b/node_modules/c')]).toEqual(['1', '1', '1', '2']);
	expect(existsSync(join(root, 'node_modules/b/node_modules/a'))).toBe(false);
	expect(lstatSync(join(root, 'node_modules/b')).isSymbolicLink()).toBe(false);
	rmSync(tmp, { recursive: true, force: true });
});

test('copyHoisted keeps the root version when a different version is visited first', () => {
	const tmp = mkdtempSync(join(tmpdir(), 'hoist-order-'));
	try {
		const source = join(tmp, 'source');
		const store = join(source, 'node_modules/.pnpm');
		pnpmPackage(store, 'a', '1', { b: '2' });
		pnpmPackage(store, 'b', '1', {});
		pnpmPackage(store, 'b', '2', {});
		for (const [name, version] of [['a', '1'], ['b', '1']]) {
			const at = join(source, 'node_modules', name);
			symlinkSync(relative(dirname(at), join(store, `${name}@${version}/node_modules/${name}`)), at);
		}
		const root = join(tmp, 'out');
		copyHoisted(source, ['a', 'b'], root);
		const fromRoot = createRequire(join(root, 'entry.js'));
		const fromA = createRequire(join(root, 'node_modules/a/entry.js'));
		expect(fromRoot('b/package.json').version).toBe('1');
		expect(fromA('b/package.json').version).toBe('2');
	} finally {
		rmSync(tmp, { recursive: true, force: true });
	}
});

test('rebuildNativeModule reports a prebuilt addon without binding.gyp instead of hanging', () => {
	const tmp = mkdtempSync(join(tmpdir(), 'rebuild-'));
	try {
		const source = join(tmp, 'source');
		pnpmPackage(source, 'addon', '1', {});
		const addon = 'node_modules/addon/addon.node';
		const file = join(tmp, 'app/node_modules/.pnpm/addon@1', addon);
		mkdirSync(dirname(file), { recursive: true });
		writeFileSync(join(source, 'addon@1', addon), 'prebuilt');
		writeFileSync(file, 'prebuilt');
		// An unbounded synchronous search would hang the test runner too.
		const run = Bun.spawnSync([process.execPath, '-e', `
			import { rebuildNativeModule } from './app-files.ts';
			const [file, app, entry] = process.argv.slice(1);
			await rebuildNativeModule(file, app, new Map([['addon@1', entry]]), []);
		`, file, join(tmp, 'app'), join(source, 'addon@1')], { cwd: import.meta.dir, env: { ...process.env, TMPDIR: tmp }, timeout: 3000 });
		expect(run.exitCode).toBe(1);
		expect(run.stderr.toString()).toContain('addon.node: no binding.gyp');
		expect(readFileSync(file, 'utf8')).toBe('prebuilt');
		expect(readdirSync(tmp).filter(name => name.startsWith('rscode-native-'))).toEqual([]);
	} finally {
		rmSync(tmp, { recursive: true, force: true });
	}
});

test('rebuildNativeModule identifies an addon outside the copied pnpm entries', async () => {
	const file = join('app', 'extensions', 'example', 'addon.node');
	await expect(rebuildNativeModule(file, 'app', new Map(), [])).rejects.toThrow('addon.node: not in a copied pnpm entry');
});

test('writeDistEntry gives typescript-language-features the dist/extension.js vue.volar resolves, loading out (rscode#422)', () => {
	const extension = mkdtempSync(join(tmpdir(), 'dist-entry-'));
	try {
		mkdirSync(join(extension, 'out'));
		writeFileSync(join(extension, 'out/extension.js'), 'exports.from = "out";');
		writeDistEntry(extension);
		// vue.volar 3.4.1 extensions/vscode/src/extension.ts `patchTypeScriptExtension` resolves this path.
		const entry = require.resolve('./dist/extension.js', { paths: [extension] });
		expect(require(entry).from).toBe('out');
	} finally {
		rmSync(extension, { recursive: true, force: true });
	}
});
