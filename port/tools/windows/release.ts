// The signing runner never launches a downloaded app. Keep the portable product.json intact until the zip is built.
import { mkdirSync, readdirSync } from 'node:fs';
import { resolve, join } from 'node:path';
import { displayVersion, writeFeedEntries } from '../package/app-files.ts';
import { setupName } from './setup.ts';

export async function release(phase: string, root: string, commit: string, ref: string) {
	const arch = 'x64';
	const input = resolve(root, 'inputs', `unsigned-win32-${arch}`);
	const target = join(root, 'native/target');
	const folder = join(target, `KnoxCoder-win32-${arch}`);
	const out = join(root, 'release', arch);
	if (phase === 'unpack') {
		const dir = join(input, 'native/target');
		const files = readdirSync(dir).filter(name => name.endsWith(`-win32-${arch}.zip`));
		if (files.length !== 1) {
			throw new Error(`Expected one ${arch} archive`);
		}
		mkdirSync(target, { recursive: true });
		mkdirSync(folder);
		await Bun.$`7z x -bso0 -o${folder} ${join(dir, files[0])}`;
	}
	const product = await Bun.file(join(folder, 'resources/app/product.json')).json();
	const version = displayVersion(product);
	if (product.commit !== commit || !/^\d+\.\d+\.\d+(-insider)?$/.test(version)
		|| (ref.startsWith('refs/tags/') && ref !== `refs/tags/v${version}`)) {
		throw new Error(`Unexpected ${arch} build for ${ref}`);
	}
	const archive = join(out, `KnoxCoder-${version}-win32-${arch}.zip`);
	if (phase === 'package') {
		mkdirSync(out, { recursive: true });
		await Bun.$`7z a -tzip -mx=7 -bso0 ${archive} ${join(folder, '*')}`;
		for (const scope of ['user', 'system']) {
			await Bun.$`bun port/tools/windows/user-setup ${scope}`.env({
				...process.env, SIGNING_ARCH: arch, OUT: out, VSCODE_SRC: join(input, 'upstream'),
			});
		}
	} else if (phase === 'feeds') {
		await writeFeedEntries(archive, product, `win32-${arch}-archive`);
		for (const scope of ['user', 'system']) {
			await writeFeedEntries(join(out, `${setupName(version, arch, scope)}.exe`), product, `win32-${arch}-${scope}`);
		}
	} else if (phase !== 'unpack') {
		throw new Error('Expected unpack, package or feeds');
	}
}

if (import.meta.main) {
	await release(process.argv[2], process.cwd(), process.env.GITHUB_SHA!, process.env.GITHUB_REF!);
}
