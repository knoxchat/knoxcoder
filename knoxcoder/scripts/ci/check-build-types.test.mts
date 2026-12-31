/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import {
	BASELINE_PATH,
	classifyDiagnostics,
	diffAgainstBaseline,
	formatBaseline,
	normalizeDiagnostic,
	parseTscErrors,
	readBaseline,
	reportBuildTypes,
	toRepoBuildPath,
} from './check-build-types.mts';

const encodingError = 'build/gulpfile.scan.ts(81,51): error TS2353: Object literal may only specify known properties, and \'encoding\' does not exist in type \'SrcOptions\'.';
const ts7Noise = 'build/next/test/bundle.test.ts(152,104): error TS2339: Property \'transpileModule\' does not exist on type \'typeof import("/Users/knox/Desktop/github/knoxcoder/node_modules/typescript/lib/version")\'.';
const webCp = 'build/gulpfile.vscode.web.ts(46,16): error TS2304: Cannot find name \'cp\'.';

test('toRepoBuildPath strips absolute prefixes', () => {
	assert.equal(
		toRepoBuildPath('/Users/knox/Desktop/github/knoxcoder/build/gulpfile.scan.ts'),
		'build/gulpfile.scan.ts',
	);
	assert.equal(toRepoBuildPath('build/lib/asar.ts'), 'build/lib/asar.ts');
});

test('parseTscErrors keeps build/ diagnostics and drops continuation lines', () => {
	const output = [
		encodingError,
		'  Type \'T\' is not assignable to type \'TransformStream<any, any>\'.',
		webCp,
	].join('\n');
	const parsed = parseTscErrors(output);
	assert.equal(parsed.length, 2);
	assert.equal(parsed[0].file, 'build/gulpfile.scan.ts');
	assert.equal(parsed[0].code, 'TS2353');
	assert.equal(parsed[1].code, 'TS2304');
});

test('classifyDiagnostics ignores TS7 compiler-API stub noise', () => {
	const { ignored, actionable } = classifyDiagnostics([encodingError, ts7Noise, webCp].join('\n'));
	assert.equal(ignored.length, 1);
	assert.equal(actionable.length, 2);
	assert.equal(actionable[0].file, 'build/gulpfile.scan.ts');
	assert.equal(actionable[1].file, 'build/gulpfile.vscode.web.ts');
});

test('diffAgainstBaseline fails on a new diagnostic in an untouched file', () => {
	const { actionable } = classifyDiagnostics([encodingError, webCp].join('\n'));
	const baseline = readBaseline(formatBaseline(actionable.filter(d => d.file.includes('scan.ts'))));
	const diff = diffAgainstBaseline(actionable, baseline);
	assert.deepEqual(diff.added, [normalizeDiagnostic(actionable[1])]);
	assert.equal(diff.removed.length, 0);
});

test('diffAgainstBaseline treats duplicate messages as a multiset', () => {
	const { actionable } = classifyDiagnostics([encodingError, encodingError].join('\n'));
	const baseline = [normalizeDiagnostic(actionable[0])];
	const diff = diffAgainstBaseline(actionable, baseline);
	assert.equal(diff.added.length, 1);
	assert.equal(diff.added[0], baseline[0]);
});

test('reportBuildTypes passes when current matches baseline and warns when baseline shrinks', () => {
	const { actionable } = classifyDiagnostics([encodingError, webCp].join('\n'));
	const match = reportBuildTypes({
		output: [encodingError, webCp].join('\n'),
		baselineText: formatBaseline(actionable),
		status: 2,
	});
	assert.equal(match.diff.added.length, 0);
	assert.equal(match.diff.removed.length, 0);

	const shrunk = reportBuildTypes({
		output: encodingError,
		baselineText: formatBaseline(actionable),
		status: 2,
	});
	assert.equal(shrunk.diff.added.length, 0);
	assert.equal(shrunk.diff.removed.length, 1);
});

test('committed baseline file exists and is non-empty', () => {
	const text = fs.readFileSync(BASELINE_PATH, 'utf8');
	assert.ok(readBaseline(text).length > 0);
});
