/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

/**
 * Size control for the native assets that `copy-native.mts` places in `dist/`.
 *
 * The desktop installers ship every byte of `extensions/knox/dist`, so anything that is not
 * needed at runtime on the target platform is filtered out here instead of being copied:
 *
 *   - tree-sitter grammars that no Knox code path can load,
 *   - node-pty prebuilds for other platforms, `.pdb` debug symbols, sources and build intermediates,
 *   - sqlite3 amalgamation sources and build intermediates.
 *
 * All predicates take a path *relative to the package root* using forward slashes
 * (`''` is the package root itself) and return `true` when the entry must be copied.
 * They are pure so `packaging.test.ts` can cover them without touching the file system.
 */

/**
 * Grammars loaded by `core/util/treeSitter.ts` (`tree-sitter-<name>.wasm`).
 *
 * MUST stay in sync with the `LanguageName` enum; `packaging.test.ts` fails when a language is
 * added to the enum without being listed here (that would silently break the repo map on
 * packaged builds, where a missing wasm just makes `getParserForFile` return `undefined`).
 */
export const SHIPPED_TREE_SITTER_LANGUAGES: readonly string[] = [
	'bash',
	'c',
	'c_sharp',
	'cpp',
	'css',
	'elisp',
	'elixir',
	'elm',
	'embedded_template',
	'go',
	'html',
	'java',
	'javascript',
	'json',
	'lua',
	'ocaml',
	'php',
	'python',
	'ql',
	'ruby',
	'rust',
	'solidity',
	'systemrdl',
	'toml',
	'tsx',
	'typescript',
];

export function treeSitterWasmFileName(language: string): string {
	return `tree-sitter-${language}.wasm`;
}

/** Cached / shipped `tree-sitter-<language>.wasm` entries worth copying into dist. */
export function shouldShipTreeSitterWasm(fileName: string): boolean {
	return SHIPPED_TREE_SITTER_LANGUAGES.some((language) => treeSitterWasmFileName(language) === fileName);
}

export interface NativeTarget {
	readonly platform: string;
	readonly arch: string;
}

const WINDOWS_NATIVE_ARCHES = ['ia32', 'x64', 'arm64'] as const;

/**
 * Arch encoded in a native path: napi `win32-<arch>`, js-debug
 * `*.win32-<arch>-msvc-*.node`, and esbuild file-loader names such as
 * `crypt32-ia32-<hash>.node`.
 */
export function windowsNativeArchFromPath(rel: string): (typeof WINDOWS_NATIVE_ARCHES)[number] | undefined {
	const normalized = rel.replaceAll('\\', '/').toLowerCase();
	const win32 = /win32-(ia32|x64|arm64)(?=[/._-]|$)/.exec(normalized);
	if (win32) {
		return win32[1] as (typeof WINDOWS_NATIVE_ARCHES)[number];
	}

	const base = normalized.split('/').pop() ?? '';
	if (!base.endsWith('.node')) {
		return undefined;
	}
	const named = /(?:^|[._-])(ia32|x64|arm64)(?:[._-]|$)/.exec(base);
	return named ? named[1] as (typeof WINDOWS_NATIVE_ARCHES)[number] : undefined;
}

/** False for optional Windows natives that name a different arch than `target`. */
export function shouldShipWindowsNative(rel: string, target: NativeTarget): boolean {
	if (target.platform !== 'win32') {
		return true;
	}
	const named = windowsNativeArchFromPath(rel);
	return named === undefined || named === target.arch;
}

/** Debug symbols and compiler/linker intermediates: never useful in a shipped extension. */
const BUILD_ARTIFACT_FILE = /\.(pdb|ipdb|iobj|obj|o|a|lib|exp|ilk|tlog|mk|map)$/i;
const BUILD_ARTIFACT_NAMES = new Set(['Makefile', '.forge-meta', 'config.gypi', 'gyp-mac-tool']);
const TEST_FILE = /\.test\.js$/;

function segments(rel: string): string[] {
	return rel === '' ? [] : rel.split('/');
}

function isBuildArtifact(name: string): boolean {
	return BUILD_ARTIFACT_FILE.test(name) || BUILD_ARTIFACT_NAMES.has(name);
}

/**
 * node-pty is an optional fallback for `builtin_pty_*` (VS Code's own ABI-matched copy is
 * preferred, see `nativePtyModuleCandidates`). It ships prebuilds for every platform and ~28 MB
 * of `.pdb` files per Windows architecture, so keep only what the current target can load:
 * `lib/`, `build/Release` (freshly rebuilt for Electron), `bin/<platform>-<arch>-<abi>` and
 * `prebuilds/<platform>-<arch>`.
 */
export function shouldCopyNodePtyEntry(rel: string, target: NativeTarget): boolean {
	const parts = segments(rel);
	if (parts.length === 0) {
		return true;
	}
	const [top, second, ...rest] = parts;
	const name = parts[parts.length - 1];
	const targetId = `${target.platform}-${target.arch}`;

	switch (top) {
		case 'package.json':
		case 'LICENSE':
			return parts.length === 1;
		case 'lib':
			return !isBuildArtifact(name) && !TEST_FILE.test(name) && !/^testUtils/.test(name);
		case 'build':
			if (second === undefined) {
				return true;
			}
			// Only build/Release; obj.target, .deps, node-addon-api stamps and *.mk are intermediates.
			if (second !== 'Release') {
				return false;
			}
			if (rest.length === 0) {
				return true;
			}
			return !['obj', 'obj.target', '.deps', 'node-addon-api'].includes(rest[0]) && !isBuildArtifact(name);
		case 'prebuilds':
			if (second === undefined) {
				return true;
			}
			return second === targetId && !isBuildArtifact(name);
		case 'bin':
			if (second === undefined) {
				return true;
			}
			return second.startsWith(`${targetId}-`) && !isBuildArtifact(name);
		default:
			// deps/, src/, scripts/, third_party/, typings/, node-addon-api/, binding.gyp, README.md, ...
			return false;
	}
}

/**
 * sqlite3 only needs its JS wrapper and the compiled binding. Its `deps/` folder holds the
 * SQLite amalgamation tarball, `src/` the C++ sources, and `build/` the compiler output.
 */
export function shouldCopySqliteEntry(rel: string): boolean {
	const parts = segments(rel);
	if (parts.length === 0) {
		return true;
	}
	const [top, second, ...rest] = parts;
	switch (top) {
		case 'package.json':
		case 'LICENSE':
			return parts.length === 1;
		case 'lib':
			return true;
		case 'build':
			if (second === undefined) {
				return true;
			}
			if (second !== 'Release') {
				return false;
			}
			return rest.length === 0 || (rest.length === 1 && rest[0].endsWith('.node'));
		default:
			return false;
	}
}
