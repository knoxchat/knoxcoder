/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import assert from 'assert';
import path from 'path';
import { open, stat, readdir, realpath } from 'fs/promises';
import { spawn, ExitCodeError } from '@malept/cross-spawn-promise';
import { minimatch } from 'minimatch';

const MACHO_PREFIX = 'Mach-O ';
const MACHO_64_MAGIC_LE = 0xfeedfacf;
const MACHO_UNIVERSAL_MAGIC_LE = 0xbebafeca;
const MACHO_ARM64_CPU_TYPE = new Set([
	0x0c000001,
	0x0100000c,
]);

// Files to skip during architecture validation
const FILES_TO_SKIP = [
	// ripgrep-universal: single-arch binaries in per-platform directories
	'**/node_modules/@vscode/ripgrep-universal/bin/darwin-*/**',
	'**/node_modules.asar.unpacked/@vscode/ripgrep-universal/bin/darwin-*/**',
];


function isFileSkipped(file: string): boolean {
	return FILES_TO_SKIP.some(pattern => minimatch(file, pattern));
}

async function read(file: string, buf: Buffer, offset: number, length: number, position: number) {
	let filehandle;
	try {
		filehandle = await open(file);
		await filehandle.read(buf, offset, length, position);
	} finally {
		await filehandle?.close();
	}
}

function isExpectedDarwinNative(file: string): boolean {
	const name = path.basename(file);
	if (name === 'windows.node') {
		return false;
	}
	return name.endsWith('.node') || name === 'rg' || name === 'spawn-helper';
}

async function checkMachOFiles(appPath: string) {
	const visited = new Set();
	const invalidFiles: string[] = [];
	const corruptedNatives: string[] = [];
	const header = Buffer.alloc(8);
	const traverse = async (p: string) => {
		p = await realpath(p);
		if (visited.has(p)) {
			return;
		}
		visited.add(p);

		const info = await stat(p);
		if (info.isSymbolicLink()) {
			return;
		}
		if (info.isFile()) {
			let fileOutput = '';
			try {
				fileOutput = await spawn('file', ['--brief', '--no-pad', p]);
			} catch (e) {
				if (e instanceof ExitCodeError) {
					/* silently accept error codes from "file" */
				} else {
					throw e;
				}
			}
			if (isExpectedDarwinNative(p) && !fileOutput.startsWith(MACHO_PREFIX) && !/^(PE32|ELF)/.test(fileOutput)) {
				corruptedNatives.push(p);
			}
			if (fileOutput.startsWith(MACHO_PREFIX)) {
				console.log(`Verifying architecture of ${p}`);
				await read(p, header, 0, 8, 0);
				const header_magic = header.readUInt32LE();
				if (header_magic === MACHO_64_MAGIC_LE) {
					const cpu_type = header.readUInt32LE(4);
					if (!MACHO_ARM64_CPU_TYPE.has(cpu_type)) {
						invalidFiles.push(p);
					}
				} else if (header_magic === MACHO_UNIVERSAL_MAGIC_LE) {
					invalidFiles.push(p);
				}
			}
		}

		if (info.isDirectory()) {
			for (const child of await readdir(p)) {
				await traverse(path.resolve(p, child));
			}
		}
	};
	await traverse(appPath);
	return { invalidFiles, corruptedNatives };
}

const archToCheck = process.argv[2];
assert(process.env['APP_PATH'], 'APP_PATH not set');
assert(archToCheck === 'arm64', `Invalid architecture ${archToCheck} to check; KnoxCoder macOS builds are darwin-arm64 only`);
checkMachOFiles(process.env['APP_PATH']).then(({ invalidFiles, corruptedNatives }) => {
	const actualInvalidFiles = invalidFiles.filter(file => !isFileSkipped(file));
	const actualCorrupted = corruptedNatives.filter(file => !isFileSkipped(file));
	if (actualCorrupted.length > 0) {
		console.error('\x1b[31mThese native binaries are not valid Mach-O (often Gulp 5 UTF-8 corruption):\x1b[0m');
		actualCorrupted.forEach(file => console.error(`\x1b[31m${file}\x1b[0m`));
		process.exit(1);
	}
	if (actualInvalidFiles.length > 0) {
		console.error('\x1b[31mThese files are built for the wrong architecture:\x1b[0m');
		actualInvalidFiles.forEach(file => console.error(`\x1b[31m${file}\x1b[0m`));
		process.exit(1);
	} else {
		console.log('\x1b[32mAll files are valid\x1b[0m');
	}
}).catch(err => {
	console.error(err);
	process.exit(1);
});
