import { expect, test } from 'bun:test';

// Bun 1.4.5 keeps the export names of the first vscode mock in a process, and other tests mock vscode too.
test('client.isolated.ts passes in a process of its own', () => {
	const { exitCode, stderr } = Bun.spawnSync([process.execPath, 'test', './client.isolated.ts'], { cwd: import.meta.dir });
	expect(exitCode, stderr.toString()).toBe(0);
});
