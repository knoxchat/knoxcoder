/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import assert from 'assert';
import * as fs from 'fs/promises';
import * as os from 'os';
import * as path from 'path';
import { readFileSync } from 'fs';
import { suite, test } from 'node:test';
import { getElectronVersion, shouldDownloadElectron } from './electronVersion.ts';
import { getServerNodeVersion } from './node.ts';

const repoRoot = path.dirname(path.dirname(import.meta.dirname));

async function writeNativeBuild(rootDir: string): Promise<void> {
	await fs.writeFile(path.join(rootDir, 'package.json'), JSON.stringify({
		nativeBuild: { runtime: 'electron', target: '42.9.3', disturl: 'https://electronjs.org/headers', msBuildId: 'test' },
	}));
}

suite('Electron runtime reuse', () => {
	for (const platform of ['darwin', 'linux', 'win32'] as const) {
		test(`checks the version and executable on ${platform}`, async () => {
			const tempRoot = await fs.mkdtemp(path.join(os.tmpdir(), 'vscode-electron-reuse-'));
			try {
				await writeNativeBuild(tempRoot);
				await fs.writeFile(path.join(tempRoot, 'product.json'), JSON.stringify({
					nameLong: 'Code - OSS',
					nameShort: 'Code - OSS',
					applicationName: 'code-oss',
				}));
				const electronDir = path.join(tempRoot, '.build', 'electron');
				const executable = platform === 'darwin'
					? path.join(electronDir, 'Code - OSS.app', 'Contents', 'MacOS', 'Code - OSS')
					: path.join(electronDir, platform === 'win32' ? 'Code - OSS.exe' : 'code-oss');
				const results = [shouldDownloadElectron(tempRoot, {}, platform)];
				await fs.mkdir(path.dirname(executable), { recursive: true });
				await fs.writeFile(path.join(electronDir, 'version'), 'v42.9.3\n');
				results.push(shouldDownloadElectron(tempRoot, {}, platform));
				await fs.writeFile(executable, 'runtime');
				await fs.chmod(executable, 0o755);
				results.push(shouldDownloadElectron(tempRoot, {}, platform));
				results.push(shouldDownloadElectron(tempRoot, { VSCODE_FORCE_PRELAUNCH: '1' }, platform));
				results.push(shouldDownloadElectron(tempRoot, { VSCODE_SKIP_PRELAUNCH: '1', VSCODE_FORCE_PRELAUNCH: '1' }, platform));
				await fs.writeFile(path.join(electronDir, 'version'), '42.9.2');
				results.push(shouldDownloadElectron(tempRoot, {}, platform));
				await fs.writeFile(path.join(electronDir, 'version'), '42.9.3');
				await fs.rm(executable);
				await fs.mkdir(executable);
				results.push(shouldDownloadElectron(tempRoot, {}, platform));
				await fs.rm(path.join(electronDir, 'version'));
				await fs.mkdir(path.join(electronDir, 'version'));
				results.push(shouldDownloadElectron(tempRoot, {}, platform));

				assert.deepStrictEqual(results, [true, true, false, true, false, true, true, true]);
			} finally {
				await fs.rm(tempRoot, { recursive: true, force: true });
			}
		});
	}

	test('refreshes a non-executable POSIX runtime', { skip: process.platform === 'win32' }, async () => {
		const tempRoot = await fs.mkdtemp(path.join(os.tmpdir(), 'vscode-electron-reuse-'));
		try {
			await writeNativeBuild(tempRoot);
			await fs.writeFile(path.join(tempRoot, 'product.json'), JSON.stringify({ applicationName: 'code-oss' }));
			const electronDir = path.join(tempRoot, '.build', 'electron');
			await fs.mkdir(electronDir, { recursive: true });
			await fs.writeFile(path.join(electronDir, 'version'), '42.9.3');
			await fs.writeFile(path.join(electronDir, 'code-oss'), 'runtime', { mode: 0o644 });
			assert.strictEqual(shouldDownloadElectron(tempRoot, {}, 'linux'), true);
		} finally {
			await fs.rm(tempRoot, { recursive: true, force: true });
		}
	});

	test('honors explicit skip without requiring installation metadata', () => {
		assert.strictEqual(shouldDownloadElectron('/unused', { VSCODE_SKIP_PRELAUNCH: '1' }), false);
	});

	test('does not silently reuse a runtime when repository configuration cannot be read', () => {
		assert.throws(() => shouldDownloadElectron('/unused', {}), { code: 'ENOENT' });
	});
});

suite('Runtime versions', () => {
	test('reads the Electron and server Node.js versions from the nativeBuild field', async () => {
		const tempRoot = await fs.mkdtemp(path.join(os.tmpdir(), 'vscode-runtime-versions-'));
		try {
			await writeNativeBuild(tempRoot);
			await fs.mkdir(path.join(tempRoot, 'remote'));
			await fs.writeFile(path.join(tempRoot, 'remote', 'package.json'), JSON.stringify({
				nativeBuild: { runtime: 'node', target: '24.22.1', disturl: 'https://nodejs.org/dist', msBuildId: '488038' },
			}));
			assert.deepStrictEqual([getElectronVersion(tempRoot), getServerNodeVersion(tempRoot)], [
				{ electronVersion: '42.9.3', msBuildId: 'test' },
				{ nodeVersion: '24.22.1', internalNodeVersion: '488038' },
			]);
		} finally {
			await fs.rm(tempRoot, { recursive: true, force: true });
		}
	});

	test('rejects a missing or invalid nativeBuild field', async () => {
		const tempRoot = await fs.mkdtemp(path.join(os.tmpdir(), 'vscode-runtime-versions-'));
		try {
			const messages: string[] = [];
			for (const nativeBuild of [undefined, { runtime: 'node', target: '24.22.1', disturl: 'https://nodejs.org/dist', msBuildId: '1' }, { runtime: 'electron', target: 43, disturl: 'x' }, { runtime: 'electron', disturl: 'x', ms_build_id: '1' }]) {
				await fs.writeFile(path.join(tempRoot, 'package.json'), JSON.stringify({ nativeBuild }));
				assert.throws(() => getElectronVersion(tempRoot), (error: Error) => { messages.push(error.message.replaceAll(tempRoot, ' ')); return true; });
			}
			assert.deepStrictEqual(messages, [
				`The nativeBuild field of ${path.join(' ', 'package.json')} must have the runtime "electron", a target and an msBuildId.`,
				`The nativeBuild field of ${path.join(' ', 'package.json')} must have the runtime "electron", a target and an msBuildId.`,
				`Invalid nativeBuild field in ${path.join(' ', 'package.json')}: "target" must be a string. See NativeBuildConfig in build/npm/nativeBuildEnv.ts.`,
				`Invalid nativeBuild field in ${path.join(' ', 'package.json')}: unknown property "ms_build_id". See NativeBuildConfig in build/npm/nativeBuildEnv.ts.`,
			]);
		} finally {
			await fs.rm(tempRoot, { recursive: true, force: true });
		}
	});

	test('repository nativeBuild matches the npm electron package', () => {
		const pkg = JSON.parse(readFileSync(path.join(repoRoot, 'package.json'), 'utf8')) as {
			nativeBuild?: { target?: string; msBuildId?: string };
			devDependencies?: { electron?: string };
		};
		const version = getElectronVersion(repoRoot);
		assert.strictEqual(version.electronVersion, pkg.nativeBuild?.target);
		assert.strictEqual(version.msBuildId, pkg.nativeBuild?.msBuildId);
		assert.strictEqual(pkg.devDependencies?.electron, pkg.nativeBuild?.target);
	});
});
