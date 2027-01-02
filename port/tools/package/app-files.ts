// The app folder of a packaged KnoxCoder, the same on every OS (port/tools/linux/package-linux, port/tools/macos/package-app):
// package.json, the extension host bundle, the upstream media the workbench reads,
// the shipped built-in extensions (port/tools/package/shipped-files.ts, with port/patches/extensions-*.patch applied) with the
// packages they and the host resolve, Knox's resources, the licenses; and the update feed entries (docs/packaging.md "Update feed").
import { cpSync, existsSync, lstatSync, mkdirSync, mkdtempDisposableSync, readdirSync, readFileSync, readlinkSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { isBuiltin } from 'node:module';
import { tmpdir } from 'node:os';
import { basename, dirname, join, relative, resolve, sep } from 'node:path';
import { identity } from './identity.ts';
import { grammarFiles, grammarLicenses, grammarPackages, knoxGrammars } from './knox-grammars.ts';
import { fetchedBuiltins, inertPackages, ownBuiltins, packageDirs, shippedBuiltins, shipsFetchedFile, treeSitterLanguages } from './shipped-files.ts';
import { bundleClient, copyTsrs } from '../tsrs/package.ts';
import { vscodeSrc } from '../lib/vscode-src.ts';

const root = join(import.meta.dir, '../../..');

// A latest build is a VS Code stable build, quality `stable`; a pre-release is an Insiders build: quality `insider` and
// version `<VERSION>-insider`, as gulpfile.vscode.ts writes them. `version` is VS Code's, which extensions see; the
// app's own is port/product.json's `knoxcoderVersion` (displayVersion). `commit` and `date` identify the build to the
// update service (update.rs `Build`). Env: VERSION, PRERELEASE=1, PRODUCT (a JSON object merged in, for tests).
export async function buildProduct() {
	const prerelease = process.env.PRERELEASE === '1';
	const version = (process.env.VERSION ?? JSON.parse(readFileSync(join(vscodeSrc, 'package.json'), 'utf8')).version) + (prerelease ? '-insider' : '');
	return {
		...JSON.parse(readFileSync(join(vscodeSrc, 'product.json'), 'utf8')),
		...identity,
		...JSON.parse(readFileSync(join(root, 'port/product.json'), 'utf8')),
		version,
		quality: prerelease ? 'insider' : 'stable',
		commit: (await Bun.$`git rev-parse HEAD`.cwd(root).text()).trim(),
		date: new Date().toISOString(),
		...JSON.parse(process.env.PRODUCT ?? '{}'),
	};
}

// Copies the app files into `app`; `platform-arch` (VS Code's target platform name) picks ripgrep's binary.
// Returns the .pnpm entries copied (entry id -> source folder), for rebuildNativeModule.
// On win32 the packages are real folders in a hoisted node_modules (copyHoisted): a zip and an Inno Setup installer
// keep no symbolic links.
export async function copyAppFiles(app: string, extensionsDir: string, platform: string, arch: string) {
	cpSync(join(vscodeSrc, 'package.json'), join(app, 'package.json'));
	cpSync(join(root, 'out-exthost/bootstrap-exthost.js'), join(app, 'out-exthost/bootstrap-exthost.js'));
	// The upstream files the workbench reads at runtime (accessibility_signals.rs, terminal_host.rs, webview_panels.rs, update_title_bar.rs).
	for (const entry of [
		'src/vs/platform/accessibilitySignal/browser/media',
		'src/vs/workbench/contrib/terminal/common/scripts',
		'src/vs/workbench/browser/media/code-icon.svg',
	]) {
		cpSync(join(vscodeSrc, entry), join(app, entry), { recursive: true });
	}
	// Windows needs the WebView2 paste change applied by build-exthost to its copy of the host page.
	const pre = 'src/vs/workbench/contrib/webview/browser/pre';
	const webviewRoot = platform === 'win32' ? join(root, 'out-exthost/build') : vscodeSrc;
	cpSync(join(webviewRoot, pre), join(app, pre), { recursive: true });

	// Packages keep pnpm's layout: each .pnpm/<id> entry is copied whole with its relative links, and a package a
	// built-in or the host needs is linked from its node_modules folder to that entry.
	const copiedEntries = new Map<string, string>();
	const visited = new Set<string>();
	// build/lib/copilot.ts: ripgrep-universal ships the target's binary only.
	const otherPlatform = new RegExp(`[/\\\\]@vscode[/\\\\]ripgrep-universal[/\\\\]bin[/\\\\](?!${platform}-${arch}([/\\\\]|$))`);
	// build/.moduleignore: of a native module's build only build/Release/*.node ships, not node-gyp's object files.
	const gypIntermediates = /[/\\]build[/\\]Release[/\\](obj\.target|\.deps)([/\\]|$)/;
	// node-gyp-build's prebuilds of other targets, which package-windows refuses as foreign binaries.
	const otherPrebuild = new RegExp(`[/\\\\]prebuilds[/\\\\](?!${platform}-${arch}([/\\\\]|$))[^/\\\\]+`);
	const shipped = (source: string) => !otherPlatform.test(source) && !gypIntermediates.test(source) && (platform !== 'win32' || !otherPrebuild.test(source));
	// The packages `names` resolved from `source` and their dependencies, reachable from `root`'s node_modules;
	// returns name -> copied path.
	const install = (source: string, names: string[], root: string) => {
		if (platform === 'win32') {
			return copyHoisted(source, names.filter(name => !inertPackages.includes(name)), root, shipped);
		}
		const copied = copyDependencies(source, names);
		for (const [name, path] of copied) {
			link(path, join(root, 'node_modules', name));
		}
		return copied;
	};
	const copyPackage = (realPath: string) => {
		const marker = '/node_modules/.pnpm/';
		const at = realPath.indexOf(marker);
		if (at < 0) {
			throw new Error(`not a pnpm package: ${realPath}`);
		}
		const entryId = realPath.slice(at + marker.length).split('/')[0];
		if (!copiedEntries.has(entryId)) {
			const source = realPath.slice(0, at + marker.length) + entryId;
			copiedEntries.set(entryId, source);
			cpSync(source, join(app, 'node_modules/.pnpm', entryId), { recursive: true, verbatimSymlinks: true, filter: shipped });
		}
		return join(app, 'node_modules/.pnpm', realPath.slice(at + marker.length));
	};
	// Copies the dependencies of the package at `dir` (a real path) transitively; returns name -> copied path.
	const copyDependencies = (dir: string, names: string[]) => {
		const copied = new Map<string, string>();
		for (const name of names) {
			if (inertPackages.includes(name)) {
				continue;
			}
			const found = resolvePackage(name, dir);
			if (!found) {
				continue;
			}
			copied.set(name, copyPackage(found));
			if (!visited.has(found)) {
				visited.add(found);
				const manifest = JSON.parse(readFileSync(join(found, 'package.json'), 'utf8'));
				copyDependencies(found, Object.keys({ ...manifest.dependencies, ...manifest.optionalDependencies }));
			}
		}
		return copied;
	};
	// Upstream bundles every built-in and ships no node_modules; the port runs the unbundled `out`, so it ships the
	// dependencies that code loads (mermaid-markdown-features' are inputs of its prebuilt webviews, 300 MB), dev ones
	// included: the bundle inlines them (markdown-language-features' `@vscode/hubrpc`). A package named as a Node module
	// (emmet's `util`) never loads.
	const linkLoadedDependencies = (source: string, target: string) => {
		const manifest = JSON.parse(readFileSync(join(target, 'package.json'), 'utf8'));
		const code = [...new Bun.Glob('**/*.{js,cjs,mjs}').scanSync(target)].map(file => readFileSync(join(target, file), 'utf8')).join('\n');
		const loaded = (name: string) => new RegExp(`(require(\\.resolve)?\\(|import\\(|from )\\s*['"]${name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}['"/]`).test(code);
		install(source, Object.keys({ ...manifest.dependencies, ...manifest.optionalDependencies, ...manifest.devDependencies }).filter(name => loaded(name) && !isBuiltin(name)), target);
	};

	const skipped = /(^|[/\\])(src|test|tests|node_modules|\.vscode)([/\\]|$)|\.(ts|map)$/;
	for (const extension of [...shippedBuiltins(extensionsDir), ...ownBuiltins(join(app, 'product.json'), extensionsDir)]) {
		const target = join(app, 'extensions', basename(extension));
		cpSync(extension, target, { recursive: true, filter: source => !skipped.test(relative(extension, source)) });
		for (const dir of packageDirs(target)) {
			linkLoadedDependencies(join(extension, dir), join(target, dir));
		}
	}
	// The Open VSX ones ship their bundled node_modules.
	for (const extension of fetchedBuiltins(`${platform}-${arch}`)) {
		cpSync(extension, join(app, 'extensions', basename(extension)), { recursive: true, filter: source => shipsFetchedFile(source, `${platform}-${arch}`) });
	}
	for (const patch of new Bun.Glob('port/patches/extensions-*.patch').scanSync(root)) {
		await Bun.$`patch -s -p1 -d ${app} -i ${join(root, patch)}`;
	}
	// Share the JSON extension's LSP client. The original TS SDK stays available for tsserver plugins.
	const tsExtension = join(app, 'extensions/typescript-language-features');
	install(join(extensionsDir, 'json-language-features'), ['vscode-languageclient'], tsExtension);
	const tsrs = await copyTsrs(tsExtension, platform, arch);
	const typescriptLicense = await bundleClient(tsExtension);
	writeDistEntry(tsExtension);
	install(extensionsDir, ['typescript'], join(app, 'extensions'));
	// The extension host bundle keeps its packages external; codicons and ripgrep are read by the workbench and search,
	// vscode-languagedetection by the language detection worker.
	const hostPackages = ['@vscode/proxy-agent', '@vscode/ripgrep-universal', '@vscode/spdlog', 'http-proxy-agent', 'https-proxy-agent', 'kerberos', 'minimist', 'undici', 'vscode-regexpp', '@vscode/codicons', '@vscode/vscode-languagedetection'];
	install(vscodeSrc, hostPackages, app);
	// Extensions such as swiftlang.swift-vscode load node-pty from <appRoot>/node_modules, where VS Code ships it; the port
	// ships its own on Bun's pseudo-terminal (port/node-pty, rscode#1256).
	cpSync(join(root, 'port/node-pty'), join(app, 'node_modules/node-pty'), { recursive: true, filter: source => !source.endsWith('.test.ts') });
	// The encoding guess worker (encoding_guess/worker.mjs, embedded in the binary) loads these from the app's
	// node_modules; upstream's notices come from its build, so their licenses are appended to the shipped copy.
	const guessPackages = ['jschardet', '@vscode/iconv-lite-umd'];
	let notices = readFileSync(join(vscodeSrc, 'ThirdPartyNotices.txt'), 'utf8');
	notices += packageNotice('tsrs', tsrs);
	notices += notice('TypeScript VS Code client', 'https://github.com/microsoft/TypeScript', typescriptLicense);
	for (const [name, path] of install(vscodeSrc, guessPackages, app)) {
		notices += packageNotice(name, path);
	}
	// VS Code's tree-sitter grammars (app/src/languages/grammars.rs) and their highlights queries where upstream ships
	// them; the app parses with its own tree-sitter runtime, so not tree-sitter.wasm.
	const treeSitterWasm = realpathSync(join(vscodeSrc, 'node_modules/@vscode/tree-sitter-wasm'));
	for (const language of treeSitterLanguages) {
		const wasm = `wasm/tree-sitter-${language}.wasm`;
		cpSync(join(treeSitterWasm, wasm), join(app, 'node_modules/@vscode/tree-sitter-wasm', wasm));
		const highlights = `src/vs/editor/common/languages/highlights/${language}.scm`;
		cpSync(join(vscodeSrc, highlights), join(app, highlights));
	}
	notices += packageNotice('@vscode/tree-sitter-wasm', treeSitterWasm);
	// Every crate the app links, Knox's dependencies and tree-sitter's C runtime, wasmtime and zstd among them.
	notices += crateNotices('app', JSON.parse(await Bun.$`cargo metadata --format-version 1 --locked`.cwd(join(root, 'native')).text()));
	for (const { title, url, license } of grammarLicenses()) {
		notices += notice(title, url, license);
	}
	// The editor's icons (app/src/codicons/lucide.ttf) and most of those on Knox's pages (knox_gui/src/icons.rs).
	const lucideLicense = readFileSync(join(root, 'native/crates/app/src/codicons/lucide.LICENSE'), 'utf8');
	notices += notice('Lucide', 'https://github.com/lucide-icons/lucide', lucideLicense);
	// The Chinese language pack (port/product.json), whose VSIX names its license but does not hold it.
	const languagePackLicense = readFileSync(join(import.meta.dir, 'vscode-loc.LICENSE'), 'utf8');
	notices += notice('Visual Studio Code Localization Packs', 'https://github.com/microsoft/vscode-loc', languagePackLicense);
	// The files crate embeds iconv-lite's cp950 table (files/src/cp950.json).
	const cp950License = readFileSync(join(root, 'native/crates/files/src/cp950.LICENSE'), 'utf8');
	notices += notice('iconv-lite 0.7.2 (cp950 table)', 'https://github.com/pillarjs/iconv-lite', cp950License);
	// The terminal links libghostty-vt and the libraries it bundles (native/crates/ghostty_vt).
	notices += `\n${readFileSync(join(root, 'native/crates/ghostty_vt/NOTICES.txt'), 'utf8')}`;
	writeFileSync(join(app, 'ThirdPartyNotices.txt'), notices);
	copyLicenses(app);
	copyKnoxResources(app);

	// A pnpm entry links its dev and peer dependencies too; the ones not copied would dangle.
	const dangling = (await Bun.$`find ${app} -type l ${['!', '-exec', 'test', '-e', '{}', ';', '-print', '-delete']}`.text()).split('\n').filter(Boolean);
	console.log(`removed ${dangling.length} links to packages that are not shipped`);
	return copiedEntries;
}

// KnoxCoder's license (GPL-3.0) and Microsoft's, which it names, where 2.x has them; RSCode's license and notice
// (Apache-2.0) get a folder of their own, because the notice refers to "LICENSE.txt".
export function copyLicenses(app: string) {
	for (const file of ['LICENSE.txt', 'LICENSE.vscode.txt']) {
		cpSync(join(root, file), join(app, file));
	}
	for (const file of ['LICENSE.txt', 'NOTICE.txt']) {
		cpSync(join(root, 'port/rscode', file), join(app, 'licenses/rscode', file));
	}
}

// What Knox reads at runtime, as <app root>/knox: the tree-sitter grammars, without which it would work, but worse.
export function copyKnoxResources(app: string, grammars = knoxGrammars, packages = grammarPackages) {
	const files = grammarFiles(grammars, packages);
	const missing = files.filter(file => !existsSync(file));
	if (missing.length) {
		throw new Error(`${missing.join(', ')} missing. "bun port/tools/package/knox-grammars.ts" gets the grammars.`);
	}
	mkdirSync(join(app, 'knox/tree-sitter'), { recursive: true });
	for (const file of files.filter(file => file.endsWith('.wasm'))) {
		cpSync(file, join(app, 'knox/tree-sitter', basename(file)));
	}
}

// Upstream's release build ships typescript-language-features as dist/extension.js; the port ships its `out`, where
// port/patches/extensions-typescript-language-features.patch adds tsrs. vue.volar finds the extension by resolving
// dist/extension.js (rscode#422), so that path loads out/extension.js.
export function writeDistEntry(extension: string) {
	mkdirSync(join(extension, 'dist'), { recursive: true });
	writeFileSync(join(extension, 'dist/extension.js'), "module.exports = require('../out/extension.js');\n");
}

function notice(title: string, url: string, license: string) {
	return `\n\n---------------------------------------------------------\n\n${title}\n${url}\n\n${license.trim()}\n\n---------------------------------------------------------\n`;
}

// An npm package's notice from its package.json and LICENSE.
function packageNotice(name: string, path: string) {
	const manifest = JSON.parse(readFileSync(join(path, 'package.json'), 'utf8'));
	return notice(`${name} ${manifest.version}`, manifest.homepage ?? manifest.repository?.url ?? '', readFileSync(join(path, 'LICENSE'), 'utf8'));
}

interface CargoMetadata {
	packages: { id: string; name: string; version: string; license: string; repository: string | null; source: string | null; manifest_path: string }[];
	resolve: { nodes: { id: string; deps: { pkg: string; dep_kinds: { kind: string | null }[] }[] }[] };
}

// The text of a file in a git checkout that may be a link: Windows does not follow a link whose target has `/`, and where git may not
// make links it writes a file with the target in it.
function readThroughLink(file: string): string {
	const text = lstatSync(file).isSymbolicLink() ? readlinkSync(file) : readFileSync(file, 'utf8');
	const target = resolve(dirname(file), text.trim());
	return lstatSync(file).isSymbolicLink() || (/^(\.\.\/)+[\w./-]+$/.test(text.trim()) && existsSync(target)) ? readThroughLink(target) : text;
}

// The license files at the root of each registry crate `crate` links (its normal dependencies, transitively).
export function crateNotices(crate: string, metadata: CargoMetadata) {
	const packages = new Map(metadata.packages.map(pkg => [pkg.id, pkg]));
	const deps = new Map(metadata.resolve.nodes.map(node => [node.id, node.deps]));
	const linked = new Set<string>();
	const pending = [metadata.packages.find(pkg => pkg.name === crate)!.id];
	while (pending.length > 0) {
		const id = pending.pop()!;
		if (linked.has(id)) continue;
		linked.add(id);
		for (const dep of deps.get(id)!) {
			if (dep.dep_kinds.some(kind => kind.kind === null)) pending.push(dep.pkg);
		}
	}
	const crates = [...linked].map(id => packages.get(id)!).filter(pkg => pkg.source !== null);
	// wasmtime's and cranelift's crates share one license text: each text once, under the crates that carry it.
	const cratesOfText = new Map<string, string[]>();
	for (const pkg of crates.sort((a, b) => a.name.localeCompare(b.name))) {
		const dir = dirname(pkg.manifest_path);
		const licenses = readdirSync(dir).filter(file => /^(LICEN[CS]E|COPYING|NOTICE)/i.test(file)).sort();
		const text = licenses.map(file => readThroughLink(join(dir, file)).trim()).join('\n\n') || pkg.license;
		cratesOfText.set(text, [...(cratesOfText.get(text) ?? []), `${pkg.name} ${pkg.version} (${pkg.license}) ${pkg.repository ?? ''}`]);
	}
	let notices = '';
	for (const [text, titles] of cratesOfText) {
		notices += notice(titles.join('\n'), '', text);
	}
	return notices;
}

// node-gyp rebuild of a copied package's native module `file` (under `app`) for the target, in a scratch copy of its
// source .pnpm entry's node_modules with the links resolved: gyp writes makefiles for node-addon-api's gyp targets
// relative to the package. `nodeGypArgs` adds the target, e.g. ['--arch=x64']. A module the source builds nothing
// for is deleted.
export async function rebuildNativeModule(file: string, app: string, copiedEntries: Map<string, string>, nodeGypArgs: string[]) {
	const [entryId, dir, ...rest] = relative(join(app, 'node_modules/.pnpm'), file).split(sep);
	const source = copiedEntries.get(entryId);
	if (!source || dir !== 'node_modules' || !rest.length) {
		throw new Error(`cannot rebuild ${relative(app, file)}: not in a copied pnpm entry`);
	}
	using scratch = mkdtempDisposableSync(join(tmpdir(), 'rscode-native-'));
	const nodeModules = join(realpathSync(scratch.path), 'node_modules');
	cpSync(join(source, 'node_modules'), nodeModules, { recursive: true, dereference: true });
	const built = join(nodeModules, ...rest);
	let packageDir = dirname(built);
	while (packageDir !== nodeModules && !existsSync(join(packageDir, 'binding.gyp'))) {
		packageDir = dirname(packageDir);
	}
	if (packageDir === nodeModules) {
		throw new Error(`cannot rebuild ${relative(app, file)}: no binding.gyp in ${entryId}`);
	}
	const nodeGyp = await installNodeGyp();
	await Bun.$`${nodeGyp} rebuild ${nodeGypArgs}`.cwd(packageDir).quiet();
	// A binding.gyp with no sources on this OS (@vscode/fs-copyfile off macOS) builds nothing: the package does without.
	if (existsSync(built)) {
		cpSync(built, file);
		console.log(`rebuilt ${relative(app, file)}`);
	} else {
		rmSync(file);
		console.log(`removed ${relative(app, file)}: its binding.gyp builds nothing here`);
	}
}

// node-gyp from port/tools/package/node-gyp's lockfile: `npm ci` checks every package's integrity. Installed once per run.
let nodeGyp: string | undefined;
async function installNodeGyp() {
	if (nodeGyp) {
		return nodeGyp;
	}
	const dir = join(process.env.CARGO_TARGET_DIR ?? join(root, 'native/target'), 'node-gyp');
	mkdirSync(dir, { recursive: true });
	for (const file of ['package.json', 'package-lock.json']) {
		cpSync(join(root, 'port/tools/package/node-gyp', file), join(dir, file));
	}
	await Bun.$`npm ci --silent`.cwd(dir);
	nodeGyp = join(dir, 'node_modules/.bin/node-gyp');
	return nodeGyp;
}

// KnoxCoder's version, which users see and packages are named by (product.rs `display_version`): `3.0.0`,
// `3.0.0-insider`. Extensions keep `version`, VS Code's.
export function displayVersion(product: { version: string; knoxcoderVersion: string }) {
	const quality = product.version.split('-', 2)[1];
	return `${product.knoxcoderVersion}${quality ? `-${quality}` : ''}`;
}

export type FeedProduct = { version: string; knoxcoderVersion: string; commit: string; date: string; quality: string; updateUrl: string };

// The archive's update feed entry (docs/packaging.md "Update feed"), written next to `archive`: latest-<target>.json,
// the name and the fields that KnoxCoder 2.x reads too. `target` is VS Code's target platform, with 2.x's `-user`,
// `-system` or `-archive` after it on Windows. On macOS `macos-<arch>` is this app's and `darwin-<arch>` is 2.x's, which has
// no pre-release channel. The archive goes on the release tagged TAG (default v<display version>).
export async function writeFeedEntries(archive: string, product: FeedProduct, target: string) {
	const dir = dirname(archive);
	const prerelease = product.quality !== 'stable';
	const sha256hash = new Bun.CryptoHasher('sha256').update(await Bun.file(archive).arrayBuffer()).digest('hex');
	const version = displayVersion(product);
	const tag = process.env.TAG ?? `v${version}`;
	const entry = {
		url: `${product.updateUrl}/download/${tag}/${encodeURIComponent(basename(archive))}`,
		name: version,
		version: product.commit,
		productVersion: version,
		sha256hash,
		// The build's own date: with a later one the app would take the build it runs for an update (update.rs `parse_feed`).
		timestamp: Date.parse(product.date),
		notes: `KnoxCoder ${version}`,
		pub_date: product.date,
	};
	const latestFeed = `latest-${target}.json`;
	const preReleaseFeed = `latest-${target}-prerelease.json`;
	const feeds = target.startsWith('darwin-') ? [latestFeed] : prerelease ? [preReleaseFeed] : [latestFeed, preReleaseFeed];
	// A pre-release leaves no stable entry of an earlier run behind.
	rmSync(join(dir, latestFeed), { force: true });
	for (const feed of feeds) {
		writeFileSync(join(dir, feed), `${JSON.stringify(entry, null, '\t')}\n`);
	}
	console.log(`update: ${archive} (${sha256hash}), ${feeds.join(', ')} for ${prerelease ? 'a pre-release' : 'a release'} tagged ${tag}`);
}

// Copies the packages `names` resolved from `source` and their dependencies, transitively, as real folders under
// `root`, laid out as npm's hoisted node_modules: a package goes to `root`'s node_modules unless the walk up from its
// dependent meets another copy of its name first, then into the dependent's own node_modules. Returns name -> path.
export function copyHoisted(source: string, names: string[], root: string, filter: (source: string) => boolean = () => true) {
	// Reserve the root slots before following dependencies, regardless of manifest order.
	const direct = new Map(names.map(name => [name, resolvePackage(name, source)]));
	const placed = new Map<string, string>();
	const place = (name: string, from: string, dependent: string) => {
		const found = dependent === root ? direct.get(name) : resolvePackage(name, from);
		if (!found) {
			return undefined;
		}
		const rootPackage = direct.get(name);
		let target = join(rootPackage !== undefined && rootPackage !== found ? dependent : root, 'node_modules', name);
		for (let dir = dependent; ; dir = dirname(dir)) {
			const holder = placed.get(join(dir, 'node_modules', name));
			if (holder === found) {
				return join(dir, 'node_modules', name);
			}
			if (holder !== undefined) {
				target = join(dependent, 'node_modules', name);
				break;
			}
			if (dir === root) {
				break;
			}
		}
		cpSync(found, target, { recursive: true, dereference: true, filter });
		placed.set(target, found);
		const manifest = JSON.parse(readFileSync(join(found, 'package.json'), 'utf8'));
		// pnpm links a package's peers beside it as well.
		for (const dependency of Object.keys({ ...manifest.dependencies, ...manifest.optionalDependencies, ...manifest.peerDependencies })) {
			if (!inertPackages.includes(dependency)) {
				place(dependency, found, target);
			}
		}
		return target;
	};
	const copied = new Map<string, string>();
	for (const name of names) {
		const path = place(name, source, root);
		if (path) {
			copied.set(name, path);
		}
	}
	return copied;
}

function resolvePackage(name: string, from: string): string | undefined {
	for (let dir = realpathSync(from); ; dir = dirname(dir)) {
		const candidate = join(dir, 'node_modules', name);
		if (existsSync(join(candidate, 'package.json'))) {
			return realpathSync(candidate);
		}
		if (dir === dirname(dir)) {
			return undefined;
		}
	}
}

function link(target: string, at: string) {
	mkdirSync(dirname(at), { recursive: true });
	symlinkSync(relative(dirname(at), target), at);
}
