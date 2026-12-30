import { afterEach, expect, setDefaultTimeout, test } from 'bun:test';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fakeFolder, fakeVscodeSrc, stable } from './fixture.ts';

// port/tools/linux/rpm runs rpmbuild and rpm's find-requires, which macOS lacks.
const skip = !Bun.which('rpmbuild') || !Bun.which('rpm');
const rpmArch = process.arch === 'arm64' ? 'aarch64' : 'x86_64';
// As deb.test.ts: the first package on a cold runner can take over bun's 5 s default.
setDefaultTimeout(30_000);

const dirs: string[] = [];
afterEach(() => {
	for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

// `umask` runs the script under that umask and gives the folder the modes package-linux leaves under it, as a
// hardened shell or CI image may set it.
function build(product: Record<string, unknown> | null = stable, umask?: string) {
	const dir = mkdtempSync(join(tmpdir(), 'rpm-test-'));
	dirs.push(dir);
	const src = join(dir, 'vscode');
	const folder = join(dir, 'RSCode-linux-x64');
	fakeVscodeSrc(src);
	fakeFolder(folder, product);
	if (umask) {
		Bun.spawnSync(['chmod', '-R', 'go-rwx', folder]);
	}
	const rpm = join(dir, 'out.rpm');
	const command = [join(import.meta.dir, 'rpm'), folder, rpm];
	const result = Bun.spawnSync(umask ? ['sh', '-c', `umask ${umask} && exec "$@"`, 'sh', ...command] : command, { env: { ...process.env, VSCODE_SRC: src } });
	const query = (...args: string[]) => Bun.spawnSync(['rpm', '-qp', ...args, rpm]).stdout.toString();
	return { code: result.exitCode, stderr: result.stderr.toString(), query };
}

test.skipIf(skip)('the header names the package, its version, arch and dependencies, without Microsoft', () => {
	const { code, query } = build();
	expect(code).toBe(0);
	expect(query('--qf', '%{NAME} %{VERSION} %{ARCH} %{LICENSE}')).toBe(`rscode 1.150.0.1 ${rpmArch} Apache-2.0`);
	expect(query('--qf', '%{RELEASE}')).toMatch(/^\d+$/);
	const requires = query('--requires').trim().split('\n');
	expect(requires.some(dependency => dependency.startsWith('libc.so.6'))).toBe(true);
	for (const dependency of ['ca-certificates', 'curl', 'libvulkan.so.1()(64bit)', 'xdg-utils']) {
		expect(requires).toContain(dependency);
	}
	expect(query('--info')).not.toMatch(/microsoft|visual-studio/i);
});

test.skipIf(skip)('an insider build sorts before the stable build of the same version', () => {
	const { code, query } = build({ ...stable, version: '1.150.0-insider', release: 2, quality: 'insider' });
	expect(code).toBe(0);
	const version = query('--qf', '%{VERSION}');
	expect(version).toBe('1.150.0.2~insider');
	const compare = Bun.spawnSync(['rpm', '--eval', `%{lua: print(rpm.vercmp("${version}", "1.150.0.2"))}`]).stdout.toString().trim();
	expect(compare).toBe('-1');
});

test.skipIf(skip)('the files sit where VS Code\'s package puts them, owned by root', () => {
	const { code, query } = build();
	expect(code).toBe(0);
	const files = query('--qf', '[%{FILEUSERNAME}:%{FILEGROUPNAME} %{FILENAMES} %{FILELINKTOS}\n]').split('\n').filter(Boolean);
	for (const path of [
		'/usr/share/rscode/rscode',
		'/usr/share/rscode/bin/rscode',
		'/usr/share/rscode/resources/app/product.json',
		'/usr/share/applications/com.rokartur.rscode.desktop',
		'/usr/share/applications/com.rokartur.rscode.UrlHandler.desktop',
		'/usr/share/appdata/com.rokartur.rscode.appdata.xml',
		'/usr/share/mime/packages/rscode-workspace.xml',
		'/usr/share/pixmaps/rscode.png',
		'/usr/share/bash-completion/completions/rscode',
		'/usr/share/zsh/site-functions/_rscode',
	]) {
		expect(files).toContain(`root:root ${path} `);
	}
	expect(files).toContain('root:root /usr/bin/rscode /usr/share/rscode/bin/rscode');
	for (const line of files) {
		expect(line.split(' ')[0]).toBe('root:root');
	}
});

test.skipIf(skip)('the scriptlets update the desktop and MIME databases and add no yum repository', () => {
	const { code, query } = build();
	expect(code).toBe(0);
	const scripts = query('--scripts');
	expect(scripts).toContain('update-desktop-database');
	expect(scripts).toContain('update-mime-database /usr/share/mime');
	const commands = scripts.split('\n').filter(line => !line.trimStart().startsWith('#')).join('\n');
	expect(commands).not.toMatch(/microsoft|yum\.repos|copilot/i);
});

test.skipIf(skip)('a folder without resources/app/product.json fails', () => {
	const { code, stderr } = build(null);
	expect(code).not.toBe(0);
	expect(stderr).toContain('product.json');
});

test.skipIf(skip)('a folder made under a umask of 077 still installs folders 0755 and files 0644', () => {
	const { code, query } = build(stable, '077');
	expect(code).toBe(0);
	for (const line of query('--qf', '[%{FILEMODES:perms} %{FILENAMES}\n]').trim().split('\n').filter(line => line.startsWith('d'))) {
		expect(line.split(' ')[0]).toBe('drwxr-xr-x');
	}
	expect(query('--qf', '[%{FILEMODES:perms} %{FILENAMES}\n]')).toContain('-rw-r--r-- /usr/share/rscode/resources/app/product.json\n');
});
