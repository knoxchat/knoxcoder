import { afterEach, expect, test } from 'bun:test';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';

const dirs: string[] = [];
afterEach(() => {
	for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

function script(path: string, body: string) {
	writeFileSync(path, `#!/bin/sh\n${body}\n`);
	chmodSync(path, 0o755);
}

// Starts AppRun as the AppImage does: the executable name filled in, APPDIR set by the runtime. `app` is the body of
// the fake binary, `ldd` the output of the fake ldd. A fake zenity records the dialog it would show.
function run({ app, bundled = false, ldd = '', lddError = '', display = true, args = [] as string[] }) {
	const dir = mkdtempSync(join(tmpdir(), 'apprun-'));
	dirs.push(dir);
	if (bundled) mkdirSync(join(dir, 'webkit'));
	const appRun = join(dir, 'AppRun');
	writeFileSync(appRun, readFileSync(join(import.meta.dir, 'AppRun'), 'utf8').replaceAll('@@NAME@@', 'knoxcoder'));
	script(join(dir, 'knoxcoder'), app);
	writeFileSync(join(dir, 'ldd.stdout'), ldd);
	writeFileSync(join(dir, 'ldd.stderr'), lddError);
	script(join(dir, 'ldd'), 'cat "$APPDIR/ldd.stdout"; cat "$APPDIR/ldd.stderr" >&2');
	script(join(dir, 'zenity'), `printf '%s\\n' "$@" > '${join(dir, 'dialog')}'`);
	const env = { ...process.env, APPDIR: dir, PATH: `${dir}${delimiter}${process.env.PATH}`, DISPLAY: display ? ':0' : '', WAYLAND_DISPLAY: '' };
	const result = Bun.spawnSync(['sh', appRun, ...args], { env });
	const dialogFile = join(dir, 'dialog');
	return { code: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString(), dialog: existsSync(dialogFile) ? readFileSync(dialogFile, 'utf8') : undefined };
}

const loaderFailure = `echo 'knoxcoder: error while loading shared libraries: libwebkit2gtk-4.1.so.0: cannot open shared object file' >&2; exit 127`;
const missingWebKit = '\tlibgtk-3.so.0 => /usr/lib/libgtk-3.so.0 (0x1)\n\tlibwebkit2gtk-4.1.so.0 => not found\n';

test('a missing library is named in a dialog and on stderr, and the loader exit code is kept', () => {
	const { code, stderr, dialog } = run({ app: loaderFailure, ldd: missingWebKit });
	expect(code).toBe(127);
	expect(dialog).toContain('libwebkit2gtk-4.1.so.0');
	expect(dialog).not.toContain('libgtk-3.so.0');
	expect(stderr).toContain('these libraries are missing:\n  libwebkit2gtk-4.1.so.0\n');
});

test('without a display the message goes to stderr only', () => {
	const { code, stderr, dialog } = run({ app: loaderFailure, ldd: missingWebKit, display: false });
	expect(code).toBe(127);
	expect(dialog).toBeUndefined();
	expect(stderr).toContain('libwebkit2gtk-4.1.so.0\n');
});

test('the app gets the arguments and its exit code is passed on, with no dialog', () => {
	const { code, stdout, dialog } = run({ app: `printf '%s|' "$@"; exit 3`, args: ['--new-window', 'a b'] });
	expect(stdout).toBe('--new-window|a b|');
	expect(code).toBe(3);
	expect(dialog).toBeUndefined();
});

test('exit code 127 with every library found shows no dialog', () => {
	const { code, dialog } = run({ app: 'exit 127', ldd: '\tlibwebkit2gtk-4.1.so.0 => /usr/lib/libwebkit2gtk-4.1.so.0 (0x1)\n' });
	expect(code).toBe(127);
	expect(dialog).toBeUndefined();
});

const incompatibleGlibc = "/tmp/app/knoxcoder: /lib/libc.so.6: version `GLIBC_2.39' not found (required by /tmp/app/knoxcoder)\n";

test.each(['stdout', 'stderr'])('a loader version mismatch on %s explains why the app cannot start', stream => {
	const { code, stderr, dialog } = run({
		app: 'exit 1',
		...(stream === 'stdout' ? { ldd: incompatibleGlibc } : { lddError: incompatibleGlibc }),
	});
	expect(code).toBe(1);
	expect(stderr).toContain('incompatible library versions');
	expect(dialog).toContain('GLIBC_2.39');
	expect(dialog).toContain('a compatible KnoxCoder build');
	expect(dialog).not.toContain('sudo apt install');
});

test('an ordinary error exit does not display a loader dialog', () => {
	const { code, stderr, dialog } = run({ app: 'echo ordinary-error >&2; exit 1' });
	expect(code).toBe(1);
	expect(stderr).toBe('ordinary-error\n');
	expect(dialog).toBeUndefined();
});

test.skipIf(process.platform !== 'linux')('WebKit finds helpers under the mount without exporting a library path', () => {
	const { code, stdout } = run({
		bundled: true,
		app: 'test "$(readlink /proc/self/fd/9)" = "$APPDIR/webkit" && test "$WEBKIT_INJECTED_BUNDLE_PATH" = "$APPDIR/webkit/injected-bundle" && echo "$LD_LIBRARY_PATH"',
	});
	expect(code).toBe(0);
	expect(stdout.trim()).toBe(process.env.LD_LIBRARY_PATH ?? '');
});
