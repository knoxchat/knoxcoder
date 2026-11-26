/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import fs from 'fs';
import path from 'path';

const root = path.dirname(path.dirname(import.meta.dirname));

/**
 * The Node.js version of the server, from `remote/.npmrc` (`target` and `ms_build_id`).
 */
export interface ServerNodeVersion {
	readonly nodeVersion: string;
	readonly internalNodeVersion: string;
}

export function getServerNodeVersion(rootDir: string = root): ServerNodeVersion {
	const npmrcPath = path.join(rootDir, 'remote', '.npmrc');
	const npmrc = fs.readFileSync(npmrcPath, 'utf8');
	const nodeVersion = /^target="(.*)"$/m.exec(npmrc)?.[1];
	const internalNodeVersion = /^ms_build_id="(.*)"$/m.exec(npmrc)?.[1];
	if (!nodeVersion || !internalNodeVersion) {
		throw new Error(`remote/.npmrc must set target and ms_build_id.`);
	}
	return { nodeVersion, internalNodeVersion };
}

/**
 * Where the server's Node.js for this platform goes (see `gulp node`).
 */
export function getServerNodePath(rootDir: string = root): string {
	const node = process.platform === 'win32' ? 'node.exe' : 'node';
	return path.join(rootDir, '.build', 'node', `v${getServerNodeVersion(rootDir).nodeVersion}`, `${process.platform}-${process.arch}`, node);
}

if (import.meta.main) {
	console.log(getServerNodePath());
}
