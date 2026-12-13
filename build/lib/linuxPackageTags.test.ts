/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import assert from 'assert';
import { readFileSync } from 'fs';
import path from 'path';
import { suite, test } from 'node:test';
import { recommendedDeps as rpmRecommendedDependencies } from '../linux/rpm/dep-lists.ts';
import { rpmOptionalHeader } from './linuxPackageTags.ts';

const repoRoot = path.join(import.meta.dirname, '../..');

suite('linux RPM spec tags', () => {
	test('omits empty Recommends so rpmbuild does not see an empty tag', () => {
		assert.strictEqual(rpmOptionalHeader('Recommends', []), '');
		assert.strictEqual(rpmOptionalHeader('Recommends', ['', '  ']), '');
		assert.strictEqual(rpmOptionalHeader('Recommends', rpmRecommendedDependencies), '');
	});

	test('renders a Recommends header when packages are present', () => {
		assert.strictEqual(
			rpmOptionalHeader('Recommends', ['bubblewrap', 'socat']),
			'Recommends: bubblewrap, socat',
		);
	});

	test('spec template substitutes the whole Recommends line', () => {
		const spec = readFileSync(path.join(repoRoot, 'resources/linux/rpm/code.spec.template'), 'utf8');
		assert.ok(spec.includes('\n@@RECOMMENDS@@\n'));
		assert.ok(!spec.includes('Recommends: @@RECOMMENDS@@'));
	});
});
