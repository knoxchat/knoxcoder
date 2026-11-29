/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

/**
 * web-tree-sitter 0.26+ only loads language WASMs with a `dylink.0` section
 * (wasi-sdk). `tree-sitter-wasms` 0.1.13 was built with tree-sitter-cli 0.20.8
 * and fails in `Language.load` / `getDylinkMetadata` with an empty Error.
 *
 * Official grammar packages (and a CLI rebuild for the rest) ship compatible
 * files. `ensureTreeSitterWasms` writes them to `.cache/tree-sitter-wasms`.
 */
import { execFileSync } from 'node:child_process';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { fileURLToPath } from 'node:url';
import { SHIPPED_TREE_SITTER_LANGUAGES, treeSitterWasmFileName } from './nativeFilters.mts';

const extensionDir = path.dirname(import.meta.dirname);
export const TREE_SITTER_CLI_SPEC = 'tree-sitter-cli@0.27.2';

export const TREE_SITTER_WASM_CACHE_DIR = path.join(extensionDir, '.cache', 'tree-sitter-wasms');

export interface TreeSitterGrammarLanguage {
	readonly language: string;
	/** File name inside the installed npm package (often the same as the shipped name). */
	readonly wasmFile: string;
}

export interface TreeSitterGrammarPackage {
	/** `npm install` spec (`name@version`, scoped name, or a GitHub archive URL). */
	readonly spec: string;
	readonly languages: readonly TreeSitterGrammarLanguage[];
	/** Compile with tree-sitter-cli when the tarball has no `dylink.0` wasm. */
	readonly build?: boolean;
	/** Installed package directory name when `spec` is not `name@version`. */
	readonly packageName?: string;
}

/**
 * Pinned sources for every `SHIPPED_TREE_SITTER_LANGUAGES` entry.
 * Extract prebuilt wasm when the package includes `dylink.0`; otherwise rebuild.
 */
export const TREE_SITTER_GRAMMAR_PACKAGES: readonly TreeSitterGrammarPackage[] = [
	{ spec: 'tree-sitter-bash@0.25.1', languages: [{ language: 'bash', wasmFile: 'tree-sitter-bash.wasm' }] },
	{ spec: 'tree-sitter-c@0.24.1', languages: [{ language: 'c', wasmFile: 'tree-sitter-c.wasm' }] },
	{ spec: 'tree-sitter-c-sharp@0.24.0', languages: [{ language: 'c_sharp', wasmFile: 'tree-sitter-c_sharp.wasm' }] },
	{ spec: 'tree-sitter-cpp@0.23.4', languages: [{ language: 'cpp', wasmFile: 'tree-sitter-cpp.wasm' }] },
	{ spec: 'tree-sitter-css@0.25.0', languages: [{ language: 'css', wasmFile: 'tree-sitter-css.wasm' }] },
	{ spec: 'tree-sitter-elisp@1.7.2', languages: [{ language: 'elisp', wasmFile: 'tree-sitter-elisp.wasm' }], build: true },
	{ spec: 'tree-sitter-elixir@0.3.5', languages: [{ language: 'elixir', wasmFile: 'tree-sitter-elixir.wasm' }] },
	{ spec: '@elm-tooling/tree-sitter-elm@5.9.4', languages: [{ language: 'elm', wasmFile: 'tree-sitter-elm.wasm' }], build: true },
	{ spec: 'tree-sitter-embedded-template@0.25.0', languages: [{ language: 'embedded_template', wasmFile: 'tree-sitter-embedded_template.wasm' }] },
	{ spec: 'tree-sitter-go@0.25.0', languages: [{ language: 'go', wasmFile: 'tree-sitter-go.wasm' }] },
	{ spec: 'tree-sitter-html@0.23.2', languages: [{ language: 'html', wasmFile: 'tree-sitter-html.wasm' }] },
	{ spec: 'tree-sitter-java@0.23.5', languages: [{ language: 'java', wasmFile: 'tree-sitter-java.wasm' }] },
	{ spec: 'tree-sitter-javascript@0.25.0', languages: [{ language: 'javascript', wasmFile: 'tree-sitter-javascript.wasm' }] },
	{ spec: 'tree-sitter-json@0.24.8', languages: [{ language: 'json', wasmFile: 'tree-sitter-json.wasm' }] },
	{ spec: '@tree-sitter-grammars/tree-sitter-lua@0.4.1', languages: [{ language: 'lua', wasmFile: 'tree-sitter-lua.wasm' }] },
	{ spec: 'tree-sitter-ocaml@0.24.2', languages: [{ language: 'ocaml', wasmFile: 'tree-sitter-ocaml.wasm' }] },
	{ spec: 'tree-sitter-php@0.24.2', languages: [{ language: 'php', wasmFile: 'tree-sitter-php.wasm' }] },
	{ spec: 'tree-sitter-python@0.25.0', languages: [{ language: 'python', wasmFile: 'tree-sitter-python.wasm' }] },
	{ spec: 'tree-sitter-ql@1.0.0', languages: [{ language: 'ql', wasmFile: 'tree-sitter-ql.wasm' }], build: true },
	{ spec: 'tree-sitter-ruby@0.23.1', languages: [{ language: 'ruby', wasmFile: 'tree-sitter-ruby.wasm' }] },
	{ spec: 'tree-sitter-rust@0.24.0', languages: [{ language: 'rust', wasmFile: 'tree-sitter-rust.wasm' }] },
	{ spec: 'tree-sitter-solidity@1.2.13', languages: [{ language: 'solidity', wasmFile: 'tree-sitter-solidity.wasm' }] },
	{ spec: 'tree-sitter-systemrdl@0.8.0', languages: [{ language: 'systemrdl', wasmFile: 'tree-sitter-systemrdl.wasm' }], build: true },
	{ spec: '@tree-sitter-grammars/tree-sitter-toml@0.7.0', languages: [{ language: 'toml', wasmFile: 'tree-sitter-toml.wasm' }] },
	{
		spec: 'tree-sitter-typescript@0.23.2',
		languages: [
			{ language: 'typescript', wasmFile: 'tree-sitter-typescript.wasm' },
			{ language: 'tsx', wasmFile: 'tree-sitter-tsx.wasm' },
		],
	},
];

const DYLINK0 = Buffer.from('dylink.0');

export function wasmHasDylink0(bytes: Uint8Array): boolean {
	return Buffer.from(bytes).includes(DYLINK0);
}

export function grammarLanguages(): string[] {
	return TREE_SITTER_GRAMMAR_PACKAGES.flatMap((pkg) => pkg.languages.map((language) => language.language));
}

function cachedWasmPath(cacheDir: string, language: string): string {
	return path.join(cacheDir, treeSitterWasmFileName(language));
}

function cacheHasValidWasm(cacheDir: string, language: string): boolean {
	const file = cachedWasmPath(cacheDir, language);
	if (!fs.existsSync(file)) {
		return false;
	}
	return wasmHasDylink0(fs.readFileSync(file));
}

function packageNameFromSpec(spec: string, explicit?: string): string {
	if (explicit) {
		return explicit;
	}
	if (spec.startsWith('http://') || spec.startsWith('https://') || spec.startsWith('github:')) {
		throw new Error(`tree-sitter grammar spec ${spec} needs packageName`);
	}
	if (spec.startsWith('@')) {
		const slash = spec.indexOf('/');
		const rest = spec.slice(slash + 1);
		const name = rest.split('@')[0];
		return `${spec.slice(0, slash)}/${name}`;
	}
	return spec.split('@')[0]!;
}

function treeSitterNativeName(): string {
	return process.platform === 'win32' ? 'tree-sitter.exe' : 'tree-sitter';
}

function treeSitterNativePath(prefix: string): string {
	return path.join(prefix, 'node_modules', 'tree-sitter-cli', treeSitterNativeName());
}

function treeSitterCliJs(prefix: string): string {
	return path.join(prefix, 'node_modules', 'tree-sitter-cli', 'cli.js');
}

export interface NpmExec {
	readonly file: string;
	readonly argv: string[];
	readonly shell: boolean;
}

export interface NpmExecOptions {
	readonly platform?: NodeJS.Platform;
	readonly execPath?: string;
	readonly npmCliExists?: (cliPath: string) => boolean;
}

/** npm-cli.js next to the running Node binary (setup-node / nvm layout). */
export function npmCliJsPath(execPath = process.execPath): string {
	return path.join(path.dirname(execPath), 'node_modules', 'npm', 'bin', 'npm-cli.js');
}

/**
 * How to invoke npm without `spawnSync npm.cmd EINVAL` on Windows.
 * Node cannot spawn `.cmd` via execFileSync unless `shell: true`; prefer
 * `node npm-cli.js` so the long grammar install argv never goes through cmd.exe.
 */
export function npmExecFile(args: readonly string[], opts: NpmExecOptions = {}): NpmExec {
	const platform = opts.platform ?? process.platform;
	const execPath = opts.execPath ?? process.execPath;
	const cli = npmCliJsPath(execPath);
	const exists = opts.npmCliExists ?? ((candidate) => fs.existsSync(candidate));
	if (exists(cli)) {
		return { file: execPath, argv: [cli, ...args], shell: false };
	}
	if (platform === 'win32') {
		return { file: 'npm.cmd', argv: [...args], shell: true };
	}
	return { file: 'npm', argv: [...args], shell: false };
}

/** Drop the repo Electron .npmrc so grammar installs are plain Node. */
function isolatedNpmEnv(opts: { ignoreScripts?: boolean } = {}): NodeJS.ProcessEnv {
	const env: NodeJS.ProcessEnv = {};
	for (const [key, value] of Object.entries(process.env)) {
		if (key.toLowerCase().startsWith('npm_config_')) {
			continue;
		}
		if (value !== undefined) {
			env[key] = value;
		}
	}
	// Grammar packages must not run scripts (Electron/node-gyp). tree-sitter-cli
	// must: its install.js downloads the native `tree-sitter` binary that cli.js spawns.
	if (opts.ignoreScripts !== false) {
		env.npm_config_ignore_scripts = 'true';
	}
	env.npm_config_audit = 'false';
	env.npm_config_fund = 'false';
	env.npm_config_update_notifier = 'false';
	return env;
}

function runNpm(args: string[], cwd: string): void {
	const { file, argv, shell } = npmExecFile(args);
	execFileSync(file, argv, {
		cwd,
		encoding: 'utf8',
		env: isolatedNpmEnv(),
		stdio: 'inherit',
		shell,
		windowsHide: true,
	});
}

function ensureTreeSitterCli(prefix: string): string {
	const native = treeSitterNativePath(prefix);
	const cliJs = treeSitterCliJs(prefix);
	if (!fs.existsSync(native)) {
		console.log(`Knox native: installing ${TREE_SITTER_CLI_SPEC}`);
		runNpm(
			['install', '--ignore-scripts', '--legacy-peer-deps', '--no-save', '--prefix', prefix, TREE_SITTER_CLI_SPEC],
			prefix,
		);
		const installJs = path.join(prefix, 'node_modules', 'tree-sitter-cli', 'install.js');
		if (!fs.existsSync(installJs)) {
			throw new Error(`Knox native: ${TREE_SITTER_CLI_SPEC} is missing install.js`);
		}
		// Do not rely on npm lifecycle scripts: ignore-scripts and npm 11
		// allowScripts both skip install.js, and cli.js then spawns a missing binary.
		console.log(`Knox native: downloading tree-sitter binary via install.js`);
		execFileSync(process.execPath, [installJs], {
			cwd: path.dirname(installJs),
			stdio: 'inherit',
			env: isolatedNpmEnv({ ignoreScripts: false }),
		});
	}
	if (!fs.existsSync(native)) {
		throw new Error(`Knox native: ${TREE_SITTER_CLI_SPEC} install.js did not download ${native}`);
	}
	if (!fs.existsSync(cliJs)) {
		throw new Error(`Knox native: ${TREE_SITTER_CLI_SPEC} is missing cli.js`);
	}
	return cliJs;
}

function runTreeSitterBuild(grammarDir: string, cwd: string): void {
	// The CLI needs its own prefix: `npm install --no-save` prunes every package
	// already installed under a prefix, which would delete the grammar sources.
	const cliPrefix = path.join(cwd, 'cli');
	fs.mkdirSync(cliPrefix, { recursive: true });
	const cliJs = ensureTreeSitterCli(cliPrefix);
	execFileSync(process.execPath, [cliJs, 'build', '--wasm', grammarDir], {
		cwd,
		stdio: 'inherit',
		env: isolatedNpmEnv({ ignoreScripts: false }),
	});
}

function findInstalledPackage(prefix: string, spec: string, packageName?: string): string {
	const name = packageNameFromSpec(spec, packageName);
	const direct = path.join(prefix, 'node_modules', ...name.split('/'));
	if (fs.existsSync(path.join(direct, 'package.json'))) {
		return direct;
	}
	const nm = path.join(prefix, 'node_modules');
	if (!fs.existsSync(nm)) {
		throw new Error(`npm install of ${spec} produced no node_modules in ${prefix}`);
	}
	const top = fs.readdirSync(nm).filter((entry) => entry !== '.bin' && !entry.startsWith('.'));
	const matches: string[] = [];
	for (const entry of top) {
		if (entry.startsWith('@')) {
			const scoped = path.join(nm, entry);
			for (const child of fs.readdirSync(scoped)) {
				matches.push(path.join(scoped, child));
			}
		} else {
			matches.push(path.join(nm, entry));
		}
	}
	if (matches.length === 1) {
		return matches[0]!;
	}
	throw new Error(`Could not locate installed grammar ${spec} (looked for ${name}) in ${prefix}`);
}

function copyValidWasm(source: string, dest: string, label: string): void {
	const bytes = fs.readFileSync(source);
	if (!wasmHasDylink0(bytes)) {
		throw new Error(`Knox native: ${label} has no dylink.0 section (incompatible with web-tree-sitter 0.27)`);
	}
	fs.mkdirSync(path.dirname(dest), { recursive: true });
	fs.writeFileSync(dest, bytes);
}

function findBuiltWasm(cwd: string, wasmFile: string): string | undefined {
	const direct = path.join(cwd, wasmFile);
	if (fs.existsSync(direct)) {
		return direct;
	}
	const matches = fs.readdirSync(cwd).filter((name) => name.endsWith('.wasm') && name.startsWith('tree-sitter-'));
	if (matches.length === 1) {
		return path.join(cwd, matches[0]!);
	}
	return matches.map((name) => path.join(cwd, name)).find((file) => path.basename(file) === wasmFile);
}

export interface EnsureTreeSitterWasmsOptions {
	/** Subset of {@link SHIPPED_TREE_SITTER_LANGUAGES}. Default: every shipped language. */
	readonly languages?: readonly string[];
}

/**
 * Make sure `.cache/tree-sitter-wasms` has a `dylink.0` wasm for every requested language.
 * Returns the cache directory.
 */
export function ensureTreeSitterWasms(
	cacheDir = TREE_SITTER_WASM_CACHE_DIR,
	options: EnsureTreeSitterWasmsOptions = {},
): string {
	const wanted = options.languages ?? SHIPPED_TREE_SITTER_LANGUAGES;
	for (const language of wanted) {
		if (!SHIPPED_TREE_SITTER_LANGUAGES.includes(language)) {
			throw new Error(`Knox native: unknown tree-sitter language ${language}`);
		}
	}
	fs.mkdirSync(cacheDir, { recursive: true });
	const missing = wanted.filter((language) => !cacheHasValidWasm(cacheDir, language));
	if (missing.length === 0) {
		return cacheDir;
	}

	const needed = new Set(missing);
	const packages = TREE_SITTER_GRAMMAR_PACKAGES.filter((pkg) =>
		pkg.languages.some((language) => needed.has(language.language)),
	);
	console.log(`Knox native: fetching tree-sitter grammars (${missing.join(', ')})`);

	const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'knox-tree-sitter-'));
	try {
		const specs = packages.map((pkg) => pkg.spec);
		runNpm(
			['install', '--ignore-scripts', '--legacy-peer-deps', '--no-save', '--prefix', tmp, ...specs],
			tmp,
		);

		const installedBySpec = new Map<string, string>();
		for (const pkg of packages) {
			installedBySpec.set(pkg.spec, findInstalledPackage(tmp, pkg.spec, pkg.packageName));
		}

		const copyFromPackage = (pkg: TreeSitterGrammarPackage, language: TreeSitterGrammarLanguage): boolean => {
			const installed = installedBySpec.get(pkg.spec);
			if (!installed) {
				return false;
			}
			const packaged = path.join(installed, language.wasmFile);
			if (!fs.existsSync(packaged) || !wasmHasDylink0(fs.readFileSync(packaged))) {
				return false;
			}
			copyValidWasm(packaged, cachedWasmPath(cacheDir, language.language), packaged);
			return true;
		};

		for (const pkg of packages) {
			for (const language of pkg.languages) {
				if (needed.has(language.language)) {
					copyFromPackage(pkg, language);
				}
			}
		}

		for (const pkg of packages) {
			for (const language of pkg.languages) {
				if (!needed.has(language.language) || cacheHasValidWasm(cacheDir, language.language)) {
					continue;
				}
				if (!pkg.build) {
					throw new Error(
						`Knox native: ${language.wasmFile} missing or legacy dylink in ${pkg.spec}; mark the package build: true`,
					);
				}
				const installed = installedBySpec.get(pkg.spec)!;
				console.log(`Knox native: building ${language.language} wasm with ${TREE_SITTER_CLI_SPEC}`);
				runTreeSitterBuild(installed, tmp);
				const built = findBuiltWasm(tmp, language.wasmFile) ?? findBuiltWasm(installed, language.wasmFile);
				if (!built) {
					throw new Error(`Knox native: tree-sitter build --wasm did not produce ${language.wasmFile}`);
				}
				copyValidWasm(built, cachedWasmPath(cacheDir, language.language), built);
			}
		}
	} finally {
		fs.rmSync(tmp, { recursive: true, force: true });
	}

	const stillMissing = wanted.filter((language) => !cacheHasValidWasm(cacheDir, language));
	if (stillMissing.length > 0) {
		throw new Error(`Knox native: tree-sitter wasm still missing after fetch: ${stillMissing.join(', ')}`);
	}
	return cacheDir;
}

const invokedDirectly = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (invokedDirectly) {
	const languages = process.argv.slice(2).filter((arg) => arg !== '--' && !arg.startsWith('-'));
	const dest = ensureTreeSitterWasms(
		TREE_SITTER_WASM_CACHE_DIR,
		languages.length > 0 ? { languages } : {},
	);
	console.log(`Knox native: tree-sitter wasm cache → ${dest}`);
}
