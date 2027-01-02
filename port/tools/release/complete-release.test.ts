// complete-release.ts with a stand-in for `gh`, which keeps the published release in a folder: notes.md and assets/.
import { afterEach, beforeEach, expect, test } from 'bun:test';
import { chmodSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, dirname, join } from 'node:path';
import { writeFeedEntries } from '../package/app-files.ts';
import { expected, image, platforms, prepare } from './prepare-release.ts';

const fakeGh = `#!${process.execPath}
const { appendFileSync, cpSync, readdirSync, readFileSync } = require('node:fs');
const { createHash } = require('node:crypto');
const { basename, join } = require('node:path');
const [topic, command, tag, ...args] = process.argv.slice(2);
const store = process.env.FAKE_GH, assets = join(store, 'assets'), notes = join(store, 'notes.md');
const value = name => args[args.indexOf(name) + 1];
if (topic === 'api') {
	if (command === 'repos/knoxchat/knoxcoder/commits/refs/tags/v3.0.1') console.log('abc');
	else if (command === 'repos/knoxchat/knoxcoder/releases/tags/v3.0.1') console.log(JSON.stringify({ draft: !!process.env.DRAFT, html_url: 'https://github.com/release', body: readFileSync(notes, 'utf8'),
		assets: readdirSync(assets).map(name => ({ name, digest: 'sha256:' + createHash('sha256').update(readFileSync(join(assets, name))).digest('hex') })) }));
	else { console.error('another request'); process.exit(1); }
	process.exit();
}
if (tag !== 'v3.0.1' || value('--repo') !== 'knoxchat/knoxcoder') { console.error('another release'); process.exit(1); }
if (command === 'download') {
	const patterns = args.filter((_, index) => args[index - 1] === '--pattern').map(pattern => new Bun.Glob(pattern));
	for (const name of readdirSync(assets).filter(name => patterns.some(pattern => pattern.match(name)))) cpSync(join(assets, name), join(value('--dir'), name));
} else {
	appendFileSync(join(store, 'changes'), command + '\\n');
	if (command === 'upload' && args.includes('--clobber')) for (const path of args.slice(args.indexOf('--clobber') + 1)) cpSync(path, join(assets, basename(path)));
	else if (command === 'edit' && args.length === 4) cpSync(value('--notes-file'), notes);
	else process.exit(1);
}
`;
const changelog = '## [3.0.1] - 2027-02-01\n\n### Fixed\n\n- **This.** And that.\n';
const macs = [image, 'KnoxCoder-3.0.1-darwin-arm64.zip', 'KnoxCoder-3.0.1-darwin-arm64-from-2.x.zip'];

let dir: string;
let store: string;
let assets: string;
/** The release as the workflow drafts it, with the packages of the Mac uploaded by hand: what they have in native/target. */
beforeEach(async () => {
	dir = mkdtempSync(join(tmpdir(), 'complete-test-'));
	[store, assets] = [join(dir, 'gh'), join(dir, 'gh/assets')];
	mkdirSync(join(dir, 'programs'));
	writeFileSync(join(dir, 'programs/gh'), fakeGh);
	chmodSync(join(dir, 'programs/gh'), 0o755);
	const [built, mac] = [join(dir, 'built'), join(dir, 'mac')];
	for (const platform of platforms) {
		const folder = platform === 'darwin-arm64' ? mac : built;
		mkdirSync(folder, { recursive: true });
		const { packages, feeds } = expected('3.0.1', platform);
		packages.forEach(name => writeFileSync(join(folder, name), `package ${name}`));
		for (const [target, file] of Object.entries(feeds)) {
			await writeFeedEntries(join(folder, file), { version: '1.151.0', knoxcoderVersion: '3.0.1', quality: 'stable', commit: 'abc', date: '2027-02-01T10:00:00.000Z', updateUrl: 'https://github.com/knoxchat/knoxcoder/releases' }, target);
		}
	}
	mkdirSync(store);
	await prepare(assets, [built], { version: '3.0.1', commit: 'abc', without: ['darwin-arm64'], changelog });
	writeFileSync(join(store, 'notes.md'), readFileSync(`${assets}.md`));
	rmSync(join(assets, 'pre-release'), { recursive: true });
	for (const name of readdirSync(mac).filter(name => !name.endsWith('-prerelease.json'))) {
		writeFileSync(join(assets, name), readFileSync(join(mac, name)));
	}
});
afterEach(() => rmSync(dir, { recursive: true, force: true }));

async function complete(tag = 'v3.0.1', env: Record<string, string> = {}) {
	rmSync(join(store, 'changes'), { force: true });
	const child = Bun.spawn([process.execPath, join(import.meta.dir, 'complete-release.ts'), tag], {
		stdout: 'pipe', stderr: 'pipe',
		env: { ...process.env, PATH: [join(dir, 'programs'), dirname(process.execPath), process.env.PATH].join(delimiter), FAKE_GH: store, GITHUB_STEP_SUMMARY: join(dir, 'summary'), ...env },
	});
	const [stdout, stderr, code] = await Promise.all([new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited]);
	return { code, output: stdout + stderr, changes: readdirSync(store).includes('changes') ? readFileSync(join(store, 'changes'), 'utf8').trim().split('\n') : [] };
}
const read = (name: string) => readFileSync(join(assets, name), 'utf8');
const notes = () => readFileSync(join(store, 'notes.md'), 'utf8');
/** The files that SHA256SUMS names, after the check that people make with it. */
function listed() {
	const check = Bun.spawnSync([...process.platform === 'darwin' ? ['shasum', '-a', '256'] : ['sha256sum'], '-c', 'SHA256SUMS'], { cwd: assets });
	expect(check.exitCode, check.stderr.toString()).toBe(0);
	return read('SHA256SUMS').trimEnd().split('\n').map(line => line.split('  ')[1]);
}
const packages = () => readdirSync(assets).filter(name => name.startsWith('KnoxCoder-')).sort();

test('an app for macOS that was uploaded by hand gets into the sums and the notes', async () => {
	expect(listed()).not.toContain(image);
	const { code, output, changes } = await complete();
	expect(output).toContain('https://github.com/release has 21 packages, all in SHA256SUMS.');
	expect([code, changes]).toEqual([0, ['upload', 'edit']]);
	expect(listed()).toEqual(packages());
	expect(listed()).toEqual(expect.arrayContaining(macs));
	expect(notes()).toStartWith('### Fixed\n\n- **This.** And that.\n\n## Download\n');
	expect(notes()).toContain(`| macOS 13 or later | Apple Silicon | [dmg](https://github.com/knoxchat/knoxcoder/releases/download/v3.0.1/${image}) |`);
	expect(notes().match(/^\| `KnoxCoder-/gm)).toHaveLength(21);
	expect(notes()).not.toContain('notarized');
	expect(readFileSync(join(dir, 'summary'), 'utf8')).toContain('- SHA256SUMS is complete now\n');

	const again = await complete();
	expect(again).toMatchObject({ code: 0, changes: [], output: expect.stringContaining('Nothing had to be added.') });
});

test('the sums of the Mac alone, uploaded in place of the whole list, are completed', async () => {
	writeFileSync(join(assets, 'SHA256SUMS'), macs.map(name => `${new Bun.CryptoHasher('sha256').update(read(name)).digest('hex')}  ${name}\n`).join(''));
	expect((await complete()).code).toBe(0);
	expect(listed()).toEqual(packages());
	rmSync(join(assets, 'SHA256SUMS'));
	expect((await complete()).code).toBe(0);
	expect(listed()).toEqual(packages());
});

test('the feed entry of this app is made from the one of 2.x', async () => {
	const entry = read('latest-macos-arm64.json');
	rmSync(join(assets, 'latest-macos-arm64.json'));
	expect((await complete()).code).toBe(0);
	expect(read('latest-macos-arm64.json')).toBe(entry);
});

test('what a person wrote into the notes stays', async () => {
	writeFileSync(join(store, 'notes.md'), `Hello.\r\n\r\n${notes().replace('compare the sum of the file first.', '$& The macOS app is signed and notarized.').replaceAll('\n', '\r\n')}\r\nThanks to all.\r\n`);
	expect((await complete()).code).toBe(0);
	expect(notes()).toStartWith('Hello.\n\n### Fixed');
	expect(notes()).toEndWith('</details>\n\nThanks to all.\n');
	expect(notes()).toContain('The macOS app is signed and notarized.');
	expect(notes().match(/## Download/g)).toHaveLength(1);
	expect((await complete()).changes).toEqual([]);
	writeFileSync(join(store, 'notes.md'), 'Only this.');
	expect((await complete()).code).toBe(0);
	expect(notes()).toStartWith('Only this.\n\n## Download\n');
});

test('what is missing or of another build fails, and the sums are complete nevertheless', async () => {
	for (const name of [image, 'latest-darwin-arm64.json', 'latest-macos-arm64.json', 'latest-linux-x64.json']) {
		rmSync(join(assets, name));
	}
	writeFileSync(join(assets, 'latest-win32-x64-user.json'), read('latest-win32-x64-user.json').replace('"abc"', '"def"'));
	const { code, output } = await complete();
	expect(code).toBe(1);
	for (const text of [`${image} is missing`, 'latest-macos-arm64.json is missing', 'latest-darwin-arm64.json is missing', 'latest-linux-x64.json is missing', 'latest-win32-x64-user.json was built from def, not from abc', '::error::v3.0.1 is not complete']) {
		expect(output).toContain(text);
	}
	expect(listed()).toEqual(packages());
});

test('a package that is not the one of SHA256SUMS changes nothing', async () => {
	writeFileSync(join(assets, 'KnoxCoder-3.0.1-linux-x64.deb'), 'another');
	expect(await complete()).toMatchObject({ code: 1, changes: [], output: expect.stringContaining('SHA256SUMS lists other files than the release has: KnoxCoder-3.0.1-linux-x64.deb.') });
});

test('only a published release of 3 or later is completed', async () => {
	for (const tag of ['', 'v2.3.6', '3.0.1', 'v3.1.0-insider', 'pre-release']) {
		expect(await complete(tag)).toMatchObject({ code: 1, changes: [], output: expect.stringContaining('is not the tag of a release') });
	}
	expect(await complete('v3.0.1', { DRAFT: '1' })).toMatchObject({ code: 1, changes: [], output: expect.stringContaining('is a draft') });
});
