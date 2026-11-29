/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import fs from 'fs';
import path from 'path';

/**
 * How an install root builds its native modules: the `nativeBuild` field of its `package.json`.
 * This is the one place that describes the field. For example, in the root `package.json`:
 *
 * ```json
 * "nativeBuild": {
 *   "runtime": "electron",
 *   "target": "43.8.10",
 *   "disturl": "https://electronjs.org/headers",
 *   "msBuildId": "16052126",
 *   "buildFromSource": true
 * }
 * ```
 *
 * The fields are the node-gyp and prebuild-install settings that npm used to read from `.npmrc`.
 * npm 11+ warns that those keys are unknown project config and will stop working, so Knox keeps
 * only real npm settings in `.npmrc` and copies this field onto `npm_config_*` for install
 * scripts (see `nativeBuildRegister.ts`, loaded via `.npmrc` `node-options --import ${PWD}/...`,
 * and {@link applyNativeBuildEnv}).
 *
 * The root `package.json` has the Electron version (read with `getElectronVersion()` of
 * `build/lib/electronVersion.ts`), `remote/package.json` the Node.js version of the server (read
 * with `getServerNodeVersion()` of `build/lib/node.ts`), and `build/package.json` has no `target`:
 * its native modules are built for the Node.js that runs the install.
 */
export interface NativeBuildConfig {
	/** The runtime that the native modules run in (`npm_config_runtime`). */
	readonly runtime: 'electron' | 'node';
	/** The version of the runtime, without a `v` prefix (`npm_config_target`). */
	readonly target?: string;
	/** Where node-gyp downloads the headers of the runtime from (`npm_config_disturl`). */
	readonly disturl: string;
	/**
	 * The build of the runtime in Microsoft's internal feeds (`npm_config_ms_build_id`): product
	 * builds download Electron and the server's Node.js of this build.
	 */
	readonly msBuildId?: string;
	/** Build native modules from source instead of downloading prebuilt binaries (`npm_config_build_from_source`). */
	readonly buildFromSource?: boolean;
	/**
	 * Use `process.config` for node-gyp (`npm_config_force_process_config`), for roots that build
	 * for Node.js. Only applies on macOS, where it gives node-gyp the clang settings it needs; keep
	 * the version check in preinstall.ts in sync with this, because `process.config` only has them
	 * since https://github.com/nodejs/node/commit/6e0a2bb54c5bbeff0e9e33e1a0c683ed980a8a0f.
	 */
	readonly forceProcessConfig?: boolean;
}

/**
 * The `npm_config_*` keys (without the prefix) that configure native module builds, set from the
 * fields of {@link NativeBuildConfig}.
 */
export const nativeBuildKeys = ['disturl', 'target', 'ms_build_id', 'runtime', 'build_from_source', 'force_process_config'] as const;

const nativeBuildFields = {
	runtime: 'string',
	target: 'string',
	disturl: 'string',
	msBuildId: 'string',
	buildFromSource: 'boolean',
	forceProcessConfig: 'boolean',
} as const satisfies Record<string, 'string' | 'boolean'>;

/**
 * Reads the `nativeBuild` field of the `package.json` in `rootDir`, or `undefined` when it has
 * none. Throws when the field is not a valid {@link NativeBuildConfig}.
 */
export function readNativeBuildConfig(rootDir: string): NativeBuildConfig | undefined {
	const file = path.join(rootDir, 'package.json');
	const value: unknown = JSON.parse(fs.readFileSync(file, 'utf8')).nativeBuild;
	if (value === undefined) {
		return undefined;
	}
	const fail = (message: string) => new Error(`Invalid nativeBuild field in ${file}: ${message}. See NativeBuildConfig in build/npm/nativeBuildEnv.ts.`);
	if (typeof value !== 'object' || value === null || Array.isArray(value)) {
		throw fail('expected an object');
	}
	for (const [key, fieldValue] of Object.entries(value)) {
		const type = Object.hasOwn(nativeBuildFields, key) ? nativeBuildFields[key as keyof typeof nativeBuildFields] : undefined;
		if (!type) {
			throw fail(`unknown property "${key}"`);
		}
		if (typeof fieldValue !== type) {
			throw fail(`"${key}" must be a ${type}`);
		}
	}
	const config = value as NativeBuildConfig;
	if (config.runtime !== 'electron' && config.runtime !== 'node') {
		throw fail('"runtime" must be "electron" or "node"');
	}
	if (config.disturl === undefined) {
		throw fail('"disturl" is required');
	}
	return config;
}

/**
 * Options of an install root that builds native modules.
 */
export interface NativeBuildOptions {
	/** Build for the architecture of the running Node.js, ignoring `npm_config_arch`. */
	readonly hostArch?: boolean;
	/**
	 * Build for the version of the running Node.js (`npm_config_target`), for roots whose native
	 * modules run in the Node.js that installs them (build scripts) and whose `nativeBuild` field
	 * has no `target`.
	 */
	readonly runningNodeTarget?: boolean;
}

/**
 * Returns the `npm_config_*` variables for native module builds in the install root `rootDir`:
 * the fields of the `nativeBuild` field of its `package.json`, with the native build keys that it
 * doesn't set removed (so that they aren't inherited from another root). `undefined` means "unset".
 */
export function getNativeBuildEnv(rootDir: string, options: NativeBuildOptions = {}, platform: string = process.platform, arch: string = process.arch, nodeVersion: string = process.versions.node): Record<string, string | undefined> {
	const config = readNativeBuildConfig(rootDir);
	const values: Record<(typeof nativeBuildKeys)[number], string | undefined> = {
		disturl: config?.disturl,
		target: config?.target,
		ms_build_id: config?.msBuildId,
		runtime: config?.runtime,
		build_from_source: config?.buildFromSource === undefined ? undefined : String(config.buildFromSource),
		force_process_config: config?.forceProcessConfig && platform === 'darwin' ? 'true' : undefined,
	};
	const result: Record<string, string | undefined> = Object.fromEntries(nativeBuildKeys.map(key => [`npm_config_${key}`, values[key]]));

	if (options.hostArch) {
		result.npm_config_arch = arch;
	}

	if (options.runningNodeTarget) {
		result.npm_config_target = nodeVersion;
	}

	return result;
}

/**
 * Applies {@link getNativeBuildEnv} to `env` (`undefined` removes a variable).
 */
export function applyNativeBuildEnv(env: NodeJS.ProcessEnv, rootDir: string, options: NativeBuildOptions = {}, platform: string = process.platform, arch: string = process.arch, nodeVersion: string = process.versions.node): NodeJS.ProcessEnv {
	for (const [key, value] of Object.entries(getNativeBuildEnv(rootDir, options, platform, arch, nodeVersion))) {
		if (value === undefined) {
			delete env[key];
		} else {
			env[key] = value;
		}
	}
	return env;
}

/**
 * Removes the native build variables inherited from another install (for example the root
 * Electron settings, when postinstall installs `build`).
 */
export function clearNativeBuildEnv(env: NodeJS.ProcessEnv): NodeJS.ProcessEnv {
	for (const key of nativeBuildKeys) {
		delete env[`npm_config_${key}`];
	}
	return env;
}
