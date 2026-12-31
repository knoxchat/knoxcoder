import { expect, test } from 'bun:test';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

// large-tree ends with sync, which took over bun's 5 s on a machine that others write to.
const timeout = 60_000;

test('the tree has the asked folders and files, most of them ignored, in one commit', () => {
	const dir = mkdtempSync(join(tmpdir(), 'large-tree-test-'));
	const tree = join(dir, 'tree');
	const config = join(dir, 'gitconfig');
	const hooks = join(dir, 'hooks');
	writeFileSync(config, `[commit]\n\tgpgsign = true\n[gpg]\n\tprogram = false\n[core]\n\thooksPath = ${hooks}\n`);
	mkdirSync(hooks);
	writeFileSync(join(hooks, 'pre-commit'), '#!/bin/sh\nexit 1\n', { mode: 0o755 });
	// CDPATH would lead a cd to this folder of the same name.
	const elsewhere = join(dir, 'elsewhere');
	mkdirSync(join(elsewhere, 'tree'), { recursive: true });
	const run = (...command: string[]) => {
		const { exitCode, stdout, stderr } = Bun.spawnSync(command, { cwd: dir, env: { ...process.env, GIT_CONFIG_GLOBAL: config, CDPATH: elsewhere } });
		expect(stderr.toString()).toBe('');
		expect(exitCode).toBe(0);
		return stdout.toString();
	};
	run(join(import.meta.dir, 'large-tree'), 'tree', '01000', '5000');
	expect(readdirSync(join(elsewhere, 'tree'))).toEqual([]);
	const entries = readdirSync(tree, { recursive: true, withFileTypes: true }).filter(entry => !`${entry.parentPath}/${entry.name}`.startsWith(join(tree, '.git/')) && entry.name !== '.git');
	const folders = entries.filter(entry => entry.isDirectory());
	expect(folders.length + 1).toBe(1000);
	expect(entries.length - folders.length).toBe(5000);
	expect(run('git', '-C', tree, 'ls-files').trim().split('\n').length).toBe(51);
	expect(run('git', '-C', tree, 'status', '--porcelain')).toBe('');
	expect(run('git', '-C', tree, 'rev-list', '--count', 'HEAD').trim()).toBe('1');
	rmSync(dir, { recursive: true });
}, timeout);

test('counts that leave nothing outside node_modules make no tree', () => {
	const dir = mkdtempSync(join(tmpdir(), 'large-tree-test-'));
	const tree = join(dir, 'tree');
	const exitCode = (folders: string, files: string) => Bun.spawnSync([join(import.meta.dir, 'large-tree'), tree, folders, files]).exitCode;
	for (const [folders, files] of [['50', '100'], ['99', '100'], ['100', '99'], ['1e3', '5000']]) {
		expect(exitCode(folders, files)).toBe(1);
		expect(existsSync(tree)).toBe(false);
	}
	expect(exitCode('100', '100')).toBe(0);
	rmSync(dir, { recursive: true });
}, timeout);
