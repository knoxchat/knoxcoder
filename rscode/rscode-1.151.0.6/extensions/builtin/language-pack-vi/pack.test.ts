import { expect, test } from 'bun:test';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { validTranslation } from '../../../port/tools/translation/readme-translation.ts';

const manifest = JSON.parse(readFileSync(join(import.meta.dir, 'package.json'), 'utf8'));
const localization = manifest.contributes.localizations[0];
const main = localization.translations.find((translation: { id: string }) => translation.id === 'vscode');
const contents: Record<string, Record<string, string>> = JSON.parse(readFileSync(join(import.meta.dir, main.path), 'utf8')).contents;
const translations = Object.entries(contents).flatMap(([module, keys]) => Object.entries(keys).map(([key, text]) => ({ id: `${module}#${key}`, text })));

test('the manifest contributes the vscode translations of vi', () => {
	expect(localization.languageId).toBe('vi');
	expect(localization.localizedLanguageName).toBe('Tiếng Việt');
	expect(manifest.keywords).toContain('lp-vi');
	expect(existsSync(join(import.meta.dir, main.path))).toBe(true);
	expect(translations.length).toBeGreaterThan(1500);
});

test('every translation is text with at most one mnemonic', () => {
	const broken = translations.filter(({ id, text }) => !validTranslation(id, text));
	expect(broken).toEqual([]);
});

// Common Vietnamese UI words that must not lose diacritics (ASCII-folded Vietnamese).
test('no translation drops Vietnamese diacritics on common UI words', () => {
	const dropped = /(^|[^\p{L}])(tep|thu muc|chinh sua|tim kiem|thay the|cai dat|cua so|tro giup|go loi|phim tat|bang lenh|khong gian lam viec|trinh soan thao|ban do thu nho|kiem soat nguon)(?=$|[^\p{L}])/iu;
	expect(translations.filter(({ text }) => dropped.test(text))).toEqual([]);
});
