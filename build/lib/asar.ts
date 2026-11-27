/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import path from 'path';
import { through } from './streams.ts';
import pickle from 'chromium-pickle-js';
import asarFilesystem from '@electron/asar/lib/filesystem.js';
import VinylFile from 'vinyl';
import { minimatch } from 'minimatch';

// Pin @electron/asar@3.2.1 in both root and build/package.json. gulp resolves this
// file from build/node_modules. asar 3.4.x exports a named `Filesystem` (so
// `new default()` throws) and changed insertFile to take a stream generator,
// which would scramble the archive.
const Filesystem = typeof asarFilesystem === 'function'
	? asarFilesystem
	: (asarFilesystem as unknown as { Filesystem: typeof asarFilesystem }).Filesystem;

const UTF8_REPLACEMENT = Buffer.from([0xef, 0xbf, 0xbd]);

/**
 * Gulp 5 / vinyl-fs 4 default to UTF-8. Invalid sequences become U+FFFD
 * (`EF BF BD`), which turns Mach-O `.node` files into `data` and Electron
 * fails at `dlopen` with "slice is not valid mach-o file".
 */
export function assertNativeBinaryNotUtf8Corrupted(relativePath: string, contents: Buffer): void {
	const normalized = relativePath.replaceAll('\\', '/');
	const base = normalized.slice(normalized.lastIndexOf('/') + 1);
	const isNative = /\.(?:node|dylib|so(?:\.\d+)*)$/i.test(base)
		|| base === 'rg'
		|| base === 'spawn-helper';
	if (!isNative) {
		return;
	}
	if (contents.length >= 3 && contents.subarray(0, 3).equals(UTF8_REPLACEMENT)) {
		throw new Error(`Native binary looks UTF-8-corrupted (Gulp 5 default encoding). Read it with encoding:false: ${relativePath}`);
	}
}

export function createAsar(folderPath: string, unpackGlobs: string[], skipGlobs: string[], duplicateGlobs: string[], destFilename: string): NodeJS.ReadWriteStream {

	const shouldUnpackFile = (file: VinylFile): boolean => {
		for (let i = 0; i < unpackGlobs.length; i++) {
			if (minimatch(file.relative, unpackGlobs[i], { dot: true })) {
				return true;
			}
		}
		return false;
	};

	const shouldSkipFile = (file: VinylFile): boolean => {
		for (const skipGlob of skipGlobs) {
			if (minimatch(file.relative, skipGlob)) {
				return true;
			}
		}
		return false;
	};

	// Files that should be duplicated between
	// node_modules.asar and node_modules
	const shouldDuplicateFile = (file: VinylFile): boolean => {
		for (const duplicateGlob of duplicateGlobs) {
			if (minimatch(file.relative, duplicateGlob)) {
				return true;
			}
		}
		return false;
	};

	const filesystem = new Filesystem(folderPath);
	const out: Buffer[] = [];

	// Keep track of pending inserts. asar's Filesystem.insertFile assigns
	// `offset` then `await`s integrity hashing before incrementing `offset`.
	// Concurrent inserts therefore race and scramble file contents in the
	// archive (e.g. package.json bytes replaced by another file). Serialize
	// every insert so offsets stay in lockstep with `out.push` order.
	let pendingInserts = 0;
	let onFileInserted = () => { pendingInserts--; };
	let insertChain: Promise<void> = Promise.resolve();

	// Do not insert twice the same directory
	const seenDir: { [key: string]: boolean } = {};
	const insertDirectoryRecursive = (dir: string) => {
		if (seenDir[dir]) {
			return;
		}

		let lastSlash = dir.lastIndexOf('/');
		if (lastSlash === -1) {
			lastSlash = dir.lastIndexOf('\\');
		}
		if (lastSlash !== -1) {
			insertDirectoryRecursive(dir.substring(0, lastSlash));
		}
		seenDir[dir] = true;
		filesystem.insertDirectory(dir);
	};

	const insertDirectoryForFile = (file: string) => {
		let lastSlash = file.lastIndexOf('/');
		if (lastSlash === -1) {
			lastSlash = file.lastIndexOf('\\');
		}
		if (lastSlash !== -1) {
			insertDirectoryRecursive(file.substring(0, lastSlash));
		}
	};

	const insertFile = (relativePath: string, stat: { size: number; mode: number }, shouldUnpack: boolean) => {
		insertDirectoryForFile(relativePath);
		pendingInserts++;
		// Do not pass `onFileInserted` directly because it gets overwritten below.
		// Create a closure capturing `onFileInserted`.
		insertChain = insertChain
			.catch(() => undefined)
			.then(() => filesystem.insertFile(relativePath, shouldUnpack, { stat: stat }, {}))
			.then(() => onFileInserted(), () => onFileInserted());
	};

	return through(function (file) {
		if (file.isDirectory()) {
			return;
		}
		if (!file.stat?.isFile() || !file.isBuffer()) {
			throw new Error(`unknown item in stream!`);
		}
		const contents = file.contents;
		if (!Buffer.isBuffer(contents)) {
			throw new Error(`unknown item in stream!`);
		}
		assertNativeBinaryNotUtf8Corrupted(file.relative, contents);
		if (shouldSkipFile(file)) {
			this.push(new VinylFile({
				base: '.',
				path: file.path,
				stat: file.stat,
				contents: file.contents
			}));
			return;
		}
		if (shouldDuplicateFile(file)) {
			this.push(new VinylFile({
				base: '.',
				path: file.path,
				stat: file.stat,
				contents: file.contents
			}));
		}
		const shouldUnpack = shouldUnpackFile(file);
		insertFile(file.relative, { size: file.contents.length, mode: file.stat.mode }, shouldUnpack);

		if (shouldUnpack) {
			// The file goes outside of xx.asar, in a folder xx.asar.unpacked
			const relative = path.relative(folderPath, file.path);
			this.push(new VinylFile({
				base: '.',
				path: path.join(destFilename + '.unpacked', relative),
				stat: file.stat,
				contents: file.contents
			}));
		} else {
			// The file goes inside of xx.asar
			out.push(file.contents);
		}
	}, function () {

		const finish = () => {
			{
				const headerPickle = pickle.createEmpty();
				headerPickle.writeString(JSON.stringify(filesystem.header));
				const headerBuf = headerPickle.toBuffer();

				const sizePickle = pickle.createEmpty();
				sizePickle.writeUInt32(headerBuf.length);
				const sizeBuf = sizePickle.toBuffer();

				out.unshift(headerBuf);
				out.unshift(sizeBuf);
			}

			const contents = Buffer.concat(out);
			out.length = 0;

			this.push(new VinylFile({
				base: '.',
				path: destFilename,
				contents: contents
			}));
			this.push(null);
		};

		// Call finish() only when all file inserts have finished...
		if (pendingInserts === 0) {
			finish();
		} else {
			onFileInserted = () => {
				pendingInserts--;
				if (pendingInserts === 0) {
					finish();
				}
			};
		}
	}) as unknown as NodeJS.ReadWriteStream;
}
