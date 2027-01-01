// draft-release.ts with a stand-in for `gh`, which keeps the one release in a folder: release.json and assets/.
import { afterEach, beforeEach, expect, test } from 'bun:test';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, dirname, join } from 'node:path';
import { writeFeedEntries } from '../package/app-files.ts';
import { expected, image } from './prepare-release.ts';

const product = JSON.parse(readFileSync(join(import.meta.dir, '../../product.json'), 'utf8'));
const version: string = product.knoxcoderVersion;

const fakeGh = `#!${process.execPath}
const { cpSync, existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } = require('node:fs');
const { basename, join } = require('node:path');
const [topic, command, tag, ...args] = process.argv.slice(2);
if (topic === 'api') {
	if (command !== 'repos/knoxchat/knoxcoder/commits/refs/tags/v${version}') { console.error('another request'); process.exit(1); }
	if (!process.env.TAGGED) { console.error('gh: No commit found for SHA: refs/tags/v${version} (HTTP 422)'); process.exit(1); }
	console.log(process.env.TAGGED);
	process.exit();
}
const store = process.env.FAKE_GH, file = join(store, 'release.json'), assets = join(store, 'assets');
const value = name => args.includes(name) ? args[args.indexOf(name) + 1] : undefined;
if (value('--repo') !== 'knoxchat/knoxcoder') { console.error('another repository'); process.exit(1); }
if (command !== 'create' && !existsSync(file)) { console.error('release not found'); process.exit(1); }
const upload = () => { mkdirSync(assets, { recursive: true }); for (const path of args.filter(arg => arg.startsWith(process.env.OUT + '/'))) cpSync(path, join(assets, basename(path))); };
const about = () => writeFileSync(file, JSON.stringify({ isDraft: args.includes('--draft'), targetCommitish: process.env.TAGGED ? 'main' : value('--target'), url: 'https://github.com/draft/' + tag, title: value('--title'), notes: readFileSync(value('--notes-file'), 'utf8') }));
if (command === 'view') console.log(JSON.stringify({ ...JSON.parse(readFileSync(file, 'utf8')), assets: readdirSync(assets).map(name => ({ name })) }));
if (command === 'create') { if (existsSync(file)) process.exit(1); about(); upload(); }
if (command === 'edit') about();
if (command === 'upload') { if (!args.includes('--clobber')) process.exit(1); upload(); }
if (command === 'download') cpSync(join(assets, value('--pattern')), join(value('--dir'), value('--pattern')));
`;

let dir: string;
beforeEach(() => {
	dir = mkdtempSync(join(tmpdir(), 'draft-test-'));
	for (const [name, text] of [['gh', fakeGh], ['xcrun', '#!/bin/sh\nexit 0\n']]) {
		mkdirSync(join(dir, 'programs'), { recursive: true });
		writeFileSync(join(dir, 'programs', name), text);
		chmodSync(join(dir, 'programs', name), 0o755);
	}
	mkdirSync(join(dir, 'gh'));
});
afterEach(() => rmSync(dir, { recursive: true, force: true }));

/** One build's packages for `platforms`, as artifacts of the workflow or, for the Mac, as native/target. */
async function build(name: string, commit: string, platforms: string[]) {
	for (const platform of platforms) {
		const folder = join(dir, name, platform.startsWith('darwin') ? '' : `knoxcoder-${platform}`);
		mkdirSync(folder, { recursive: true });
		const { packages, feeds } = expected(version, platform);
		packages.forEach(file => writeFileSync(join(folder, file), `${name} ${file}`));
		for (const [target, file] of Object.entries(feeds)) {
			await writeFeedEntries(join(folder, file), { ...product, version: '1.151.0', quality: 'stable', commit, date: '2026-12-31T10:00:00.000Z' }, target);
		}
	}
	return name;
}

let runs = 0;
async function draft(name: string, commit: string, tagged = '') {
	const out = join(dir, `out${runs++}`);
	const child = Bun.spawn([process.execPath, join(import.meta.dir, 'draft-release.ts'), out, join(dir, name)], {
		stdout: 'pipe', stderr: 'pipe',
		env: { ...process.env, PATH: [join(dir, 'programs'), dirname(process.execPath), process.env.PATH].join(delimiter), COMMIT: commit, TAGGED: tagged, OUT: out, FAKE_GH: join(dir, 'gh'), GITHUB_STEP_SUMMARY: join(dir, 'summary') },
	});
	const [stdout, stderr, code] = await Promise.all([new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited]);
	return { code, output: stdout + stderr };
}
const release = () => JSON.parse(readFileSync(join(dir, 'gh/release.json'), 'utf8'));
const assets = () => readdirSync(join(dir, 'gh/assets')).sort();
/** The files in the draft's SHA256SUMS, after the check that its readers make: one sum and one name per line, as in 2.x. */
function sums() {
	const cwd = join(dir, 'gh/assets');
	const check = Bun.spawnSync([...process.platform === 'darwin' ? ['shasum', '-a', '256'] : ['sha256sum'], '-c', 'SHA256SUMS'], { cwd });
	expect(check.exitCode, check.stderr.toString()).toBe(0);
	return readFileSync(join(cwd, 'SHA256SUMS'), 'utf8').trim().split('\n').map(line => line.split('  ')[1]);
}
const packages = (...platforms: string[]) => platforms.flatMap(platform => expected(version, platform).packages).sort();

const x64 = ['linux-x64', 'win32-x64'];

test('the workflow makes the draft, and the Mac adds its app', async () => {
	const first = await draft(await build('artifacts', 'abc', x64), 'abc');
	expect(first.output).toContain('The macOS app is missing. On a Mac, in a checkout of abc');
	expect(first.output).toContain('There is no package for linux-arm64');
	expect(readFileSync(join(dir, 'summary'), 'utf8')).toContain(`- The draft of KnoxCoder ${version} has 9 packages: https://github.com/draft/v${version}`);
	expect(first.code).toBe(0);
	expect(release()).toMatchObject({ isDraft: true, targetCommitish: 'abc', title: `KnoxCoder ${version}` });
	expect(assets()).toEqual([...packages(...x64), 'SHA256SUMS', 'latest-linux-x64.json', ...['archive', 'system', 'user'].map(target => `latest-win32-x64-${target}.json`)]);
	expect(release().notes).not.toContain('notarized');

	const second = await draft(await build('mac', 'abc', ['darwin-arm64']), 'abc');
	expect(second.code).toBe(0);
	expect(second.output).not.toContain('macOS app is missing');
	expect(assets()).toEqual(expect.arrayContaining([image, 'latest-darwin-arm64.json', 'latest-macos-arm64.json', 'latest-linux-x64.json']));
	expect(sums()).toEqual(packages('darwin-arm64', ...x64));
	for (const text of [image, `KnoxCoder-${version}-linux-x64.deb`, 'signed and notarized']) {
		expect(release().notes).toContain(text);
	}
	expect(release().isDraft).toBe(true);
});

test('the Mac can be first', async () => {
	expect((await draft(await build('mac', 'abc', ['darwin-arm64']), 'abc')).code).toBe(0);
	expect((await draft(await build('artifacts', 'abc', x64), 'abc')).code).toBe(0);
	expect(sums()).toEqual(packages('darwin-arm64', ...x64));
});

test('a tag that is there already belongs to the packages', async () => {
	expect((await draft(await build('artifacts', 'abc', x64), 'abc', 'abc')).code).toBe(0);
	expect(release().targetCommitish).toBe('main');
	expect((await draft(await build('mac', 'abc', ['darwin-arm64']), 'abc', 'abc')).code).toBe(0);
	expect(sums()).toEqual(packages('darwin-arm64', ...x64));

	const later = await draft(await build('later', 'def', x64), 'def', 'abc');
	expect(later.output).toContain(`v${version} is the tag of abc, these packages are of def. Build them from the tag`);
	expect(later.code).not.toBe(0);
	expect(sums()).toEqual(packages('darwin-arm64', ...x64));
});

test('a published release is never changed', async () => {
	await draft(await build('artifacts', 'abc', x64), 'abc');
	writeFileSync(join(dir, 'gh/release.json'), JSON.stringify({ ...release(), isDraft: false }));
	const again = await draft(await build('mac', 'abc', ['darwin-arm64']), 'abc');
	expect(again.output).toContain('is published already');
	expect(again.code).not.toBe(0);
	expect(assets()).not.toContain(image);
});

test('an app of another commit does not get into the draft, and a new build replaces the old one', async () => {
	await draft(await build('artifacts', 'abc', x64), 'abc');
	const other = await draft(await build('mac', 'def', ['darwin-arm64']), 'def');
	expect(other.output).toContain(`The draft of v${version} was built from abc, this app from def.`);
	expect(assets()).not.toContain(image);

	await draft(await build('mac', 'abc', ['darwin-arm64']), 'abc');
	const rebuilt = await draft(await build('later', 'def', x64), 'def');
	expect(rebuilt.code).toBe(0);
	expect(release().targetCommitish).toBe('def');
	expect(sums()).toEqual(packages(...x64));
	expect(rebuilt.output).toContain(`Delete these files of an earlier build from the draft, or replace them: `);
	expect(rebuilt.output).toContain(image);
});

test('a platform that lacks a package stops everything', async () => {
	await build('artifacts', 'abc', x64);
	rmSync(join(dir, 'artifacts/knoxcoder-linux-x64', `KnoxCoder-${version}-linux-x64.rpm`));
	const incomplete = await draft('artifacts', 'abc');
	expect(incomplete.output).toContain(`KnoxCoder-${version}-linux-x64.rpm is missing`);
	expect(existsSync(join(dir, 'gh/release.json'))).toBe(false);
	mkdirSync(join(dir, 'empty'));
	expect((await draft('empty', 'abc')).output).toContain('There is no package of');
});
