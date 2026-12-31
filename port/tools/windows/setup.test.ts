import { expect, test } from 'bun:test';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { knoxcoderSrc } from '../package/identity.ts';
import { vscodeSrc } from '../lib/vscode-src.ts';
import { associations } from './setup.ts';

const script = readFileSync(join(import.meta.dir, 'code.iss'), 'utf8');
const userSetup = readFileSync(join(import.meta.dir, 'user-setup'), 'utf8');

test('user-setup defines every name that code.iss uses', () => {
	const used = new Set([...script.matchAll(/\{#([A-Z]\w*)\}/g)].map(match => match[1]));
	const defined = new Set([...[...script.matchAll(/^\s*#define (\w+)/gm)].map(match => match[1]), ...[...userSetup.matchAll(/^\t\t([A-Z]\w*):/gm)].map(match => match[1])]);
	expect([...used].filter(name => !defined.has(name))).toEqual([]);
});

const upstream = join(vscodeSrc, 'build/win32/code.iss');
test.skipIf(!existsSync(upstream))('the file associations are those of KnoxCoder 2.x', () => {
	const lines = associations(readFileSync(upstream, 'utf8'));
	expect(lines).toContain('"{#RegValueName}.ts"');
	expect(lines).toContain('Software\\Classes\\{#RegValueName}SourceFile\\shell');
	expect(lines).toContain('"{app}\\resources\\app\\resources\\win32\\typescript.ico"');
	expect(lines).not.toContain('contextmenu');
	const defines = new Set([...lines.matchAll(/\{#(\w+)\}/g)].map(match => match[1]));
	expect([...defines].filter(name => !new RegExp(`#define ${name} |^\\t\\t${name}:`, 'm').test(script + userSetup))).toEqual([]);
	const v2 = join(knoxcoderSrc, 'build/win32/code.iss');
	if (existsSync(v2)) {
		expect(associations(readFileSync(v2, 'utf8'))).toBe(lines);
	}
});

const pictures = join(knoxcoderSrc, 'resources/win32');
test.skipIf(!existsSync(pictures))('the pictures and languages of the wizard exist', () => {
	for (const [, file] of script.matchAll(/\{#Art\}\\([\w-]+\.bmp)/g)) {
		expect([file, existsSync(join(pictures, file))]).toEqual([file, true]);
	}
	if (existsSync(upstream)) {
		for (const [, file] of script.matchAll(/\{#Upstream\}\\build\\win32\\i18n\\([\w.-]+\.isl)/g)) {
			expect([file, existsSync(join(vscodeSrc, 'build/win32/i18n', file))]).toEqual([file, true]);
		}
	}
});
