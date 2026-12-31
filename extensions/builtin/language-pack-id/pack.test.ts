import { expect, test } from 'bun:test';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { validTranslation } from '../../../port/tools/translation/readme-translation.ts';

const manifest = JSON.parse(readFileSync(join(import.meta.dir, 'package.json'), 'utf8'));
const localization = manifest.contributes.localizations[0];
const main = localization.translations.find((translation: { id: string }) => translation.id === 'vscode');
const contents: Record<string, Record<string, string>> = JSON.parse(readFileSync(join(import.meta.dir, main.path), 'utf8')).contents;
const translations = Object.entries(contents).flatMap(([module, keys]) => Object.entries(keys).map(([key, text]) => ({ id: `${module}#${key}`, text })));

test('the manifest contributes the vscode translations of id', () => {
	expect(localization.languageId).toBe('id');
	expect(localization.localizedLanguageName).toBe('Bahasa Indonesia');
	expect(manifest.keywords).toContain('lp-id');
	expect(existsSync(join(import.meta.dir, main.path))).toBe(true);
	expect(translations.length).toBeGreaterThan(1500);
});

test('every translation is text with at most one mnemonic', () => {
	const broken = translations.filter(({ id, text }) => !validTranslation(id, text));
	expect(broken).toEqual([]);
});

// The pack was built beside the Vietnamese one; a value copied across without
// translating carries Vietnamese letters that never appear in Indonesian.
test('no value is left in Vietnamese', () => {
	const vietnamese = /[đơưăạảấầẩẫậắằẳẵặẹẻẽếềểễệỉịọỏốồổỗộớờởỡợụủứừửữựỳỵỷỹ]/iu;
	const copied = translations.filter(({ text }) => vietnamese.test(text));
	expect(copied).toEqual([]);
});
