// clean.sh in the root, in a project of its own. TEST_BASH names another bash: macOS has 3.2.
import { afterAll, beforeEach, expect, test } from 'bun:test';
import { cpSync, existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';

const root = realpathSync(mkdtempSync(join(tmpdir(), 'knoxcoder-clean-')));
const tree = join(root, 'tree');
afterAll(() => rmSync(root, { recursive: true, force: true }));

function file(path: string) {
	mkdirSync(dirname(join(tree, path)), { recursive: true });
	writeFileSync(join(tree, path), 'x');
}

function run(program: string, args: string[], cwd = tree) {
	// The checkout around this one is not the project.
	const { stdout, stderr, exitCode } = Bun.spawnSync([program, ...args], { cwd, env: { ...process.env, GIT_CEILING_DIRECTORIES: root } });
	return { code: exitCode, output: stdout.toString() + stderr.toString() };
}
const clean = (...args: string[]) => run(process.env.TEST_BASH ?? 'bash', [join(tree, 'clean.sh'), ...args], root);
const has = (path: string) => existsSync(join(tree, path));

const builds = ['native/target/debug/app', 'knoxcoder/cli/target/debug/cli'];
const packages = ['knoxcoder/node_modules/a/index.js', 'upstream/node_modules/b/index.js', 'folder/with space/node_modules/c/node_modules/d.js'];
const finished = ['native/target/KnoxCoder-darwin-arm64.dmg', 'native/target/latest-macos-arm64.json', 'native/target/SHA256SUMS'];
const kept = ['src/target/target.rs', 'fixtures/node_modules/foo/package.json', 'upstream/test/node_modules/foo/package.json', '.claude/worktrees/a/native/target/debug/app', 'elsewhere/a.js'];

beforeEach(() => {
	rmSync(tree, { recursive: true, force: true });
	for (const path of [...builds, ...packages, ...finished, ...kept, 'native/Cargo.toml', 'knoxcoder/cli/Cargo.toml', '.claude/worktrees/a/native/Cargo.toml']) {
		file(path);
	}
	cpSync(join(import.meta.dir, '../../clean.sh'), join(tree, 'clean.sh'));
	symlinkSync('../elsewhere', join(tree, 'folder/node_modules'));
	for (const [folder, fixture] of [['upstream', 'test'], ['.', 'fixtures']]) {
		run('git', ['init', '-q', folder]);
		run('git', ['-C', folder, 'add', '-f', fixture]);
	}
});

test('builds and installed packages go, fixtures and finished packages stay', () => {
	const { code, output } = clean();
	expect(code).toBe(0);
	expect(output).toContain('keep          upstream/test/node_modules (tracked by git)');
	expect(output).toContain('Removed 5 folders');
	expect([...builds, ...packages].filter(has)).toEqual([]);
	expect([...kept, ...finished, 'folder/node_modules'].filter(path => !has(path))).toEqual([]);
	expect(clean('--packages').code).toBe(0);
	expect(has('native/target')).toBe(false);
});

test('a dry run deletes nothing', () => {
	const { code, output } = clean('--dry-run');
	expect([code, output.match(/^would remove/gm)?.length]).toEqual([0, 5]);
	expect([...builds, ...packages, ...finished].filter(path => !has(path))).toEqual([]);
});

test('one kind can be cleaned alone', () => {
	expect(clean('target').code).toBe(0);
	expect([...builds, ...packages].filter(has)).toEqual(packages);
	expect(clean('node_modules').code).toBe(0);
	expect(packages.filter(has)).toEqual([]);
});

test('an unknown option and a folder without git delete nothing', () => {
	expect(clean('--everything').code).toBe(2);
	expect(clean('--help').output).toContain('./clean.sh --dry-run');
	rmSync(join(tree, '.git'), { recursive: true });
	expect(clean().code).toBe(1);
	expect([...builds, ...packages].filter(path => !has(path))).toEqual([]);
});
