import { expect, test } from 'bun:test';
import { findKeyRefs, flag, flatten, jsonEntry, keyBeingTyped, keysFor, keysToOffer, languageName, placeInLayout, walkSymbols, withDefaultFirst } from './lib.js';

/** The first message key of each reference, without i18next's fallbacks. */
const keys = (text: string, language = 'typescriptreact') => findKeyRefs(text, language).map(ref => ref.keys[0]);

test('next-intl: aliases resolve to their own namespace', () => {
	const text = `
const t = useTranslations('auth')
const tc = useTranslations('common')
const td = useTranslate()
t('services.title'); tc('table.actions'); td('sms.form.max_chars', { max: 1 })
t.rich('a.b', {}); t.has("c"); obj.t('skip'); format('skip'); t(\`tpl.\${x}\`)`;
	expect(keys(text)).toEqual(['auth.services.title', 'common.table.actions', 'sms.form.max_chars', 'auth.a.b', 'auth.c']);
});

test('next-intl: the nearest binding above wins and calls before any binding are skipped', () => {
	const text = `t('none')
function A() { const t = useTranslations('a'); t('x') }
function B() { const t = await getTranslations({ locale, namespace: 'b.sub' }); t('y') }
const t3 = useTranslations(); t3('root.key')`;
	expect(keys(text)).toEqual(['a.x', 'b.sub.y', 'root.key']);
});

test('a namespace the file does not spell out is skipped, not reported as missing', () => {
	expect(keys("const t = useTranslations(NS); t('x')")).toEqual([]);
	expect(keys("const t = await getTranslations({ locale, namespace }); t('x')")).toEqual([]);
	expect(keys("const { t } = useTranslation(NS); t('x')")).toEqual([]);
	expect(keys("const t = await getTranslations({ locale }); t('x')")).toEqual(['x']);
});

test('i18next: namespaces, key prefixes and Trans', () => {
	const text = `
const { t } = useTranslation('shop'); t('cart.title'); t('common:ok'); t('Note: read me'); t('sum', { ns: 'math' })
const { t: tp, i18n } = useTranslation(['forms', 'shop'], { keyPrefix: 'login' }); tp('email')
const { t: page } = await useTranslation(lng, 'home'); page('hero')
i18next.t('errors:404')
<Trans i18nKey="welcome" t={tp} /> <Trans i18nKey="bye" ns="mail"> <Trans i18nKey="plain">`;
	expect(keys(text)).toEqual(['shop.cart.title', 'common.ok', 'shop.Note: read me', 'math.sum', 'forms.login.email', 'home.hero', 'errors.404', 'forms.login.welcome', 'mail.bye', 'plain']);
});

test('i18next: a key stands for its default namespaces and plural forms', () => {
	const [ref] = findKeyRefs("const [t] = useTranslation(); t('item', { count })", 'typescript');
	for (const key of ['item', 'item_other', 'item_one', 'translation.item', 'common.item_few']) {
		expect(ref.keys).toContain(key);
	}
	expect(findKeyRefs("const t = useTranslations(); t('item')", 'typescript')[0].keys).toEqual(['item']);
});

test('vue-i18n: a template above its script, $t, components and directives', () => {
	const text = `<template>
<h1 :title="t('home.tip')">{{ $t('home.title') }}</h1> <i18n-t keypath="home.terms" tag="p"> <p v-t="'home.lead'" />
</template>
<script setup>const { t } = useI18n(); t('home.toast')</script>`;
	expect(keys(text, 'vue')).toEqual(['home.tip', 'home.title', 'home.terms', 'home.lead', 'home.toast']);
	expect(keys("i18n.global.t('nav.home'); this.$tc('car', 2)", 'typescript')).toEqual(['nav.home', 'car']);
	expect(keys("const { t } = useI18n({ messages: { en: { a: 'A' } } }); t('a')", 'typescript')).toEqual([]);
	expect(keys("<template>{{ $t('own') }}</template><i18n>{}</i18n>", 'vue')).toEqual([]);
});

test('react-intl: ids of components, formatMessage and defineMessages', () => {
	const text = `
<FormattedMessage
	id="app.title" defaultMessage="Title" />
intl.formatMessage({ id: 'app.greeting' }, { name })
defineMessages({ save: { id: 'app.save', description: 'A button', defaultMessage: 'Save' } })
const route = { id: 'settings', description: 'Not a message' }`;
	expect(keys(text)).toEqual(['app.title', 'app.greeting', 'app.save']);
});

test('svelte-i18n: the stores', () => {
	const text = `{$_('page.title')} {$t('page.lead')} {$format({ id: 'page.end' })}`;
	expect(keys(text, 'svelte')).toEqual(['page.title', 'page.lead', 'page.end']);
	expect(keys("$_('page.title')", 'javascript')).toEqual([]);
});

test('Angular: pipes, attributes, services and the Transloco directive', () => {
	const html = `<p translate="intro.lead" title="{{ 'intro.tip' | translate:{ n: 1 } }}">{{ 'intro.end' | transloco }}</p>
<code translate="no"></code>
<ng-container *transloco="let t; read: 'admin'">{{ t('users') }}</ng-container>`;
	expect(keys(html, 'html')).toEqual(['intro.lead', 'intro.tip', 'intro.end', 'admin.users']);
	const code = `
constructor(private translate: TranslateService, http: HttpClient) {}
transloco = inject(TranslocoService)
run() { this.translate.instant('a.b'); this.transloco.selectTranslate('c.d'); http.get('/api') }`;
	expect(keys(code, 'typescript')).toEqual(['a.b', 'c.d']);
});

test('offsets cover the key inside the quotes', () => {
	const text = "const t = useTranslations('ns'); t('hello')";
	const [ref] = findKeyRefs(text, 'typescript');
	expect(text.slice(ref.start, ref.end)).toBe('hello');
});

test('the key typed at the cursor', () => {
	const typed = (text: string, language = 'typescriptreact') => keyBeingTyped(text, text.length, language);
	expect(typed("const t = useTranslations('auth')\nt('login.")).toEqual({ typed: 'login.', prefixes: ['auth'] });
	expect(typed('<FormattedMessage id="app.')).toEqual({ typed: 'app.', prefixes: [''] });
	expect(typed("const t = useTranslations('auth')\nx('a")).toBeUndefined();
	expect(typed("const t = useTranslations('auth')\nt('done')")).toBeUndefined();
});

test('offers keys below the prefix, i18next namespaces and one entry per plural', () => {
	const file = (prefix: string, values: [string, string][]) => ({ prefix, values: new Map(values) });
	const shop = file('shop', [['shop.cart.title', 'Cart'], ['shop.item_one', '1 item'], ['shop.item_other', '{{count}} items']]);
	expect([...keysToOffer({ prefixes: ['shop'], i18next: true }, shop)]).toEqual([['cart.title', 'Cart'], ['item', '1 item']]);
	expect([...keysToOffer({ prefixes: [''], i18next: true }, shop).keys()]).toEqual(['shop:cart.title', 'shop:item']);
	expect([...keysToOffer({ prefixes: ['shop.cart'] }, shop).keys()]).toEqual(['title']);
	expect([...keysToOffer({ prefixes: [''] }, shop).keys()]).toEqual(['shop.cart.title', 'shop.item_one', 'shop.item_other']);
});

test('flatten records leaves, their groups and FormatJS descriptors', () => {
	const values = new Map();
	const groups = new Set();
	flatten({ a: { b: 'B', c: ['x'] }, 'app.save': { defaultMessage: 'Save', description: 'A button' } }, 'ns', values, groups);
	expect([...values]).toEqual([['ns.a.b', 'B'], ['ns.a.c.0', 'x'], ['ns.app.save', 'Save']]);
	expect([...groups]).toEqual(['ns', 'ns.a', 'ns.a.c']);
});

test('the locale and namespace of a message file', () => {
	expect(placeInLayout('messages/en.json')).toEqual({ locale: 'en', prefix: '' });
	expect(placeInLayout('public/locales/pt-BR/common.json')).toEqual({ locale: 'pt-BR', prefix: 'common' });
	expect(placeInLayout('src/i18n/locales/zh_Hant.json')).toEqual({ locale: 'zh_Hant', prefix: '' });
	expect(placeInLayout('src/assets/i18n/admin/en.json')).toEqual({ locale: 'en', prefix: 'admin' });
	expect(placeInLayout('test/messages/chat.json')).toBeUndefined();
	expect(placeInLayout('lang/app/settings.json')).toBeUndefined();
	expect(placeInLayout('texts/staging/home.json', 'texts')).toEqual({ locale: 'staging', prefix: 'home' });
});

test('a plural form a language does not use is not missing in it', () => {
	const known = ['item_one', 'item_other', 'step_one'];
	expect(keysFor('ja', known)).toEqual(['item_other', 'step_one']);
	expect(keysFor('pl', known)).toEqual(known);
	expect(keysFor('not a tag', known)).toEqual(known);
});

test('the default locale goes first, matched by name, then by language', () => {
	expect(withDefaultFirst(['pl', 'en', 'de'], 'pl')).toEqual(['pl', 'de', 'en']);
	expect(withDefaultFirst(['pl_PL', 'en_US'], 'pl')).toEqual(['pl_PL', 'en_US']);
	expect(withDefaultFirst(['pl', 'en'], 'pl-PL')).toEqual(['pl', 'en']);
	expect(withDefaultFirst(['pt-PT', 'pt-BR', 'en'], 'pt-BR')).toEqual(['pt-BR', 'en', 'pt-PT']);
	expect(withDefaultFirst(['en', 'de'], 'pl')).toEqual(['de', 'en']);
});

test('a language is named in itself, with its variant in parentheses and its flag', () => {
	expect(['pl', 'en-US', 'pl_PL', 'pt-BR', 'not a tag'].map(languageName)).toEqual(['Polski', 'English (US)', 'Polski (Polska)', 'Português (Brasil)', 'not a tag']);
	expect(['pl', 'en', 'pt-BR', 'zh_TW', 'uk', 'fil'].map(flag)).toEqual(['🇵🇱', '🇺🇸', '🇧🇷', '🇹🇼', '🇺🇦', '']);
});

test('jsonEntry nests missing groups at the indent of their depth', () => {
	expect(jsonEntry(['number'], 'Numer "1"', '\t', 2)).toBe('"number": "Numer \\"1\\""');
	expect(jsonEntry(['search', 'number'], 'Numer', '  ', 1)).toBe('"search": {\n    "number": "Numer"\n  }');
});

test('walks nested and flat message files', () => {
	const symbol = (name: string, children: unknown[] = []) => ({ name, children });
	const nested = [symbol('auth', [symbol('title')])];
	expect(walkSymbols(nested, ['auth', 'title'])).toMatchObject({ symbol: { name: 'title' }, depth: 2, rest: [] });
	expect(walkSymbols(nested, ['auth', 'form', 'email'])).toMatchObject({ symbol: { name: 'auth' }, depth: 1, rest: ['form', 'email'] });
	const flat = [symbol('auth.title')];
	expect(walkSymbols(flat, ['auth', 'title'])).toMatchObject({ symbol: { name: 'auth.title' }, rest: [] });
	expect(walkSymbols(flat, ['auth', 'email'])).toMatchObject({ depth: 0, rest: ['auth.email'] });
});
