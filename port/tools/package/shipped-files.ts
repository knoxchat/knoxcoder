// The files a KnoxCoder build loads at runtime: the native binary, the extension host bundle and the built-in
// extensions with every package they resolve, transitively. Shared by port/tools/privacy/telemetry-source-check and the
// app packaging (port/tools/macos/package-app), so the check covers exactly what ships.
import { existsSync, readdirSync, readFileSync, realpathSync, statSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';
import { vscodeSrc } from '../lib/vscode-src.ts';

// native/crates/exthost/src/scan.rs REMOVED_BUILTINS and TEST_BUILTINS, read from the source so they cannot drift.
const scanSource = readFileSync(join(import.meta.dir, '../../../native/crates/exthost/src/scan.rs'), 'utf8');
const skippedBuiltins = [...scanSource.matchAll(/(?:REMOVED|TEST)_BUILTINS: \[&str; \d+\] = \[([^\]]*)\]/g)].flatMap(match => [...match[1].matchAll(/"([^"]+)"/g)].map(name => name[1]));

// Served as inert modules by the extension host (extHostInertModules.ts, port/patches/src-extHostInertModules.patch): never loaded.
const inertSource = readFileSync(join(import.meta.dir, '../../patches/src-extHostInertModules.patch'), 'utf8');
export const inertPackages = [...inertSource.matchAll(/^\+\t\['([^']+)', \{/gm)].map(match => match[1]);

// native/crates/app/src/languages/grammars.rs TREESITTER_ALLOWED_SUPPORT, read from the source so they cannot drift: the
// languages of VS Code's tree-sitter grammars the app loads.
const grammarsSource = readFileSync(join(import.meta.dir, '../../../native/crates/app/src/languages/grammars.rs'), 'utf8');
export const treeSitterLanguages = [...grammarsSource.match(/TREESITTER_ALLOWED_SUPPORT: \[&str; \d+\] = \[([^\]]*)\]/)![1].matchAll(/"([^"]+)"/g)].map(match => match[1]);

// Not loaded at runtime: sources, maps, docs and tests.
const skippedFile = /\.(ts|map|md|markdown)$|^(LICENSE|CHANGELOG|README)/i;
const skippedFolder = new Set(['test', 'tests', '__tests__', 'node_modules', '.vscode', '.github']);

export function shippedBuiltins(extensionsDir: string): string[] {
	return readdirSync(extensionsDir)
		.filter(name => existsSync(join(extensionsDir, name, 'package.json')) && !skippedBuiltins.includes(name))
		.map(name => join(extensionsDir, name))
		.sort();
}

// A built-in's folder and its direct subfolders with a package.json of their own: the language servers' server/ (rscode#134).
export function packageDirs(extension: string) {
	return ['.', ...[...new Bun.Glob('*/package.json').scanSync(extension)].map(dirname)];
}

/** The extensions port/tools/build/fetch-builtin-extensions downloads: upstream's `builtInExtensions` (js-debug), then the port's. */
export function fetchedBuiltinNames(upstreamProduct: string, portProduct: string): string[] {
	const list = (file: string, key: string): { name: string }[] => JSON.parse(readFileSync(file, 'utf8'))[key] ?? [];
	return [...list(upstreamProduct, 'builtInExtensions'), ...list(portProduct, 'portBuiltInExtensions')].map(extension => extension.name);
}

/** Whether a fetched built-in's file ships for `target`: no types, no maps, and no Windows module of another target
 * (js-debug has win32-app-container-tokens.win32-<arch>-msvc-*.node for both, each required in a `try`). */
export function shipsFetchedFile(path: string, target: string): boolean {
	const module = /\.(win32-(?:x64|arm64))-msvc[^/\\]*\.node$/.exec(path);
	return !/\.(ts|map)$/.test(path) && (!module || module[1] === target);
}

/**
 * The port's built-ins (port/notes.md "Built-in extensions"): its own in extensions/builtin, then `fetchedBuiltinNames`
 * fetched for `target` (VS Code's target platform name, darwin-arm64) into native/target.
 */
export function portBuiltins(target: string): string[] {
	return [...ownBuiltins(), ...fetchedBuiltins(target)];
}

export function ownBuiltins(packagedProduct?: string, extensionsDir = join(vscodeSrc, 'extensions')): string[] {
	const root = join(import.meta.dir, '../../..');
	const own = shippedBuiltins(join(root, 'extensions/builtin'));
	const product = packagedProduct ?? join(root, 'port/product.json');
	const rules = JSON.parse(readFileSync(product, 'utf8')).extensionDistribution ?? {};
	if (!Object.keys(rules).length) return own;
	const existing = [...own, ...shippedBuiltins(extensionsDir)];
	// buildProduct merges upstream builtInExtensions and portBuiltInExtensions into the same file.
	const fetched = fetchedBuiltinNames(packagedProduct ?? join(vscodeSrc, 'product.json'), product);
	return [...own, ...distributionBuiltins(join(root, 'extensions'), rules, existing, fetched)];
}

type Distribution = Record<string, Record<string, { mode?: string; folder?: string }>>;

// Like upstream build/lib/builtInExtensions.ts, the product alone selects built-ins.
// These come from reviewed local sources, independently of any enabled store.
export function distributionBuiltins(root: string, rules: Distribution, existing: string[], fetched: string[]): string[] {
	const identity = (dir: string) => {
		const manifest = JSON.parse(readFileSync(join(dir, 'package.json'), 'utf8'));
		return `${manifest.publisher}.${manifest.name}`.toLowerCase();
	};
	const ids = new Set([...existing.map(identity), ...fetched.map(id => id.toLowerCase())]);
	const folders = new Set([...skippedBuiltins, ...existing.map(dir => basename(dir)), ...fetched].map(name => name.toLowerCase()));
	const selected: string[] = [];
	for (const entries of Object.values(rules)) {
		for (const [id, { mode = 'optional', folder }] of Object.entries(entries)) {
			if (!/^[a-z0-9][a-z0-9-]*\.[a-z0-9][a-z0-9-]*$/.test(id)) throw new Error(`Invalid distribution id: ${id}`);
			if (mode === 'optional' || mode === 'recommended') continue;
			if (mode !== 'builtin' || !folder || !/^[a-zA-Z0-9][a-zA-Z0-9._-]*$/.test(folder)) throw new Error(`Invalid distribution for ${id}`);
			const dir = join(root, folder);
			if (identity(dir) !== id) throw new Error(`Expected ${id} in ${dir}`);
			if (ids.has(id) || folders.has(folder.toLowerCase())) throw new Error(`Duplicate or reserved built-in: ${id} in ${dir}`);
			ids.add(id);
			folders.add(folder.toLowerCase());
			selected.push(dir);
		}
	}
	return selected;
}

export function fetchedBuiltins(target: string): string[] {
	const root = join(import.meta.dir, '../../..');
	const fetched = join(root, `native/target/builtInExtensions-${target}`);
	// Through bash: Windows runs no script by its shebang.
	const fetch = Bun.spawnSync(['bash', join(root, 'port/tools/build/fetch-builtin-extensions'), fetched, target], { stdout: 'inherit', stderr: 'inherit' });
	if (!fetch.success) {
		throw new Error(`port/tools/build/fetch-builtin-extensions exited ${fetch.exitCode}`);
	}
	const names = fetchedBuiltinNames(join(vscodeSrc, 'product.json'), join(root, 'port/product.json'));
	return names.map(name => join(fetched, name));
}

/** Package folders (real paths) each built-in extension and each of its packageDirs resolves through its dependencies, the inert ones left out. */
export function shippedPackages(extensionDirs: string[]): Set<string> {
	const packages = new Set<string>();
	const visit = (dir: string) => {
		const manifest = JSON.parse(readFileSync(join(dir, 'package.json'), 'utf8'));
		const dependencies = { ...manifest.dependencies, ...manifest.optionalDependencies };
		for (const name of Object.keys(dependencies)) {
			if (inertPackages.includes(name)) {
				continue;
			}
			const found = resolvePackage(name, dir);
			if (found && !packages.has(found)) {
				packages.add(found);
				visit(found);
			}
		}
	};
	for (const extension of extensionDirs) {
		for (const dir of packageDirs(extension)) {
			visit(join(extension, dir));
		}
	}
	return packages;
}

// Node's lookup: <dir>/node_modules/<name> in the folder and each parent, from the real path (pnpm links).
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

/** Every runtime file under `dir`, without nested node_modules (each package is listed on its own). */
export function runtimeFiles(dir: string): string[] {
	const files: string[] = [];
	for (const entry of readdirSync(dir, { withFileTypes: true })) {
		const path = join(dir, entry.name);
		if (entry.isDirectory() || (entry.isSymbolicLink() && statSync(path).isDirectory())) {
			if (!skippedFolder.has(entry.name)) {
				files.push(...runtimeFiles(path));
			}
		} else if (!skippedFile.test(entry.name)) {
			files.push(path);
		}
	}
	return files;
}
