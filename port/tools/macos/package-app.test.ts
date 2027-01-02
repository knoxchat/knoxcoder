// package-app signs an app that is packaged already (APP_ZIP), with stand-ins for the programs of macOS that do just enough with plain
// files: GitHub has no Mac in this repository's workflows. What the real codesign says is for build_dmg.sh and check-upgrade.sh.
import { afterAll, expect, test } from 'bun:test';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, dirname, join } from 'node:path';

const product = JSON.parse(readFileSync(join(import.meta.dir, '../../product.json'), 'utf8'));
const root = realpathSync(mkdtempSync(join(tmpdir(), 'package-app-')));
afterAll(() => rmSync(root, { recursive: true, force: true }));
const target = join(root, 'native/target');
const calls = join(root, 'calls');

const write = (path: string, text: string, mode = 0o644) => {
	mkdirSync(dirname(path), { recursive: true });
	writeFileSync(path, text);
	chmodSync(path, mode);
};
// An archive is a tar here, Info.plist is the id alone, and a signature is the id that it was made for.
const last = 'for last; do :; done';
for (const [name, text] of Object.entries({
	ditto: `${last}; case "$*" in "-x -k "*) mkdir -p "$last"; tar -xf "$3" -C "$last" ;; "-c -k "*) for source; do [ "$source" = "$last" ] || app=$source; done; tar -cf "$last" -C "$(dirname "$app")" "$(basename "$app")" ;; *) cp -R "$1" "$2" ;; esac`,
	zipinfo: 'tar -tf "$2"',
	plutil: `${last}; case "$*" in "-replace CFBundleIdentifier -string "*) printf %s "$4" > "$last" ;; *) exit 1 ;; esac`,
	codesign: `${last}
case "$*" in
  *--verify*" -R "*) [ "$5" = "=identifier \\"$(cat "$last/Contents/signature")\\"" ] || exit 1 ;;
  *--verify*) [ "$(cat "$last/Contents/signature")" = "$(cat "$last/Contents/Info.plist")" ] ;;
  *--sign*.app) [ -f "$(dirname "$last")/../knoxcoder.entitlements" ] || [ -f "$(dirname "$last")/knoxcoder.entitlements" ] || exit 1; cp "$last/Contents/Info.plist" "$last/Contents/signature" ;;
esac`,
	xcrun: `${last}; case "$*" in "stapler staple "*.app) echo "ticket for $(cat "$last/Contents/signature")" > "$last/Contents/CodeResources" ;; esac`,
	uvx: `${last}; echo image > "$last"`,
	security: 'echo "1) Developer ID Application: Test"',
	spctl: 'echo assessments enabled',
	lipo: '',
})) {
	write(join(root, 'programs', name), `#!/bin/sh\necho "${name} $*" >> ${calls}\n${text}\n`, 0o755);
}
write(join(root, 'darwin.ts'), "Object.defineProperty(process, 'platform', { value: 'darwin' });\n");

async function packageApp(quality: 'stable' | 'insider') {
	rmSync(join(root, 'native'), { recursive: true, force: true });
	rmSync(calls, { force: true });
	const contents = join(root, 'input/KnoxCoder.app/Contents');
	write(join(contents, 'Info.plist'), product.darwinBundleIdentifier);
	write(join(contents, 'MacOS/knoxcoder'), 'binary');
	write(join(contents, 'Resources/app/product.json'), JSON.stringify({ ...product, version: quality === 'stable' ? '1.151.0' : '1.151.0-insider', quality, commit: 'abc', date: '2026-12-31T10:00:00.000Z' }));
	expect(Bun.spawnSync(['tar', '-cf', join(root, 'app.zip'), '-C', join(root, 'input'), 'KnoxCoder.app']).exitCode).toBe(0);
	// Of an earlier build: no other file of it may stay beside the new ones.
	write(join(target, 'KnoxCoder-darwin-arm64.dmg'), 'old');
	write(join(target, 'SHA256SUMS'), 'old');
	const child = Bun.spawn([process.execPath, '--preload', join(root, 'darwin.ts'), join(import.meta.dir, 'package-app')], {
		cwd: root, stdout: 'pipe', stderr: 'pipe',
		env: { PATH: [join(root, 'programs'), dirname(process.execPath), '/usr/bin', '/bin'].join(delimiter), HOME: root, IDENTITY: 'Developer ID Application: Test', NOTARIZE: '1', DMG: '1', ARCH: 'arm64', APP_ZIP: join(root, 'app.zip') },
	});
	const [stdout, stderr, code] = await Promise.all([new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited]);
	expect(code, stdout + stderr).toBe(0);
	return readdirSync(target).sort();
}

/** What the archive holds at `path` of the app. */
const inZip = (name: string, path: string) => Bun.spawnSync(['tar', '-xOf', join(target, name), `KnoxCoder.app/Contents/${path}`]).stdout.toString().trim();
/** The files that SHA256SUMS names, each with the sum of the file as it is at the end. */
function sums() {
	const lines = readFileSync(join(target, 'SHA256SUMS'), 'utf8').trimEnd().split('\n').map(line => line.split('  '));
	lines.forEach(([sum, name]) => expect(new Bun.CryptoHasher('sha256').update(readFileSync(join(target, name))).digest('hex')).toBe(sum));
	return lines.map(([, name]) => name);
}
const feed = (name: string) => JSON.parse(readFileSync(join(target, name), 'utf8'));

test('a release gets a second app, with the bundle id of 2.x, which only the feed of 2.x names', async () => {
	const name = `KnoxCoder-${product.knoxcoderVersion}-darwin-arm64`;
	expect(await packageApp('stable')).toEqual([`${name}-from-2.x.zip`, `${name}.zip`, 'KnoxCoder-darwin-arm64.dmg', 'KnoxCoder.app', 'SHA256SUMS', 'latest-darwin-arm64.json', 'latest-macos-arm64-prerelease.json', 'latest-macos-arm64.json'].sort());
	expect(sums()).toEqual([`${name}-from-2.x.zip`, `${name}.zip`, 'KnoxCoder-darwin-arm64.dmg']);
	expect(readFileSync(join(target, 'KnoxCoder-darwin-arm64.dmg'), 'utf8')).toBe('image\n');
	for (const [zip, id, entry] of [[`${name}.zip`, 'com.knoxcoder.knoxcoder', 'latest-macos-arm64.json'], [`${name}-from-2.x.zip`, 'com.knox.knoxcoder', 'latest-darwin-arm64.json']]) {
		expect(inZip(zip, 'Info.plist')).toBe(id);
		expect(inZip(zip, 'signature')).toBe(id);
		expect(inZip(zip, 'CodeResources')).toBe(`ticket for ${id}`);
		expect(inZip(zip, 'MacOS/knoxcoder')).toBe('binary');
		expect(feed(entry).url).toBe(`https://github.com/knoxchat/knoxcoder/releases/download/v${product.knoxcoderVersion}/${zip}`);
	}
	expect(readFileSync(calls, 'utf8').split('\n').filter(call => call.includes('notarytool submit'))).toHaveLength(3);
	expect(existsSync(join(target, 'knoxcoder.entitlements'))).toBe(false);
});

test('a pre-release has no update for 2.x, which looks for none', async () => {
	expect((await packageApp('insider')).filter(name => /from-2|latest/.test(name))).toEqual(['latest-macos-arm64-prerelease.json']);
	expect(sums()).toEqual([expect.stringContaining('-insider-darwin-arm64.zip'), 'KnoxCoder-darwin-arm64.dmg']);
});
