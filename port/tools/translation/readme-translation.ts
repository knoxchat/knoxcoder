#!/usr/bin/env bun
// Writes the translation block of docs/coverage.md (between the `translation` markers): how many of the port's UI strings
// reach the display language, and how many of those each VS Code language pack translates.
// Needs upstream/ and the network (Open VSX); run after a change to the strings that go through app/src/nls.rs:
// bun port/tools/translation/readme-translation.ts
// Offline inventory (JSON Lines on stdout, counts on stderr, no README edits or downloads):
// bun port/tools/translation/readme-translation.ts --inventory [--pack path/to/main.i18n.json]
// Keys on missing lookups are possible matches. Review unmatched literals and registration estimates by hand.
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, relative } from 'node:path';
import { inventory, unescape, type Reference } from './translation-inventory.ts';
import { writeChart } from '../lib/readme-chart.ts';
import { readLedger } from '../ledger/ledger.ts';
import { vscodeSrc } from '../lib/vscode-src.ts';

const root = join(import.meta.dir, '../../..');
if (import.meta.main) {
	const version = JSON.parse(readFileSync(join(vscodeSrc, 'package.json'), 'utf8')).version;
	// build/lib/i18n.ts `defaultLanguages` then `extraLanguages`, by their language pack ids.
	const packIds = ['zh-hant', 'zh-hans', 'ja', 'ko', 'de', 'fr', 'es', 'ru', 'it', 'pt-BR', 'tr', 'cs', 'pl'];

	const index = upstreamIndex();
	const app = join(root, 'native/crates/app/src');
	const reference = JSON.parse(readFileSync(join(app, 'command_palette/reference-commands.json'), 'utf8'));
	const sources = files(app, '.rs')
		.filter(file => !/(^|\/)tests?(\.rs|\/)|_tests\.rs$|\/(scroll_frame_time|retained_check)\.rs$/.test(relative(app, file)))
		.sort()
		.map(file => ({ file: relative(root, file).replaceAll('\\', '/'), text: readFileSync(file, 'utf8') }));
	const args = Bun.argv.slice(2);
	if (args.length && !(args[0] === '--inventory' && (args.length === 1 || (args.length === 3 && args[1] === '--pack')))) {
		throw new Error('Usage: bun port/tools/translation/readme-translation.ts [--inventory [--pack path/to/main.i18n.json]]');
	}
	const pack = args[2] && JSON.parse(readFileSync(args[2], 'utf8')).contents;
	if (args[2] && !pack) throw new Error('Expected a language pack with contents');
	const sites = inventory(index, reference, readLedger().units, sources, pack);
	if (args.length) {
		const counts = new Map<string, number>();
		for (const site of sites) {
			console.log(JSON.stringify(site));
			counts.set(site.status, (counts.get(site.status) ?? 0) + 1);
		}
		const routed = (counts.get('lookup') ?? 0) + (counts.get('missing pack entry') ?? 0);
		console.error(JSON.stringify({ counts: Object.fromEntries(counts), lookups: [routed, routed + (counts.get('missing lookup') ?? 0)],
			pack: pack ? [counts.get('lookup') ?? 0, routed] : undefined }));
		process.exit(0);
	}
	const { matched, routed, review } = coverage(sites);
	const distinct = distinctStrings(sites);
	const lookedUp = [...distinct.values()].filter(string => string.routed).length;
	const packs = await Promise.all(packIds.map(languagePack));

	const rows = packs.map(pack => ({
		label: pack.name,
		done: coverage(sites, pack.contents).translated,
		total: routed.length,
	}));
	writeChart('translation', { label: 'UI sites that check the language pack', done: routed.length, total: matched },
		'Sites with a nonempty entry among those that check the pack', rows);
	const lines = [
		`![RSCode checks the language pack at ${routed.length} of ${matched} detected UI sites.](../port/assets/translation.svg)`,
		'',
		`A command in the palette and the same command in a menu count separately. Of ${distinct.size} distinct English messages, ${lookedUp} have at least one lookup. A pack entry can keep the English wording.`,
		'',
		'<details><summary>Language packs and counting method</summary>',
		'',
		`The [offline inventory](../port/tools/translation/readme-translation.ts) compares the core UI with VS Code ${version}. It skips extension text and parts marked removed or inapplicable. It flags ${matched - routed.length} possible missing lookups and excludes ${review} unmatched strings pending review. Run \`bun port/tools/translation/readme-translation.ts --inventory\` to see each use.`,
		'',
		...packs.map((pack, i) => `- ${pack.name} (\`${pack.locale}\`, v${pack.version}) · ${rows[i].done} of ${routed.length} sites`),
		'',
		'</details>',
	];

	const readmePath = join(root, 'docs/coverage.md');
	const readme = readFileSync(readmePath, 'utf8');
	const start = '<!-- translation:start -->';
	const end = '<!-- translation:end -->';
	if (!readme.includes(start) || !readme.includes(end)) {
		throw new Error(`docs/coverage.md has no ${start} ... ${end} block`);
	}
	writeFileSync(readmePath, readme.slice(0, readme.indexOf(start) + start.length) + '\n' + lines.join('\n') + '\n' + readme.slice(readme.indexOf(end)));
}

// English message to its `localize` calls, as app/build.rs indexes src/vs.
function upstreamIndex() {
	const src = join(vscodeSrc, 'src');
	function* sources() {
		for (const file of files(join(src, 'vs'), '.ts').sort()) {
			const module = relative(src, file).replace(/\.ts$/, '').replaceAll('\\', '/');
			yield [module, readFileSync(file, 'utf8')] as const;
		}
	}
	return indexMessages(sources());
}

// The LocalizeInfo object may put the translator comment before the key (debug.contribution.ts).
export function indexMessages(sources: Iterable<readonly [string, string]>) {
	const call = /\blocalize2?\(\s*(?:'([^']+)'|"([^"]+)"|\{(?:[^{}]|\{[^{}]*\})*?\bkey\s*:\s*['"]([^'"]+)['"](?:[^{}]|\{[^{}]*\})*\})\s*,\s*(?:"((?:[^"\\\n]|\\.)*)"|'((?:[^'\\\n]|\\.)*)'|`((?:[^`\\]|\\.)*)`)/g;
	const messages = new Map<string, { module: string; key: string }[]>();
	for (const [module, source] of sources) {
		for (const match of source.matchAll(call)) {
			const key = match[1] ?? match[2] ?? match[3];
			const message = unescape(match[4] ?? match[5] ?? match[6]);
			const keys = messages.get(message) ?? [];
			keys.push({ module, key });
			messages.set(message, keys);
		}
	}
	return messages;
}

// Keep each lookup tied to its own keys even when another surface uses the same English default.
export function coverage(sites: ReturnType<typeof inventory>, pack?: Record<string, Record<string, string>>) {
	const routed = sites.filter(site => site.status === 'lookup' || site.status === 'missing pack entry');
	const matched = routed.length + sites.filter(site => site.status === 'missing lookup').length;
	const review = sites.filter(site => site.status === 'review').length;
	const translated = routed.filter(site => site.keys.some(({ module, key }) => !!pack?.[module]?.[key])).length;
	return { matched, routed, review, translated };
}

// The port's UI strings by English text: whether a call of app/src/nls.rs looks them up, and the keys it can find.
export function portStrings(index: ReturnType<typeof upstreamIndex>, reference: Reference, units: string[], sources: string[]) {
	return distinctStrings(inventory(index, reference, units, sources.map((text, i) => ({ file: String(i), text }))));
}

function distinctStrings(sites: ReturnType<typeof inventory>) {
	const strings = new Map<string, { routed: boolean; keys: { module: string; key: string }[] }>();
	for (const { status, english, keys } of sites) {
		if (status !== 'lookup' && status !== 'missing lookup') continue;
		const routed = status === 'lookup';
		const seen = strings.get(english);
		if (!seen || (routed && !seen.routed)) strings.set(english, { routed, keys });
	}
	return strings;
}

async function languagePack(id: string) {
	const cache = join(tmpdir(), 'rscode-language-packs');
	mkdirSync(cache, { recursive: true });
	const latest = await (await openVsx(`https://open-vsx.org/api/MS-CEINTL/vscode-language-pack-${id}`)).json();
	const vsix = join(cache, `${id}-${latest.version}.vsix`);
	if (!existsSync(vsix)) {
		writeFileSync(vsix, new Uint8Array(await (await openVsx(latest.files.download)).arrayBuffer()));
	}
	const manifest = JSON.parse(unzip(vsix, 'extension/package.json'));
	const localization = manifest.contributes.localizations[0];
	const main = localization.translations.find((translation: { id: string }) => translation.id === 'vscode').path.replace(/^\.\//, '');
	const contents: Record<string, Record<string, string>> = JSON.parse(unzip(vsix, `extension/${main}`)).contents;
	return { name: localization.localizedLanguageName, locale: localization.languageId, version: manifest.version, contents };
}

async function openVsx(url: string) {
	const response = await fetch(url);
	if (!response.ok) {
		throw new Error(`${url}: ${response.status}`);
	}
	return response;
}

function unzip(archive: string, path: string) {
	const run = Bun.spawnSync(['unzip', '-p', archive, path]);
	if (run.exitCode !== 0) {
		throw new Error(`unzip -p ${archive} ${path}: ${run.stderr}`);
	}
	return run.stdout.toString();
}

function files(folder: string, extension: string): string[] {
	const found: string[] = [];
	for (const entry of readdirSync(folder, { withFileTypes: true })) {
		const path = join(folder, entry.name);
		if (entry.isDirectory() && entry.name !== 'test') {
			found.push(...files(path, extension));
		} else if (entry.name.endsWith(extension) && !entry.name.endsWith('.d.ts')) {
			found.push(path);
		}
	}
	return found;
}
