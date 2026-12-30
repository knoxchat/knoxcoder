import { afterEach, expect, setDefaultTimeout, test } from 'bun:test';
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';

// As port/tools/linux/deb.test.ts: on Windows bash, jq and the fake tools start slowly, and a run can take over bun's 5 s default.
setDefaultTimeout(30_000);

const dirs: string[] = [];
afterEach(() => {
	for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

function script(path: string, body: string) {
	writeFileSync(path, `#!/bin/sh\n${body}\n`);
	chmodSync(path, 0o755);
}

// The script in a checkout of its own: it reads the port/product.json beside it, whose real hashes refuse a fake VSIX.
function fetcher(checkout: string, product: object) {
	const build = join(checkout, 'port/tools/build');
	const lib = join(checkout, 'port/tools/lib');
	for (const dir of [build, lib]) mkdirSync(dir, { recursive: true });
	copyFileSync(join(import.meta.dir, 'fetch-builtin-extensions'), join(build, 'fetch-builtin-extensions'));
	copyFileSync(join(import.meta.dir, '../lib/vscode-src.sh'), join(lib, 'vscode-src.sh'));
	writeFileSync(join(checkout, 'port/product.json'), JSON.stringify(product));
	return join(build, 'fetch-builtin-extensions');
}

const manifest = JSON.stringify({ name: 'js-debug', version: '1.151.0', main: './src/extension.js' });

// Runs fetch-builtin-extensions on a product.json naming js-debug, with a fake VSIX: the folder `vsix`, which the fake
// curl hands out for every extension. The fake unzip extracts as Git for Windows' UnZip 6.00 does: given a pattern,
// its `*` matches no `/`, so `extension/*` yields only the top-level files (rscode#1187).
function run({ withMain = true, installed = undefined as string | undefined } = {}) {
	const dir = mkdtempSync(join(tmpdir(), 'fetch-builtin-'));
	dirs.push(dir);
	const vsix = join(dir, 'vsix');
	mkdirSync(join(vsix, 'extension/src'), { recursive: true });
	writeFileSync(join(vsix, 'extension/package.json'), manifest);
	if (withMain) writeFileSync(join(vsix, 'extension/src/extension.js'), 'exports.activate = () => {};\n');
	const src = join(dir, 'upstream');
	mkdirSync(src);
	writeFileSync(join(src, 'product.json'), JSON.stringify({ builtInExtensions: [{ name: 'ms-vscode.js-debug', version: '1.151.0' }] }));
	const folder = join(dir, 'builtInExtensions');
	if (installed) {
		mkdirSync(join(folder, 'ms-vscode.js-debug'), { recursive: true });
		writeFileSync(join(folder, 'ms-vscode.js-debug/package.json'), installed);
	}
	const bin = join(dir, 'bin');
	mkdirSync(bin);
	script(join(bin, 'curl'), `if [ "$2" = -o ]; then printf '%s' "$4" > "$3"; else printf '{"downloads":{"universal":"%s"}}' '${vsix.replaceAll('\\', '/')}'; fi`);
	script(join(bin, 'unzip'), [
		'src=$(cat "$2"); dest=$(eval echo "\\${$#}")',
		'if [ $# -eq 5 ]; then mkdir -p "$dest/extension"; find "$src/extension" -maxdepth 1 -type f -exec cp {} "$dest/extension" \\;',
		'else cp -R "$src/." "$dest"; fi',
	].join('\n'));
	const env = { ...process.env, VSCODE_SRC: src, PATH: `${bin}${delimiter}${process.env.PATH}` };
	const result = Bun.spawnSync(['bash', fetcher(join(dir, 'checkout'), {}), folder, 'linux-x64'], { env });
	return { code: result.exitCode, stderr: result.stderr.toString(), extension: join(folder, 'ms-vscode.js-debug') };
}

test('the whole VSIX is extracted, subfolders included', () => {
	const { code, extension } = run();
	expect(code).toBe(0);
	expect(existsSync(join(extension, 'src/extension.js'))).toBe(true);
});

test('an installed extension of the same version without its main file is fetched again', () => {
	const { code, extension } = run({ installed: manifest });
	expect(code).toBe(0);
	expect(existsSync(join(extension, 'src/extension.js'))).toBe(true);
});

test('a VSIX without the main file its package.json names fails, naming the file', () => {
	const { code, stderr } = run({ withMain: false });
	expect(code).not.toBe(0);
	expect(stderr).toContain('ms-vscode.js-debug 1.151.0: package.json names ./src/extension.js, which the VSIX does not hold');
});

const missingTool = ['bash', 'jq', 'zip', 'unzip'].some(tool => !Bun.which(tool));

test.skipIf(missingTool)('retargeting a built-in cache fetches the same version for the new platform', () => {
	const root = mkdtempSync(join(tmpdir(), 'rscode-builtins-'));
	try {
		const upstream = join(root, 'reference');
		const archives = join(root, 'archives');
		const extension = join(archives, 'extension');
		const bin = join(root, 'bin');
		const cache = join(root, 'shared cache');
		for (const dir of [upstream, extension, bin]) mkdirSync(dir, { recursive: true });
		const script = fetcher(join(root, 'checkout'), {
			portBuiltInExtensions: [{ name: 'example.tombi', version: '1.0.0', activationEvents: ['onLanguage:toml'] }],
		});
		writeFileSync(join(upstream, 'product.json'), '{}');
		writeFileSync(join(extension, 'package.json'), '{"version":"1.0.0"}');
		for (const platform of ['linux-x64', 'linux-arm64']) {
			writeFileSync(join(extension, 'platform'), platform);
			expect(Bun.spawnSync(['zip', '-q', '-r', platform + '.vsix', 'extension'], { cwd: archives }).exitCode).toBe(0);
		}
		// Only the registry is faked; the fetcher still downloads, unpacks, rewrites and reads on-disk manifests.
		writeFileSync(join(bin, 'curl'), `#!/bin/sh
set -eu
if [ "$1" = -sf ]; then
  printf '%s\\n' '{"downloads":{"linux-x64":"linux-x64","linux-arm64":"linux-arm64"}}'
else
  cp "$FIXTURE_ARCHIVES/$4.vsix" "$3"
  printf '%s\\n' "$4" >> "$FIXTURE_ARCHIVES/downloads"
fi
`, { mode: 0o755 });
		const run = (target: string) => {
			const result = Bun.spawnSync(['bash', script, cache, target], {
				env: { ...process.env, VSCODE_SRC: upstream, FIXTURE_ARCHIVES: archives, PATH: bin + delimiter + process.env.PATH },
			});
			expect(result.stderr.toString()).toBe('');
			expect(result.exitCode).toBe(0);
			return readFileSync(join(cache, 'example.tombi/platform'), 'utf8');
		};
		expect(run('linux-x64')).toBe('linux-x64');
		expect(run('linux-arm64')).toBe('linux-arm64');
		expect(run('linux-arm64')).toBe('linux-arm64');
		expect(readFileSync(join(archives, 'downloads'), 'utf8')).toBe('linux-x64\nlinux-arm64\n');
		expect(JSON.parse(readFileSync(join(cache, 'example.tombi/package.json'), 'utf8')).activationEvents).toEqual(['onLanguage:toml']);
	} finally {
		rmSync(root, { recursive: true, force: true });
	}
});
