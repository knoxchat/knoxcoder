/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { describe, it } from 'node:test';
import { assertNativeBinaryNotUtf8Corrupted, createAsar } from './asar.ts';

const require = createRequire(import.meta.url);

describe('createAsar', () => {
	it('resolves the pinned @electron/asar whose Filesystem is a constructor', () => {
		assert.equal(require('@electron/asar/package.json').version, '3.2.1');
		const stream = createAsar('.', [], [], [], 'node_modules.asar');
		assert.equal(typeof stream.pipe, 'function');
		stream.end();
	});

	it('rejects gulp UTF-8 replacement native addons', () => {
		const corrupted = Buffer.from([0xef, 0xbf, 0xbd, 0xef, 0xbf, 0xbd]);
		assert.throws(
			() => assertNativeBinaryNotUtf8Corrupted('build/Release/pty.node', corrupted),
			/UTF-8-corrupted/
		);
	});

	it('accepts Mach-O native addons', () => {
		const macho = Buffer.from([0xcf, 0xfa, 0xed, 0xfe, 0x0c, 0x00, 0x00, 0x01]);
		assert.doesNotThrow(() => assertNativeBinaryNotUtf8Corrupted('build/Release/pty.node', macho));
		assert.doesNotThrow(() => assertNativeBinaryNotUtf8Corrupted('bin/darwin-arm64/rg', macho));
	});
});
