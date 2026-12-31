// Emits native/crates/app/src/icon_registry.json from the upstream sources: each registered icon id with the id of
// its default (iconRegistry.ts `IconDefaults` as a ThemeIcon), for registerIcon calls and codicons registered over
// another codicon (codicons.ts `register('dialog-error', 'error')`). A font character ends the walk (null).
import { Glob } from 'bun';
import { join } from 'node:path';
import { vscodeSrc } from '../lib/vscode-src.ts';

const codiconIds = new Map<string, string>();
const defaults: Record<string, string> = {};
// codiconsUtil.ts `_codiconFontCharacters`: each id's code point, a re-registered id keeping its first position.
const fontCharacters = new Map<string, string>();
// The ids registered with a code point of their own, not over another codicon.
const ownCharacters = new Map<string, string>();
for (const file of ['src/vs/base/common/codiconsLibrary.ts', 'src/vs/base/common/codicons.ts']) {
	const source = await Bun.file(join(vscodeSrc, file)).text();
	for (const [, name, id, code, alias] of source.matchAll(/(\w+): register\('([\w-]+)', (0x[0-9a-fA-F]+|'([\w-]+)')\)/g)) {
		codiconIds.set(name, id);
		fontCharacters.set(id, alias ? fontCharacters.get(alias)! : code);
		if (alias) {
			defaults[id] = alias;
		} else {
			ownCharacters.set(id, code);
		}
	}
}

const calls: { id: string; target: string }[] = [];
const variables = new Map<string, string>();
for await (const file of new Glob('src/vs/**/*.ts').scan(vscodeSrc)) {
	if (file.includes('/test/')) {
		continue;
	}
	const source = await Bun.file(join(vscodeSrc, file)).text();
	for (const [, variable, id, target] of source.matchAll(/(?:const (\w+)\s*=\s*)?registerIcon\(\s*'([\w-]+)',\s*([\w.]+)/g)) {
		calls.push({ id, target });
		if (variable) {
			variables.set(variable, id);
		}
	}
}
let skipped = 0;
for (const { id, target } of calls) {
	const codicon = target.startsWith('Codicon.') ? codiconIds.get(target.slice('Codicon.'.length)) : variables.get(target);
	// registerIcon over a codicon's own id returns the codicon (iconRegistry.ts `registerIcon` keeps an existing id).
	if (codicon === id) {
		continue;
	}
	if (codicon) {
		defaults[id] = codicon;
	} else {
		skipped++;
	}
}
const registry = { ...Object.fromEntries([...fontCharacters.keys()].map(id => [id, null])), ...defaults };
const sorted = Object.fromEntries(Object.entries(registry).sort(([a], [b]) => a.localeCompare(b)));
await Bun.write('native/crates/app/src/icon_registry.json', JSON.stringify(sorted, null, '\t') + '\n');
console.log(`${Object.keys(sorted).length} icons, ${skipped} registerIcon calls without a resolvable default`);

// iconPicker.ts `getPickableIcons`: the codicons but `blank` and the glyphs of the small and compact variants
// (`excludedCodiconCharacters`, 1.151.0; "compact" of `layout-density-compact` names the density), the first id of
// each font character.
const excludedCharacters = new Set<string>();
for (const [id, code] of ownCharacters) {
	if (id !== 'layout-density-compact' && /(^|-)(?:small|compact)($|-)/.test(id)) {
		excludedCharacters.add(code);
	}
}
const seen = new Set<string>();
const picker: string[] = [];
for (const [id, code] of fontCharacters) {
	if (id !== 'blank' && !excludedCharacters.has(code) && !seen.has(code)) {
		seen.add(code);
		picker.push(id);
	}
}
await Bun.write('native/crates/app/src/icon_picker.json', JSON.stringify(picker, null, '\t') + '\n');
console.log(`${picker.length} picker icons`);

// workbench iconSelectBox.ts `getIconSearchTerms`: codiconsMetadata.ts' terms of each codicon id's code point.
const metadata = await Bun.file(join(vscodeSrc, 'src/vs/base/common/codiconsMetadata.ts')).text();
const termsByCode = new Map<string, string[]>();
for (const [, code, terms] of metadata.matchAll(/'\\\\([0-9a-f]+)': \[(.*)\],/g)) {
	termsByCode.set(code, JSON.parse(`[${terms.replaceAll(/'((?:[^'\\]|\\.)*)'/g, (_, term: string) => JSON.stringify(term.replaceAll("\\'", "'")))}]`));
}
const searchTerms: Record<string, string[]> = {};
for (const [id, code] of [...fontCharacters].sort(([a], [b]) => a.localeCompare(b))) {
	const terms = termsByCode.get(Number(code).toString(16));
	if (terms) {
		searchTerms[id] = terms;
	}
}
await Bun.write('native/crates/app/src/icon_search_terms.json', JSON.stringify(searchTerms) + '\n');
console.log(`${termsByCode.size} code points with search terms, ${Object.keys(searchTerms).length} ids`);
