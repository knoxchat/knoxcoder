// The Rust tests read these packages as data or load their standalone bundles. Use the same
// tarballs as a full pnpm install, including ripgrep's binaries for every platform.
import { mkdir, readdir, rename, rm } from 'node:fs/promises';
import { dirname, join } from 'node:path';

const root = process.argv[2];
const documents = Bun.YAML.parse(await Bun.file(join(root, 'pnpm-lock.yaml')).text());
// pnpm 12 writes its package-manager lock and the workspace lock as separate YAML documents.
const lock = [documents].flat().find(doc => doc.importers?.['.']?.dependencies);
if (!lock) throw new Error('No workspace dependencies in upstream/pnpm-lock.yaml');
const packages = ['@vscode/codicons', '@vscode/iconv-lite-umd', '@vscode/ripgrep-universal', '@vscode/tree-sitter-wasm', '@vscode/vscode-languagedetection', 'jschardet'];

await Promise.all(packages.map(async name => {
	const version = lock.importers['.'].dependencies[name].version;
	const { integrity } = lock.packages[`${name}@${version}`].resolution;
	const basename = name.split('/').pop();
	const url = `https://registry.npmjs.org/${name}/-/${basename}-${version}.tgz`;
	const response = await fetch(url);
	if (!response.ok) throw new Error(`${url}: HTTP ${response.status}`);
	const archive = await response.arrayBuffer();
	if (`sha512-${new Bun.CryptoHasher('sha512').update(archive).digest('base64')}` !== integrity) {
		throw new Error(`Integrity mismatch for ${name}@${version}`);
	}
	const dest = join(root, 'node_modules', name);
	// Bun unpacks by itself: the `tar` that Windows finds first differs from one shell to the next.
	const unpacked = `${dest}.unpacked`;
	await mkdir(dirname(dest), { recursive: true });
	await new Bun.Archive(archive).extract(unpacked);
	const [folder, ...others] = await readdir(unpacked);
	if (!folder || others.length) throw new Error(`${name}@${version} has more than one folder at its root`);
	await rename(join(unpacked, folder), dest);
	await rm(unpacked, { recursive: true });
}));
