/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import assert from 'assert';
import { spawnSync } from 'child_process';
import * as fs from 'fs';
import * as os from 'os';
import path from 'path';
import { suite, test } from 'node:test';
import { pathToFileURL } from 'url';
import { applyNativeBuildEnv, clearNativeBuildEnv, getNativeBuildEnv, readNativeBuildConfig } from '../../npm/nativeBuildEnv.ts';

const repoRoot = path.join(import.meta.dirname, '../../..');

const npmrcUnknownKeys = new Set([
	'disturl',
	'target',
	'ms_build_id',
	'runtime',
	'build_from_source',
	'force_process_config',
	'timeout',
]);

const npmrcFiles = [
	'.npmrc',
	'build/.npmrc',
	'remote/.npmrc',
	'extensions/git/.npmrc',
	'extensions/github/.npmrc',
	'extensions/markdown-language-features/.npmrc',
];

suite('nativeBuildEnv', () => {
	test('project .npmrc files only use npm-supported keys', () => {
		for (const relative of npmrcFiles) {
			const file = path.join(repoRoot, relative);
			const keys: string[] = [];
			for (const line of fs.readFileSync(file, 'utf8').split(/\r?\n/)) {
				const trimmed = line.trim();
				if (!trimmed || trimmed.startsWith('#') || trimmed.startsWith(';')) {
					continue;
				}
				const eq = trimmed.indexOf('=');
				if (eq > 0) {
					keys.push(trimmed.slice(0, eq).trim());
				}
			}
			assert.deepStrictEqual(keys.filter(key => npmrcUnknownKeys.has(key)), [], relative);
		}
	});

	test('reads the repository Electron and server nativeBuild fields', () => {
		const root = readNativeBuildConfig(repoRoot);
		const remote = readNativeBuildConfig(path.join(repoRoot, 'remote'));
		const build = readNativeBuildConfig(path.join(repoRoot, 'build'));
		assert.strictEqual(root?.runtime, 'electron');
		assert.ok(root?.target);
		assert.ok(root?.msBuildId);
		assert.strictEqual(remote?.runtime, 'node');
		assert.ok(remote?.target);
		assert.ok(remote?.msBuildId);
		assert.strictEqual(build?.runtime, 'node');
		assert.strictEqual(build?.target, undefined);
		assert.strictEqual(build?.forceProcessConfig, true);
	});

	test('getNativeBuildEnv maps fields and clears unset keys', () => {
		const env = getNativeBuildEnv(repoRoot, {}, 'linux');
		assert.strictEqual(env.npm_config_runtime, 'electron');
		assert.strictEqual(env.npm_config_disturl, 'https://electronjs.org/headers');
		assert.strictEqual(env.npm_config_build_from_source, 'true');
		assert.strictEqual(env.npm_config_force_process_config, undefined);
		const applied = applyNativeBuildEnv({ npm_config_force_process_config: 'true' }, repoRoot, {}, 'linux');
		assert.strictEqual(applied.npm_config_force_process_config, undefined);
		assert.strictEqual(applied.npm_config_runtime, 'electron');
		clearNativeBuildEnv(applied);
		assert.strictEqual(applied.npm_config_runtime, undefined);
	});

	test('build nativeBuild uses the running Node.js version', () => {
		const env = getNativeBuildEnv(path.join(repoRoot, 'build'), { hostArch: true, runningNodeTarget: true }, 'darwin', 'arm64', '24.22.3');
		assert.strictEqual(env.npm_config_runtime, 'node');
		assert.strictEqual(env.npm_config_target, '24.22.3');
		assert.strictEqual(env.npm_config_arch, 'arm64');
		assert.strictEqual(env.npm_config_force_process_config, 'true');
	});

	test('nativeBuildRegister.ts copies nativeBuild onto npm_config_*', () => {
		const tempRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'knox-native-build-register-'));
		try {
			fs.writeFileSync(path.join(tempRoot, 'package.json'), JSON.stringify({
				nativeBuild: { runtime: 'electron', target: '42.0.0', disturl: 'https://example.test/headers', msBuildId: '1', buildFromSource: true },
			}));
			const register = path.join(repoRoot, 'build', 'npm', 'nativeBuildRegister.ts');
			const nodeOptions = `--experimental-strip-types --import ${pathToFileURL(register).href}`;
			const probe = 'console.log(JSON.stringify({ runtime: process.env.npm_config_runtime, target: process.env.npm_config_target, disturl: process.env.npm_config_disturl, msBuildId: process.env.npm_config_ms_build_id, buildFromSource: process.env.npm_config_build_from_source }))';
			const spawnEnv: Record<string, string | undefined> = { ...process.env, INIT_CWD: tempRoot, NODE_OPTIONS: nodeOptions };
			delete spawnEnv.npm_config_runtime;
			delete spawnEnv.npm_config_target;
			delete spawnEnv.npm_config_disturl;
			delete spawnEnv.npm_config_ms_build_id;
			delete spawnEnv.npm_config_build_from_source;
			const result = spawnSync(process.execPath, ['-e', probe], {
				cwd: tempRoot,
				encoding: 'utf8',
				env: { ...spawnEnv, npm_lifecycle_event: 'install', npm_command: 'ci' },
			});
			assert.strictEqual(result.status, 0, result.stderr);
			assert.deepStrictEqual(JSON.parse(result.stdout), {
				runtime: 'electron',
				target: '42.0.0',
				disturl: 'https://example.test/headers',
				msBuildId: '1',
				buildFromSource: 'true',
			});
			const skipped = spawnSync(process.execPath, ['-e', probe], {
				cwd: tempRoot,
				encoding: 'utf8',
				env: { ...spawnEnv, npm_lifecycle_event: 'postinstall', npm_command: 'ci' },
			});
			assert.strictEqual(skipped.status, 0, skipped.stderr);
			assert.deepStrictEqual(JSON.parse(skipped.stdout), {});
		} finally {
			fs.rmSync(tempRoot, { recursive: true, force: true });
		}
	});

	test('.npmrc node-options load the register module from a nested directory on any path', () => {
		// A space, `#` and `%` in the path catch loaders that treat it as a string instead of a file URL.
		const tempRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'knox native #1 %20-'));
		try {
			const packageDir = path.join(tempRoot, 'node_modules', '@scope', 'addon');
			fs.mkdirSync(packageDir, { recursive: true });
			fs.mkdirSync(path.join(tempRoot, 'build', 'npm'), { recursive: true });
			fs.copyFileSync(path.join(repoRoot, 'build', 'npm', 'nativeBuildRegister.ts'), path.join(tempRoot, 'build', 'npm', 'nativeBuildRegister.ts'));
			fs.writeFileSync(path.join(tempRoot, 'package.json'), JSON.stringify({ type: 'module', nativeBuild: { runtime: 'electron', target: '42.0.0' } }));
			for (const relative of ['.npmrc', 'build/.npmrc', 'remote/.npmrc']) {
				const nodeOptions = /^node-options=(.*)$/m.exec(fs.readFileSync(path.join(repoRoot, relative), 'utf8'))?.[1];
				assert.ok(nodeOptions && !nodeOptions.includes('${'), relative);
				const result = spawnSync(process.execPath, ['-e', 'console.log(process.env.npm_config_target)'], {
					cwd: packageDir,
					encoding: 'utf8',
					env: { ...process.env, INIT_CWD: tempRoot, NODE_OPTIONS: nodeOptions, npm_lifecycle_event: 'install', npm_command: 'ci' },
				});
				assert.strictEqual(result.status, 0, `${relative}: ${result.stderr}`);
				assert.strictEqual(result.stdout.trim(), '42.0.0', relative);
			}
		} finally {
			fs.rmSync(tempRoot, { recursive: true, force: true });
		}
	});
});
