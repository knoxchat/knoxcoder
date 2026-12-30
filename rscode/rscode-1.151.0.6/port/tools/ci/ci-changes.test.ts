import { expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

function changes(paths: string[]) {
	const run = Bun.spawnSync(['bash', join(import.meta.dir, 'ci-changes')], { stdin: Buffer.from(paths.map(path => `${path}\n`).join('')) });
	expect(run.exitCode).toBe(0);
	return Object.fromEntries(run.stdout.toString().trim().split('\n').map(line => line.split('=')));
}

test('documents, agent files and README pictures skip the Rust, deps and macOS jobs', () => {
	expect(changes(['README.md', 'AGENTS.md', 'docs/performance.md', 'port/notes.md', 'port/ledger.md', '.agents/skills/pr/SKILL.md', 'port/assets/icon.png', 'port/plans/a.md'])).toEqual({
		rust: 'false',
		deps: 'false',
		macos: 'false',
	});
});

test('one path outside the docs list runs Rust, while keeping deps and macOS off for portable code', () => {
	for (const path of ['native/crates/app/src/main.rs', 'native/crates/app/src/workbench/walkthrough_part/vs_code_editor_walkthrough.md', 'port/patches/a.md', 'flake.nix', 'new-folder/file']) {
		expect(changes(['README.md', path])).toEqual({ rust: 'true', deps: 'false', macos: 'false' });
	}
});

test('dependency and license files trigger deps checks', () => {
	for (const path of ['native/Cargo.lock', 'native/Cargo.toml', 'native/crates/app/Cargo.toml', 'native/deny.toml', 'port/tools/ci/check-licenses']) {
		expect(changes([path]).deps).toBe('true');
	}
});

test('macOS-specific files and CI workflow changes trigger macOS jobs', () => {
	for (const path of ['native/crates/app/src/webview/macos.rs', 'native/vendor/gpui-fast/crates/gpui_platform_apple/src/lib.rs', 'native/crates/app/build.rs', 'port/AppIcon.icon/icon.json', 'port/product.json', '.github/workflows/ci.yml', 'port/tools/ci/ci-changes']) {
		expect(changes(['README.md', path])).toMatchObject({ rust: 'true', macos: 'true' });
	}
});

test('no path at all runs everything', () => {
	expect(changes([])).toEqual({ rust: 'true', deps: 'true', macos: 'true' });
});

test('moving a manifest to docs still runs the checks for the deleted manifest', () => {
	const cwd = mkdtempSync(join(tmpdir(), 'rscode-ci-changes-'));
	const git = (...args: string[]) => {
		const run = Bun.spawnSync(['git', '-c', 'commit.gpgsign=false', '-c', 'core.hooksPath=/dev/null',
			'-c', 'user.name=Test', '-c', 'user.email=test@example.invalid', ...args], { cwd });
		expect(run.exitCode).toBe(0);
	};
	const classifyHead = () => {
		const run = Bun.spawnSync(['bash', join(import.meta.dir, 'ci-changes'), 'HEAD^1', 'HEAD'], { cwd, stdin: 'ignore' });
		expect(run.exitCode).toBe(0);
		return run.stdout.toString();
	};
	try {
		git('init', '-q');
		git('config', 'diff.renames', 'true');
		mkdirSync(join(cwd, 'native'));
		mkdirSync(join(cwd, 'docs'));
		writeFileSync(join(cwd, 'native/Cargo.toml'), '[package]\nname = "example"\n');
		git('add', 'native/Cargo.toml');
		git('commit', '-qm', 'Add the manifest');
		git('mv', 'native/Cargo.toml', 'docs/example.md');
		git('commit', '-qm', 'Move the manifest');

		expect(classifyHead()).toBe('rust=true\ndeps=true\nmacos=true\n');

		git('mv', 'docs/example.md', 'docs/renamed.md');
		git('commit', '-qm', 'Rename a document');
		expect(classifyHead()).toBe('rust=false\ndeps=false\nmacos=false\n');
	} finally {
		rmSync(cwd, { recursive: true, force: true });
	}
});
