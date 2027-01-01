import { afterEach, beforeEach, expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { writeFeedEntries } from '../package/app-files.ts';
import { artifacts as artifactPrefix, changes, expected, platforms, prepare } from './prepare-release.ts';

const product = { version: '1.151.0', knoxcoderVersion: '3.0.0', quality: 'stable', commit: 'abc', date: '2026-12-31T10:00:00.000Z', updateUrl: 'https://github.com/knoxchat/knoxcoder/releases' };
const changelog = '# Changelog\n\n## [Unreleased]\n\n## [3.0.0] - 2027-01-02\n\n### Changed\n\n- **New.** In Rust.\n\n## [2.3.6] - 2026-12-29\n\n- Old.\n';
const release = { version: '3.0.0', commit: 'abc', changelog };

let dir: string;
let artifacts: string;
let mac: string;

/** What v2.3.6 has on GitHub: links, scripts and the updater of an installed 2.x know these names. */
const namesOf2x = [
	'KnoxCoder-2.3.6-darwin-arm64.zip', 'KnoxCoder-darwin-arm64.dmg', 'latest-darwin-arm64.json', 'SHA256SUMS',
	...['arm64', 'x64'].flatMap(arch => [
		...['deb', 'rpm', 'tar.gz'].map(end => `KnoxCoder-2.3.6-linux-${arch}.${end}`), `latest-linux-${arch}.json`,
		...['-system-setup.exe', '-user-setup.exe', '.zip'].map(end => `KnoxCoder-2.3.6-win32-${arch}${end}`),
		...['archive', 'system', 'user'].map(target => `latest-win32-${arch}-${target}.json`),
	]),
];

/** The folders as `gh run download` leaves them, and one with what the signing Mac made. */
beforeEach(async () => {
	dir = mkdtempSync(join(tmpdir(), 'release-test-'));
	[artifacts, mac] = [join(dir, 'artifacts'), join(dir, 'target')];
	for (const platform of platforms) {
		const folder = platform === 'darwin-arm64' ? mac : join(artifacts, `knoxcoder-${platform}-unsigned`);
		await write(folder, platform);
	}
});
afterEach(() => rmSync(dir, { recursive: true, force: true }));

async function write(folder: string, platform: string, text = 'package', from = product) {
	mkdirSync(folder, { recursive: true });
	const { packages, feeds } = expected('3.0.0', platform);
	packages.forEach(name => writeFileSync(join(folder, name), `${text} ${name}`));
	for (const [target, file] of Object.entries(feeds)) {
		await writeFeedEntries(join(folder, file), from, target);
	}
}

test('a release holds every package, one feed entry for each target, the sums and the notes', async () => {
	const out = join(dir, 'v3.0.0');
	await prepare(out, [artifacts, mac], release);
	const files = readdirSync(out);
	expect(files.filter(name => name.startsWith('latest-')).sort()).toEqual([
		'latest-darwin-arm64.json', 'latest-linux-arm64.json', 'latest-linux-x64.json', 'latest-macos-arm64.json',
		...['arm64', 'x64'].flatMap(arch => ['archive', 'system', 'user'].map(target => `latest-win32-${arch}-${target}.json`)),
	]);
	expect(readdirSync(join(out, 'pre-release'))).toHaveLength(9);
	const packages = files.filter(name => name.startsWith('KnoxCoder-'));
	expect(packages).toHaveLength(21);
	const sums = readFileSync(join(out, 'SHA256SUMS'), 'utf8').trimEnd().split('\n').map(line => line.split('  '));
	expect(sums.map(([, name]) => name)).toEqual(packages.sort());
	const archive = 'KnoxCoder-3.0.0-darwin-arm64.zip';
	expect(readFileSync(join(out, archive), 'utf8')).toBe(`package ${archive}`);
	expect(sums.find(([, name]) => name === archive)![0]).toBe(createHash('sha256').update(`package ${archive}`).digest('hex'));

	const notes = readFileSync(`${out}.md`, 'utf8');
	expect(notes).toStartWith('### Changed\n\n- **New.** In Rust.\n\n## Download\n');
	expect(notes).not.toContain('Old.');
	// The archives for macOS are for the updaters.
	for (const name of packages.filter(name => !name.endsWith('.zsync') && !/darwin.*\.zip$/.test(name))) {
		expect(notes).toContain(`(https://github.com/knoxchat/knoxcoder/releases/download/v3.0.0/${name})`);
	}
	expect(notes).toContain('| Linux | x64 | [deb](');
	expect(notes).toContain('[tar.gz](');
	expect(notes).toContain('| Windows, for all users | x64 | [system](');
	expect(notes.match(/^\| `KnoxCoder-/gm)).toHaveLength(21);
});

test('a release has every file of 2.3.6 under its name', async () => {
	const out = join(dir, 'v3.0.0');
	await prepare(out, [artifacts, mac], release);
	expect(namesOf2x).toHaveLength(24);
	expect(readdirSync(out)).toEqual(expect.arrayContaining(namesOf2x.map(name => name.replace('2.3.6', '3.0.0'))));
});

test('packages that do not belong together are refused, all at once', async () => {
	const linux = join(artifacts, 'knoxcoder-linux-x64-unsigned');
	rmSync(join(linux, 'KnoxCoder-3.0.0-linux-x64.rpm'));
	writeFileSync(join(mac, 'KnoxCoder-3.0.0-darwin-arm64.zip'), 'signed again');
	await write(join(artifacts, 'knoxcoder-win32-arm64-unsigned'), 'win32-arm64', 'package', { ...product, commit: 'def' });
	const out = join(dir, 'out');
	const problem = await prepare(out, [artifacts, mac], release).then(() => '', error => error.message as string);
	expect(problem).toContain('KnoxCoder-3.0.0-linux-x64.rpm is missing');
	expect(problem).toContain('latest-macos-arm64.json has the sum of another KnoxCoder-3.0.0-darwin-arm64.zip');
	expect(problem).toContain('latest-win32-arm64-user.json was built from def, not from abc');
	expect(existsSync(out)).toBe(false);
	expect(existsSync(`${out}.md`)).toBe(false);
});

test('without the signed app a release has no macOS package', async () => {
	const problem = await prepare(join(dir, 'out'), [artifacts], release).then(() => '', error => error.message as string);
	expect(problem).toContain('KnoxCoder-darwin-arm64.dmg is missing');
	const sums = await prepare(join(dir, 'out'), [artifacts], { ...release, without: ['darwin-arm64', 'win32-arm64'] });
	expect(sums.size).toBe(15);
	expect(readFileSync(join(dir, 'out.md'), 'utf8')).not.toContain('Apple Silicon');
	expect(prepare(join(dir, 'other'), [artifacts], { ...release, without: ['windows'] })).rejects.toThrow('the platforms are');
});

test('a package that is there twice is refused', async () => {
	await write(join(dir, 'older'), 'linux-x64', 'older');
	expect(prepare(join(dir, 'out'), [artifacts, mac, join(dir, 'older')], release)).rejects.toThrow('KnoxCoder-3.0.0-linux-x64.deb is there more than once');
});

test('the artifacts of the workflow are found by their names', () => {
	const workflow = readFileSync(join(import.meta.dir, '../../../.github/workflows/build-desktop.yml'), 'utf8');
	const names = [...workflow.matchAll(/actions\/upload-artifact@[^]*?\n {10}name: (\S+)/g)].map(([, name]) => name);
	expect(names.filter(name => name.startsWith(artifactPrefix)).map(name => name.split('-')[1])).toEqual(['linux', 'win32']);
	expect(workflow).toContain(`pattern: ${artifactPrefix}*\n`);
});

test('the changelog has to be finished', () => {
	expect(changes(changelog, '2.3.6')).toBe('- Old.');
	expect(() => changes(changelog, '3.0.1')).toThrow('no section');
	expect(() => changes(changelog.replace('2027-01-02', 'not released yet'), '3.0.0')).toThrow('needs the date');
});
