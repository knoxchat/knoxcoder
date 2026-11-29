/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

/**
 * npm 11+ rejects node-gyp keys in `.npmrc`. Install-root `.npmrc` files set
 * `node-options=--import` this module so `install` / `rebuild` scripts still
 * see `npm_config_runtime` / `npm_config_target` from `package.json#nativeBuild`.
 * Keep this dependency-free: it loads before `npm i` has finished.
 */
import fs from 'fs';
import path from 'path';

interface NativeBuildManifest {
	readonly runtime?: string;
	readonly target?: string;
	readonly disturl?: string;
	readonly msBuildId?: string;
	readonly buildFromSource?: boolean;
	readonly forceProcessConfig?: boolean;
}

function readNativeBuild(dir: string | undefined): NativeBuildManifest | undefined {
	if (!dir) {
		return undefined;
	}
	try {
		const pkg = JSON.parse(fs.readFileSync(path.join(dir, 'package.json'), 'utf8')) as { nativeBuild?: unknown };
		if (pkg.nativeBuild && typeof pkg.nativeBuild === 'object' && !Array.isArray(pkg.nativeBuild)) {
			return pkg.nativeBuild as NativeBuildManifest;
		}
	} catch {
		return undefined;
	}
	return undefined;
}

if (!process.versions.electron) {
	const event = process.env.npm_lifecycle_event;
	const command = process.env.npm_command;
	const isInstallScript = event === 'install' || event === 'rebuild';
	const isTestHarness = !event && !command;
	if (isInstallScript || isTestHarness) {
		const config = readNativeBuild(process.env.INIT_CWD) || readNativeBuild(process.env.PWD) || readNativeBuild(process.cwd());
		if (config) {
			if (config.disturl) {
				process.env.npm_config_disturl = String(config.disturl);
			}
			if (config.runtime) {
				process.env.npm_config_runtime = String(config.runtime);
			}
			if (config.msBuildId) {
				process.env.npm_config_ms_build_id = String(config.msBuildId);
			}
			if (config.buildFromSource !== undefined) {
				process.env.npm_config_build_from_source = String(config.buildFromSource);
			}
			if (config.target) {
				process.env.npm_config_target = String(config.target);
			} else {
				process.env.npm_config_target = process.versions.node;
				process.env.npm_config_arch = process.arch;
			}
			if (config.forceProcessConfig && process.platform === 'darwin') {
				process.env.npm_config_force_process_config = 'true';
			} else {
				delete process.env.npm_config_force_process_config;
			}
		}
	}
}
