import { afterEach, expect, setDefaultTimeout, test } from 'bun:test';
import { mkdtempSync, readFileSync, rmSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fakeFolder, fakeVscodeSrc, stable } from './fixture.ts';

// port/tools/linux/deb runs dpkg-deb and dpkg-shlibdeps (dpkg-dev), which macOS lacks.
const skip = !Bun.which('dpkg-deb') || !Bun.which('dpkg-shlibdeps');
const debArch = process.arch === 'arm64' ? 'arm64' : 'amd64';
// The first package on a cold ubuntu-24.04 runner took over bun's 5 s default.
setDefaultTimeout(30_000);

const dirs: string[] = [];
afterEach(() => {
	for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

// `umask` runs the script under that umask, as a hardened shell or CI image may set it.
function build(product: Record<string, unknown> | null = stable, umask?: string) {
	const dir = mkdtempSync(join(tmpdir(), 'deb-test-'));
	dirs.push(dir);
	const src = join(dir, 'vscode');
	const folder = join(dir, 'KnoxCoder-linux-x64');
	fakeVscodeSrc(src);
	fakeFolder(folder, product);
	const deb = join(dir, 'out.deb');
	const command = [join(import.meta.dir, 'deb'), folder, deb];
	const result = Bun.spawnSync(umask ? ['sh', '-c', `umask ${umask} && exec "$@"`, 'sh', ...command] : command, { env: { ...process.env, VSCODE_SRC: src } });
	const extracted = join(dir, 'extracted');
	if (result.exitCode === 0) {
		Bun.spawnSync(['dpkg-deb', '-R', deb, extracted]);
	}
	return {
		code: result.exitCode,
		stderr: result.stderr.toString(),
		control: result.exitCode === 0 ? Bun.spawnSync(['dpkg-deb', '-f', deb]).stdout.toString() : '',
		listing: result.exitCode === 0 ? Bun.spawnSync(['dpkg-deb', '-c', deb]).stdout.toString() : '',
		read: (path: string) => readFileSync(join(extracted, path), 'utf8'),
		mode: (path: string) => statSync(join(extracted, path)).mode & 0o777,
	};
}

function field(control: string, name: string) {
	return control.match(new RegExp(`^${name}: (.*)$`, 'm'))?.[1];
}

test.skipIf(skip)('the control file names the package, its version, arch and dependencies, without Microsoft', () => {
	const { code, control } = build();
	expect(code).toBe(0);
	expect(field(control, 'Package')).toBe('knoxcoder');
	expect(field(control, 'Version')).toMatch(/^3\.0\.0-\d+$/);
	expect(field(control, 'Architecture')).toBe(debArch);
	const depends = field(control, 'Depends')!.split(', ');
	expect(depends.some(dependency => dependency.startsWith('libc6'))).toBe(true);
	expect(depends).toContain('ca-certificates');
	expect(depends).toContain('curl');
	expect(depends).toContain('xdg-utils (>= 1.0.2)');
	expect(field(control, 'Recommends')).toBe('libvulkan1');
	expect(Number(field(control, 'Installed-Size'))).toBeGreaterThan(0);
	expect(control).not.toMatch(/microsoft|visual-studio/i);
});

test.skipIf(skip)('an insider build sorts before the stable build of the same version', () => {
	const { code, control } = build({ ...stable, version: '1.151.0-insider', quality: 'insider' });
	expect(code).toBe(0);
	const version = field(control, 'Version')!;
	expect(version).toMatch(/^3\.0\.0~insider-\d+$/);
	const older = Bun.spawnSync(['dpkg', '--compare-versions', version, 'lt', version.replace('~insider', '')]);
	expect(older.exitCode).toBe(0);
});

test.skipIf(skip)('the files sit where VS Code\'s package puts them, owned by root', () => {
	const { code, listing, read } = build();
	expect(code).toBe(0);
	for (const path of [
		'./usr/share/knoxcoder/knoxcoder',
		'./usr/share/knoxcoder/bin/knoxcoder',
		'./usr/share/knoxcoder/resources/app/product.json',
		'./usr/share/applications/knoxcoder.desktop',
		'./usr/share/applications/knoxcoder.UrlHandler.desktop',
		'./usr/share/appdata/knoxcoder.appdata.xml',
		'./usr/share/mime/packages/knoxcoder-workspace.xml',
		'./usr/share/pixmaps/knoxcoder.png',
		'./usr/share/bash-completion/completions/knoxcoder',
		'./usr/share/zsh/vendor-completions/_knoxcoder',
	]) {
		expect(listing).toContain(` ${path}\n`);
	}
	for (const line of listing.trim().split('\n')) {
		expect(line.split(/\s+/)[1]).toBe('root/root');
	}
	expect(read('usr/share/applications/knoxcoder.desktop')).toContain('Exec=/usr/share/knoxcoder/knoxcoder %F\n');
	expect(read('usr/share/applications/knoxcoder.desktop')).toContain('StartupWMClass=knoxcoder\n');
	expect(read('usr/share/applications/knoxcoder.desktop')).toContain('MimeType=inode/directory;application/x-knoxcoder-workspace;\n');
	expect(read('usr/share/applications/knoxcoder.UrlHandler.desktop')).toContain('Exec=/usr/share/knoxcoder/knoxcoder --open-url %U\n');
	expect(read('usr/share/applications/knoxcoder.UrlHandler.desktop')).toContain('MimeType=x-scheme-handler/knoxcoder;\n');
	expect(read('usr/share/bash-completion/completions/knoxcoder')).toBe('complete -F _knoxcoder knoxcoder\n');
	expect(read('usr/share/appdata/knoxcoder.appdata.xml')).toContain('<id>knoxcoder.desktop</id>');
});

test.skipIf(skip)('the maintainer scripts link the command and add no apt repository', () => {
	const { code, read, mode } = build();
	expect(code).toBe(0);
	expect(read('DEBIAN/postinst')).toContain('ln -s /usr/share/knoxcoder/bin/knoxcoder /usr/bin/knoxcoder\n');
	expect(read('DEBIAN/postrm')).toContain('rm -f /usr/bin/knoxcoder\n');
	expect(read('DEBIAN/prerm')).toContain('update-alternatives --remove editor /usr/bin/knoxcoder');
	for (const script of ['postinst', 'postrm', 'prerm']) {
		const text = read(`DEBIAN/${script}`);
		expect(text).not.toContain('@@');
		const commands = text.split('\n').filter(line => !line.trimStart().startsWith('#')).join('\n');
		expect(commands).not.toMatch(/microsoft|vscode\.sources|copilot|apt-config|debconf/i);
		expect(mode(`DEBIAN/${script}`)).toBe(0o755);
		expect(Bun.spawnSync(['bash', '-n', '-c', text]).exitCode).toBe(0);
	}
	expect(mode('usr/share/applications/knoxcoder.desktop')).toBe(0o644);
});

test.skipIf(skip)('a folder without resources/app/product.json fails', () => {
	const { code, stderr } = build(null);
	expect(code).not.toBe(0);
	expect(stderr).toContain('product.json');
});

test.skipIf(skip)('a umask of 077 still gives directories 0755', () => {
	const { code, stderr, listing, mode } = build(stable, '077');
	expect(stderr).not.toContain('bad permissions');
	expect(code).toBe(0);
	expect(mode('DEBIAN')).toBe(0o755);
	for (const line of listing.trim().split('\n').filter(line => line.startsWith('d'))) {
		expect(line.split(/\s+/)[0]).toBe('drwxr-xr-x');
	}
});
