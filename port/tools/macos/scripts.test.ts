// The scripts for a Mac, with programs that only write down how they are called: GitHub has no Mac in this repository's workflows.
// TEST_BASH names another bash. macOS has 3.2, which knows less than the one of Linux.
import { afterAll, beforeEach, expect, test } from 'bun:test';
import { chmodSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';

const repo = join(import.meta.dir, '../../..');
const root = realpathSync(mkdtempSync(join(tmpdir(), 'knoxcoder-macos-')));
const programs = join(root, 'programs');
const tree = join(root, 'tree');
const calls = join(root, 'calls');
afterAll(() => rmSync(root, { recursive: true, force: true }));

function file(path: string, text = '', mode = 0o644) {
	mkdirSync(dirname(path), { recursive: true });
	writeFileSync(path, text);
	chmodSync(path, mode);
}
/** `text` runs after the call is written down. */
const program = (path: string, text = '') => file(path, `#!/bin/sh\necho "$(basename "$0")\${CARGO_PROFILE_RELEASE_LTO:+ [lto $CARGO_PROFILE_RELEASE_LTO]}\${IDENTITY:+ [identity $IDENTITY]}\${APP_ZIP:+ [zip]} $*" >> ${calls}\n${text}\n`, 0o755);

beforeEach(() => {
	rmSync(root, { recursive: true, force: true });
	for (const script of ['build_dmg.sh', 'port/product.json', ...['lib', 'setup', 'test', 'debug', 'check-upgrade'].map(name => `port/tools/macos/${name}.sh`)]) {
		cpSync(join(repo, script), join(tree, script));
	}
	for (const [name, text] of Object.entries({
		uname: 'case $1 in -m) echo arm64 ;; *) echo Darwin ;; esac',
		sysctl: 'case $2 in hw.memsize) echo ${MEMORY:-68719476736} ;; *) echo Apple M4 ;; esac',
		sw_vers: 'echo 26.1',
		xcodebuild: 'printf "Xcode 26.1\\nBuild version 17B55\\n"',
		xcrun: 'case "$*" in "metal --version") echo Apple metal version 32023 ;; esac',
		cargo: 'case "$*" in *broken*) printf "failures:\\n\\n---- a::b stdout ----\\nat %s/src/a.rs\\n\\ntest result: FAILED. 1 passed; 1 failed; 0 ignored;\\n" "$HOME"; exit 101 ;; test*) echo "test result: ok. 3 passed; 0 failed; 1 ignored;" ;; esac',
		rustc: 'echo rustc 1.100.0', rustup: 'echo rustup 1.29.0', cmake: 'echo cmake version 4.2', uvx: 'echo uvx 0.9', zig: 'echo 0.17.1', node: 'case $1 in -p) echo 24 ;; --version) echo v24.1.0 ;; esac',
		bun: 'case $1 in --version) echo 1.4.5 ;; -p) echo 3.0.0 ;; port/tools/build/build-exthost) mkdir -p out-exthost; echo > out-exthost/bootstrap-exthost.js ;; esac',
		git: 'case $1 in clone) for folder; do :; done; mkdir -p "$folder"; echo {} > "$folder/package.json" ;; rev-parse) echo abc1234 ;; --version) echo git version 2.50 ;; esac',
		npx: 'case "$*" in *install) mkdir -p node_modules/@vscode/ripgrep-universal/bin/darwin-arm64; cp "$(command -v uname)" node_modules/@vscode/ripgrep-universal/bin/darwin-arm64/rg ;; esac',
		hdiutil: '', ditto: '', lldb: '', curl: '', shasum: 'case "$*" in *" -c SHA256SUMS") exit ${SUMS:-0} ;; esac; echo "${SUM:-9cac0ca402f91f0b873188f38bf28df81aa2aa58a00874d1ab42a5d9a887312b}  $3"',
		// Of a published 2.x, of an update for it, and of this app.
		plutil: 'case "$2 $4" in "CFBundleIdentifier "*/old/*) echo com.knox.knoxcoder ;; "CFBundleIdentifier "*/new/*) echo ${NEW_ID:-com.knox.knoxcoder} ;; CFBundleIdentifier*) echo com.knoxcoder.knoxcoder ;; *) echo knoxcoder ;; esac',
		codesign: 'case "$*" in "-d -r- "*) echo Executable >&2; echo "# designated => identifier \\"com.knox.knoxcoder\\" and its team" ;; *" -R "*) exit ${REFUSED:-0} ;; esac',
	})) {
		program(join(programs, name), text);
	}
	for (const tool of ['build/fetch-ghostty-zig-packages', 'build/fetch-builtin-extensions', 'build/build-exthost', 'linux/smoke']) {
		program(join(tree, 'port/tools', tool));
	}
	program(join(tree, 'port/tools/macos/package-app'), 'for end in "" -from-2.x; do echo > native/target/KnoxCoder-3.0.0-darwin-arm64$end.zip; done; exit ${PACKAGED:-0}');
	file(join(tree, 'port/patches/src-a.patch'));
	for (const binary of ['debug', 'release']) {
		program(join(tree, 'native/target', binary, 'knoxcoder'), 'echo "data $KNOX_GLOBAL_DIR"');
	}
});

async function run(script: string, args: string[] = [], env: Record<string, string> = {}) {
	rmSync(calls, { force: true });
	const child = Bun.spawn([process.env.TEST_BASH ?? 'bash', script, ...args], {
		cwd: tree, stdout: 'pipe', stderr: 'pipe',
		env: { PATH: `${programs}:/usr/bin:/bin`, HOME: join(root, 'home'), TMPDIR: tmpdir(), ...env },
	});
	const [stdout, stderr, code] = await Promise.all([new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited]);
	return { code, output: stdout + stderr, calls: existsSync(calls) ? readFileSync(calls, 'utf8').trim().split('\n').map(call => call.trim()) : [] };
}
const setup = () => run('port/tools/macos/setup.sh');

test('setup prepares a checkout once', async () => {
	const first = await setup();
	expect(first.output).toContain('Ready.');
	expect(first.code).toBe(0);
	expect(first.calls).toEqual(expect.arrayContaining([`npx -y pnpm@12.26.0 install`, 'npx -y pnpm@12.26.0 run compile', 'node build/lib/electron.ts', 'bun port/tools/build/build-exthost']));
	const second = await setup();
	expect(second.code).toBe(0);
	expect(second.calls.filter(call => /^(npx|git clone)|build-exthost/.test(call))).toEqual([]);
});

test('setup says how to get what is missing and changes nothing', async () => {
	program(join(programs, 'bun'), 'echo 1.2.0');
	program(join(programs, 'xcodebuild'), 'echo Xcode 16.4');
	const { code, output } = await setup();
	expect(code).toBe(1);
	expect(output).toMatch(/MISSING {2}Bun 1\.4\.5 +curl .*bun-v1\.4\.5/);
	expect(output).toMatch(/MISSING {2}Xcode/);
	expect(output).toContain('2 missing');
	expect(existsSync(join(tree, 'upstream'))).toBe(false);
});

test('the other scripts want setup first, and a Mac', async () => {
	for (const script of ['port/tools/macos/test.sh', 'port/tools/macos/debug.sh']) {
		expect(await run(script)).toMatchObject({ code: 1, output: expect.stringContaining('Run port/tools/macos/setup.sh first') });
	}
	program(join(programs, 'uname'), 'echo Linux');
	expect(await run('build_dmg.sh')).toMatchObject({ code: 1, output: expect.stringContaining('must be run on macOS') });
});

test('the tests of all parts run, and a report without the home folder says what failed', async () => {
	await setup();
	const all = await run('port/tools/macos/test.sh');
	expect(all.calls.filter(call => call.startsWith('cargo '))).toEqual([
		'cargo test -p knox_* --locked --no-fail-fast --lib --bins --tests',
		'cargo test --workspace --exclude knox_* --locked --no-fail-fast --lib --bins --tests',
		'cargo clippy --workspace --all-targets --locked -- -D warnings',
	]);
	expect(all.code).toBe(0);
	expect(all.output).toContain('knox: ok, 3 passed, 0 failed, 1 ignored');
	const one = await run('port/tools/macos/test.sh', ['-p', 'app', 'broken', 'other test']);
	expect(one.calls).toContain('cargo test -p app --locked -- broken other test');
	expect(one.code).toBe(1);
	const report = readFileSync(join(tree, '.build/macos/report.txt'), 'utf8');
	expect(report).toContain('app: FAILED, 1 passed, 1 failed');
	expect(report).toContain('at ~/src/a.rs');
	expect(report).not.toContain(join(root, 'home'));
	expect((await run('port/tools/macos/test.sh', ['everything'])).code).toBe(2);
});

test('the packaged app is tested', async () => {
	await setup();
	expect((await run('port/tools/macos/test.sh', ['app'])).code).toBe(1);
	file(join(tree, 'native/target/KnoxCoder.app/Contents/Info.plist'));
	const { code, calls } = await run('port/tools/macos/test.sh', ['app']);
	expect([code, calls.at(-1)?.split(' ')[0]]).toEqual([0, 'smoke']);
});

test('a debug run has data of its own', async () => {
	await setup();
	const { code, output, calls } = await run('port/tools/macos/debug.sh', ['src']);
	const profile = join(tree, '.build/macos/profile');
	expect(code).toBe(0);
	expect(calls).toContain('cargo build -p app --locked');
	expect(calls.at(-1)).toBe(`knoxcoder --user-data-dir ${profile}/user-data --extensions-dir ${profile}/extensions ${tree}/src`);
	expect(output).toContain(`data ${profile}/knox`);
	expect((await run('port/tools/macos/debug.sh', ['--logs'])).output).toContain(`data ${profile}/knox`);
	expect((await run('port/tools/macos/debug.sh', ['--my-data', '--release'])).calls.slice(-2)).toEqual(['cargo [lto thin] build --release -p app --locked', 'knoxcoder']);
	expect((await run('port/tools/macos/debug.sh', ['--lldb', '--my-data'])).calls.at(-1)).toBe('lldb -- native/target/debug/knoxcoder');
});

test('the disk image is signed with .env.signing, or for tests without it', async () => {
	await setup();
	const packaged = (calls: string[]) => calls.filter(call => call.startsWith('package-app') || call.startsWith('cargo'));
	expect(await run('build_dmg.sh')).toMatchObject({ code: 1, output: expect.stringContaining('There is no .env.signing') });
	const own = await run('build_dmg.sh', ['--skip-sign'], { MEMORY: '17179869184' });
	expect(own.output).toContain('=== Build complete ===');
	expect([own.code, packaged(own.calls)]).toEqual([0, ['cargo [lto thin] [identity -] build --release -p app --locked', 'package-app [lto thin] [identity -]']]);
	file(join(tree, '.env.signing'), 'NOTARIZE=true\n');
	expect(packaged((await run('build_dmg.sh')).calls)).toEqual(['cargo build --release -p app --locked', 'package-app']);
	expect(packaged((await run('build_dmg.sh', ['--skip-build'])).calls)).toEqual(['package-app']);
	expect(packaged((await run('build_dmg.sh', ['--dmg-only'])).calls)).toEqual(['package-app [zip]']);
	expect((await run('build_dmg.sh', ['--skip-build'], { PACKAGED: '3' })).code).toBe(0);
	expect((await run('build_dmg.sh', ['--skip-build'], { PACKAGED: '1' })).code).toBe(1);
	expect(await run('build_dmg.sh', ['--skip-build'], { SUMS: '1' })).toMatchObject({ code: 1, output: expect.stringContaining('SHA256SUMS does not fit the packages beside it') });
	expect((await run('build_dmg.sh', ['--app-zip', 'none.zip'])).code).toBe(2);
});

test('a signed build is refused when an installed 2.x would refuse it', async () => {
	await setup();
	const check = (calls: string[]) => calls.filter(call => call.startsWith('codesign') && call.includes(' -R '));
	const signed = { IDENTITY: 'Developer ID Application: Test' };
	expect(check((await run('build_dmg.sh', ['--skip-build', '--skip-sign'])).calls)).toEqual([]);
	expect(check((await run('build_dmg.sh', ['--skip-build'], { ...signed, PRERELEASE: '1' })).calls)).toEqual([]);

	expect(await run('build_dmg.sh', ['--skip-build'], { ...signed, SUM: 'another' })).toMatchObject({ code: 1, output: expect.stringContaining('not the published KnoxCoder 2.3.6') });
	const good = await run('build_dmg.sh', ['--skip-build'], signed);
	expect(good.output).toContain('KnoxCoder 2.3.6 accepts KnoxCoder-3.0.0-darwin-arm64-from-2.x.zip.');
	expect([good.code, good.calls.filter(call => call.startsWith('curl')).length]).toEqual([0, 1]);
	expect(check(good.calls)).toEqual([expect.stringContaining('-R =identifier "com.knox.knoxcoder" and its team ')]);

	const again = await run('build_dmg.sh', ['--skip-build'], { ...signed, REFUSED: '3' });
	expect(again).toMatchObject({ code: 1, output: expect.stringContaining('not signed by the team that signed 2.3.6') });
	expect(again.calls.filter(call => call.startsWith('curl'))).toEqual([]);
	expect(await run('build_dmg.sh', ['--skip-build'], { ...signed, NEW_ID: 'com.knoxcoder.knoxcoder' })).toMatchObject({ code: 1, output: expect.stringContaining('its bundle id is not com.knox.knoxcoder') });
});
