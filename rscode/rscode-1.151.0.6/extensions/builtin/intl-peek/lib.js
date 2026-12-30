// The parts of Intl Peek that need no vscode API (lib.test.ts).

// No pattern here may scan past the next opening bracket of its own kind: an unclosed one repeated through a file
// would take time quadratic in its length.
const quotedKey = String.raw`(?<quote>['"\x60])(?<key>[^'"\x60\\\r\n$]+)\k<quote>`;
const typedKey = String.raw`['"\x60](?<key>[^'"\x60\\\r\n$]*)$`;

// What a key is looked up under: message prefixes, tried in order. i18next also takes `namespace:key` and plural forms.
const plain = { prefixes: [''] };
// The namespaces of i18next and next-i18next when the code names none.
const i18nextDefault = { prefixes: ['', 'translation', 'common'], i18next: true };
// `other` before `one`: it reads best alone. `plural` and `0` are the forms before i18next 21.
const pluralForms = ['other', 'one', 'zero', 'two', 'few', 'many', 'plural', '0'];

const join = (prefix, key) => (prefix && key ? `${prefix}.${key}` : prefix || key);

// next-intl, use-intl.
const translationsHook = /\b(?:const|let|var)\s+(?<name>[\w$]+)\s*=\s*(?:await\s+)?(?:useTranslations|getTranslations|useTranslate|createTranslator)\s*\(\s*(?:(?<q1>['"`])(?<namespace>[\w.-]*)\k<q1>|\{[^{}]*?\bnamespace\s*:\s*(?<q2>['"`])(?<option>[\w.-]*)\k<q2>|(?<unread>[^){]|\{[^{}]*?\bnamespace\b))?/g;
// i18next (react-i18next, next-i18next, next-translate) and vue-i18n.
const translationHook = /\b(?:const|let|var)\s+(?:\{(?<fields>[^{}]*)\}|\[\s*(?<first>[\w$]+)[^[\]]*\])\s*=\s*(?:await\s+)?(?<hook>useTranslation|useI18n)\s*(?:<[^()<>]*>)?\((?<args>[^()]*)\)/g;
// ngx-translate, Transloco: `private translate: TranslateService`, `translate = inject(TranslateService)`.
const service = /(?<![\w$])(?<name>[\w$]+)\s*(?::\s*|=\s*inject\(\s*)(?:TranslateService|TranslocoService)\b/g;
const translocoDirective = /\*transloco="\s*let\s+(?<name>[\w$]+)(?<rest>[^"]*)"/g;

const quoted = text => [...text.matchAll(/['"`]([^'"`$]+)['"`]/g)].map(match => match[1]);

function hookScope(hook, args) {
	if (hook === 'useI18n') {
		// A composer with its own messages does not read the message files.
		return /\bmessages\b/.test(args) ? undefined : plain;
	}
	const namespaceArgs = args.replace(/\{.*/s, '');
	const namespaces = quoted(namespaceArgs);
	// As above, a namespace in a variable.
	if (!namespaces.length && /[\w$]/.test(namespaceArgs.replace(/\b(?:undefined|null)\b/g, ''))) {
		return undefined;
	}
	const keyPrefix = /\bkeyPrefix\s*:\s*['"`]([^'"`$]+)['"`]/.exec(args)?.[1] ?? '';
	return { prefixes: (namespaces.length ? namespaces : i18nextDefault.prefixes).map(namespace => join(namespace, keyPrefix)), i18next: true };
}

function findTranslators(text) {
	const translators = [];
	for (const { index, groups } of text.matchAll(translationsHook)) {
		// A namespace in a variable: every key would read as missing.
		if (!groups.unread) {
			translators.push({ name: groups.name, index, scope: { prefixes: [groups.namespace ?? groups.option ?? ''] } });
		}
	}
	for (const { index, groups } of text.matchAll(translationHook)) {
		const field = /(?:^|,)\s*t\s*(?::\s*([\w$]+)\s*)?(?=,|$)/.exec(groups.fields?.trim() ?? '');
		const name = groups.first ?? (field && (field[1] ?? 't'));
		const scope = hookScope(groups.hook, groups.args);
		if (name && scope) {
			translators.push({ name, index, scope });
		}
	}
	for (const { index, groups } of text.matchAll(service)) {
		translators.push({ name: groups.name, index, scope: plain, service: true });
	}
	for (const { index, groups } of text.matchAll(translocoDirective)) {
		translators.push({ name: groups.name, index, scope: { prefixes: [/\b(?:read|prefix)\s*:\s*'([^']+)'/.exec(groups.rest)?.[1] ?? ''] } });
	}
	return translators.sort((a, b) => a.index - b.index);
}

// The nearest binding above wins, so two components in one file can each bind `t` to their own namespace. A Vue
// template usually stands above the script that binds its `t`.
function scopeAt(translators, name, index, language) {
	const named = translators.filter(translator => translator.name === name);
	return (named.findLast(translator => translator.index < index) ?? (language === 'vue' ? named[0] : undefined))?.scope;
}

// <Trans i18nKey="key" t={t} ns="namespace">
function transScope(translators, text, index, language) {
	const near = text.slice(Math.max(0, index - 500), index + 500);
	const at = Math.min(index, 500);
	const tag = near.slice(near.lastIndexOf('<', at), near.indexOf('>', at));
	const namespace = /\bns=\{?\s*['"]([^'"]+)/.exec(tag)?.[1];
	if (namespace) {
		return { prefixes: [namespace], i18next: true };
	}
	const name = /\bt=\{\s*([\w$]+)/.exec(tag)?.[1];
	return (name && scopeAt(translators, name, index, language)) || i18nextDefault;
}

// Where a key stands: `open` ends before its opening quote, `close` looks past its closing one.
function callPatterns(translators, text, language) {
	const names = isService => [...new Set(translators.filter(translator => !!translator.service === isService).map(translator => translator.name.replaceAll('$', '\\$')))].join('|');
	const bound = ({ index, groups }) => scopeAt(translators, groups.name, index, language);
	const [functions, services] = [names(false), names(true)];
	return [
		functions && { open: String.raw`(?<![\w$.])(?<name>${functions})(?:\.(?:rich|markup|raw|has))?\(\s*`, scope: bound },
		services && { open: String.raw`(?<![\w$])(?<name>${services})\.(?:instant|get|stream|getStreamOnTranslationChange|translate|selectTranslate|translateObject|selectTranslateObject)\(\s*`, scope: bound },
		text.includes('i18n') && { open: String.raw`(?<![\w$])(?:i18n|i18next)(?:\.global)?\.t\(\s*`, scope: () => i18nextDefault },
		text.includes('i18nKey') && { open: String.raw`\bi18nKey=\{?\s*`, scope: ({ index }) => transScope(translators, text, index, language) },
		// vue-i18n's `$t`, sveltekit-i18n's store.
		text.includes('$t') && { open: String.raw`(?<![\w$])\$(?:t|tc|te)\(\s*`, scope: () => plain },
		language === 'svelte' && { open: String.raw`(?<![\w$])\$(?:_|format|json)\(\s*(?:\{[^{}]*?\bid\s*:\s*)?`, scope: () => plain },
		text.includes('<i18n-t') && { open: String.raw`<i18n-t\b[^<>]*?\skeypath=`, scope: () => plain },
		language === 'vue' && { open: String.raw`\bv-t="`, scope: () => plain },
		text.includes('<FormattedMessage') && { open: String.raw`<FormattedMessage\b[^<>]*?\sid=\{?\s*`, scope: () => plain },
		text.includes('formatMessage') && { open: String.raw`\bformatMessage\(\s*\{[^{}]*?\bid\s*:\s*`, scope: () => plain },
		text.includes('defaultMessage') && { open: String.raw`\bid\s*:\s*`, close: String.raw`(?=,[^{}]{0,500}?\bdefaultMessage\s*:)`, scope: () => plain },
		/\|\s*trans/.test(text) && { open: '', close: String.raw`(?=\s*\|\s*(?:translate|transloco)\b)`, scope: () => plain },
		// `translate="no"` is HTML's own attribute.
		language === 'html' && { open: String.raw`\s(?:translate|transloco)=(?!"(?:yes|no)")`, scope: () => plain },
	].filter(Boolean);
}

// The message keys `key` can stand for, the first found wins.
function candidates(key, { prefixes, i18next }) {
	if (!i18next) {
		return prefixes.map(prefix => join(prefix, key));
	}
	const [, namespace, rest] = /^([\w./-]+):(\S.*)$/.exec(key) ?? [];
	const names = namespace ? [join(namespace, rest)] : prefixes.map(prefix => join(prefix, key));
	return names.flatMap(name => [name, ...pluralForms.map(form => `${name}_${form}`)]);
}

// The `ns` option of an i18next call whose key ends at `end`.
function namespaceOption(text, end) {
	return /^['"`]\s*,\s*\{[^{}]*?\bns\s*:\s*['"`]([\w./-]+)['"`]/.exec(text.slice(end, end + 300))?.[1];
}

// shortcut: a Vue file with an <i18n> block shows nothing, read the block's messages when someone needs them.
const hasOwnMessages = (text, language) => language === 'vue' && /<i18n[\s>]/.test(text);

// The keys in `text`, each with the message keys it can stand for and its offsets inside the quotes.
function findKeyRefs(text, language) {
	if (hasOwnMessages(text, language)) {
		return [];
	}
	const refs = new Map();
	const translators = findTranslators(text);
	for (const { open, close = '', scope } of callPatterns(translators, text, language)) {
		for (const match of text.matchAll(new RegExp(open + quotedKey + close, 'g'))) {
			let found = scope(match);
			if (!found) {
				continue;
			}
			const end = match.index + match[0].length - 1;
			const { key } = match.groups;
			const namespace = found.i18next && namespaceOption(text, end);
			if (namespace) {
				found = { prefixes: [namespace], i18next: true };
			}
			refs.set(end, { key, keys: candidates(key, found), start: end - key.length, end });
		}
	}
	return [...refs.values()].sort((a, b) => a.start - b.start);
}

// The part of a key typed up to `offset` and the scope it is looked up in.
function keyBeingTyped(text, offset, language) {
	if (hasOwnMessages(text, language)) {
		return undefined;
	}
	const start = Math.max(0, offset - 500);
	const before = text.slice(start, offset);
	if (!new RegExp(typedKey).test(before)) {
		return undefined;
	}
	const translators = findTranslators(text);
	for (const { open, close, scope } of callPatterns(translators, text, language)) {
		const match = close ? undefined : new RegExp(open + typedKey).exec(before);
		const found = match && scope({ index: start + match.index, groups: match.groups });
		if (found) {
			return { typed: match.groups.key, ...found };
		}
	}
	return undefined;
}

// What to offer for the messages of one file, as label to value: the keys below each prefix as the call writes them.
function keysToOffer({ prefixes, i18next }, file) {
	const offered = new Map();
	for (const prefix of prefixes) {
		for (const [key, value] of file.values) {
			if (prefix && !key.startsWith(`${prefix}.`)) {
				continue;
			}
			let label = prefix ? key.slice(prefix.length + 1) : key;
			if (i18next) {
				label = label.replace(/_(?:zero|one|two|few|many|other)$/, '');
				if (!prefix && file.prefix) {
					label = `${file.prefix}:${label.slice(file.prefix.length + 1)}`;
				}
			}
			if (!offered.has(label)) {
				offered.set(label, value);
			}
		}
	}
	return offered;
}

function flatten(node, prefix, values, groups) {
	if (typeof node !== 'object' || node === null) {
		values.set(prefix, String(node));
		return;
	}
	// FormatJS's extracted messages: { "key": { "defaultMessage": "...", "description": "..." } }.
	if (typeof node.defaultMessage === 'string') {
		values.set(prefix, node.defaultMessage);
		return;
	}
	if (prefix) {
		groups.add(prefix);
	}
	for (const [key, child] of Object.entries(node)) {
		flatten(child, join(prefix, key), values, groups);
	}
}

const localeFolders = ['locales', 'locale', 'messages', 'i18n', 'lang', 'langs', 'translations'];
const knownLanguages = new Intl.DisplayNames(['en'], { type: 'language', fallback: 'none' });

// Only names of real languages: `messages/chat.json` is no translation.
function isLocale(name) {
	try {
		return knownLanguages.of(name.replaceAll('_', '-')) !== undefined;
	} catch {
		return false;
	}
}

// `<locale>.json` holds every namespace, `<locale>/<namespace>.json` one, `<scope>/<locale>.json` is Transloco's.
function placeBelow(below, accepts) {
	const [first, ...rest] = below;
	if (accepts(first)) {
		return { locale: first, prefix: rest.join('/') };
	}
	return below.length === 2 && accepts(rest[0]) ? { locale: rest[0], prefix: first } : undefined;
}

// The locale and the namespace of the message file `path`, relative to the workspace folder.
function placeInLayout(path, localesPath) {
	const parts = path.replace(/\.json$/, '').split('/');
	if (localesPath) {
		const below = parts.slice(localesPath.split('/').filter(Boolean).length);
		return placeBelow(below, isLocale) ?? placeBelow(below, () => true);
	}
	for (let index = parts.length - 2; index >= 0; index--) {
		const place = localeFolders.includes(parts[index]) && placeBelow(parts.slice(index + 1), isLocale);
		if (place) {
			return place;
		}
	}
	return undefined;
}

// Without i18next's plural forms that `locale` does not use: `item_one` is not missing in `ja`, which has only `item_other`.
function keysFor(locale, keys) {
	if (!isLocale(locale)) {
		return keys;
	}
	const known = new Set(keys);
	const forms = new Intl.PluralRules(locale.replaceAll('_', '-')).resolvedOptions().pluralCategories;
	return keys.filter(key => {
		const [, name, form] = /^(.*)_(zero|one|two|few|many)$/.exec(key) ?? [];
		return !form || forms.includes(form) || !known.has(`${name}_other`);
	});
}

// Languages whose code is not their country's code; the rest share it (pl, de, fr, ...).
const countryOfLanguage = {
	ar: 'SA', be: 'BY', bn: 'BD', cs: 'CZ', da: 'DK', el: 'GR', en: 'US', et: 'EE', fa: 'IR', ga: 'IE',
	he: 'IL', hi: 'IN', hy: 'AM', ja: 'JP', ka: 'GE', kk: 'KZ', ko: 'KR', ms: 'MY', nb: 'NO', nn: 'NO',
	sl: 'SI', sq: 'AL', sr: 'RS', sv: 'SE', uk: 'UA', ur: 'PK', vi: 'VN', zh: 'CN',
};

function flag(locale) {
	const [language, region] = locale.split(/[-_]/);
	const country = (region?.length === 2 ? region : countryOfLanguage[language.toLowerCase()] ?? language).toUpperCase();
	if (!/^[A-Z]{2}$/.test(country)) {
		return '';
	}
	return String.fromCodePoint(...[...country].map(letter => 0x1f1a5 + letter.charCodeAt(0)));
}

// A locale from `intl-peek.localesPath` can be any folder name, so one that is not a language tag shows as is.
function languageName(locale) {
	const tag = locale.replaceAll('_', '-');
	try {
		// `style: 'short'` gives "English (US)" in both V8 and JavaScriptCore; the default differs between their ICU data.
		const name = new Intl.DisplayNames([tag], { type: 'language', languageDisplay: 'standard', style: 'short' }).of(tag);
		return name.charAt(0).toLocaleUpperCase(tag) + name.slice(1);
	} catch {
		return locale;
	}
}

// Default locale first. `pl` also matches `pl-PL` or `pl_PL` (and the other way round) when no exact name exists.
function withDefaultFirst(locales, displayLocale) {
	const language = locale => locale.split(/[-_]/)[0].toLowerCase();
	const sorted = [...locales].sort();
	const defaultLocale = sorted.find(locale => locale === displayLocale) ?? sorted.find(locale => language(locale) === language(displayLocale));
	return defaultLocale ? [defaultLocale, ...sorted.filter(locale => locale !== defaultLocale)] : sorted;
}

// One JSON property for `path`, nesting new groups for its missing parents; `depth` is the indent level of its first line.
function jsonEntry(path, value, unit, depth) {
	const name = JSON.stringify(path[0]);
	if (path.length === 1) {
		return `${name}: ${JSON.stringify(value)}`;
	}
	const child = jsonEntry(path.slice(1), value, unit, depth + 1);
	return `${name}: {\n${unit.repeat(depth + 1)}${child}\n${unit.repeat(depth)}}`;
}

// Follows `path` down a JSON document's symbols as far as it exists; a flat file's one symbol holds several parts.
function walkSymbols(symbols, path) {
	let [children, rest, symbol, depth] = [symbols, path, undefined, 0];
	while (rest.length) {
		const named = count => children.find(child => child.name === rest.slice(0, count).join('.'));
		const count = rest.findIndex((_, index) => named(index + 1)) + 1;
		if (!count) {
			break;
		}
		symbol = named(count);
		children = symbol.children;
		rest = rest.slice(count);
		depth++;
	}
	const isFlat = depth === 0 && children.some(child => child.name.includes('.'));
	return { symbol, children, depth, rest: isFlat ? [rest.join('.')] : rest };
}

module.exports = { findKeyRefs, flag, flatten, jsonEntry, keyBeingTyped, keysFor, keysToOffer, languageName, localeFolders, placeInLayout, walkSymbols, withDefaultFirst };
