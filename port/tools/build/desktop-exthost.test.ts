import { expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';

test('the Bun desktop host does not select the web-worker path of an extension', () => {
	const temp = realpathSync(tmpdir());
	const root = mkdtempSync(join(temp, 'rscode-desktop-exthost-'));
	try {
		const patch = join(import.meta.dir, '../../patches/src-bootstrap-exthost.patch');
		const applied = Bun.spawnSync(['git', 'apply', patch], { cwd: root });
		expect(applied.exitCode).toBe(0);

		// Run the real boot entry; replace the IPC host with a desktop-vs-worker observer.
		for (const [path, source] of Object.entries({
			'vs/base/node/uncFsGuard.js': '',
			'vs/base/node/bunRequestTimeout.js': '',
			'bootstrap-meta.js': 'export const product = {}, pkg = {};',
			'bootstrap-node.js': 'export function removeGlobalNodeJsModuleLookupPaths() {}',
			'vs/workbench/api/node/extensionHostProcess.js': "console.log(typeof self, typeof process.kill);",
		})) {
			const file = join(root, 'src', path);
			mkdirSync(dirname(file), { recursive: true });
			writeFileSync(file, source);
		}
		const result = Bun.spawnSync([process.execPath, '--no-env-file', join(root, 'src/bootstrap-exthost.ts')], { cwd: root });
		expect(result.exitCode).toBe(0);
		expect(result.stdout.toString().trim()).toBe('undefined function');
	} finally {
		if (dirname(realpathSync(root)) === temp) {
			rmSync(root, { recursive: true });
		}
	}
});
