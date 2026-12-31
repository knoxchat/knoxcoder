import { expect, test } from 'bun:test';
import { isEnvFile, typedName, variableNames } from './lib.js';

test('the name typed where code reads the environment', () => {
	expect(typedName('const url = process.env.DATA', false)).toBe('DATA');
	expect(typedName('import.meta.env.', false)).toBe('');
	expect(typedName('os.environ.get("KEY', false)).toBe('KEY');
	expect(typedName('let key = std::env::var("AP', false)).toBe('AP');
	expect(typedName('os.Getenv("', false)).toBe('');
	expect(typedName('const x = process.DATA', false)).toBeUndefined();
	expect(typedName('`${', false)).toBeUndefined();
	expect(typedName('URL=http://${HO', true)).toBe('HO');
});

test('the variables of a .env file', () => {
	const text = 'export API_KEY=abc\n# COMMENTED=1\nMULTI="line one\nFAKE=inside the quotes"\nempty=\nWITH.DOT=1 # note\n';
	expect(variableNames(text)).toEqual(['API_KEY', 'MULTI', 'empty', 'WITH.DOT']);
});

test('the files dotenv reads', () => {
	expect(['.env', '.env.local', '.envrc', 'env', 'prod.env'].map(isEnvFile)).toEqual([true, true, false, false, false]);
});

test('completes dotted and dashed names inside quoted environment lookups', () => {
	const keys = variableNames('APP.CONFIG=example\nAPP-CONFIG=example\n');
	const inputs = [
		['process.env["APP.CO', 'APP.CONFIG'],
		["Deno.env.get('APP-CO", 'APP-CONFIG'],
		['os.getenv("APP.CO', 'APP.CONFIG'],
		['std::env::var("APP-CO', 'APP-CONFIG'],
	] as const;
	for (const [input, key] of inputs) {
		const typed = typedName(input, false);
		expect(typed).toBeDefined();
		expect(keys.filter(name => name.startsWith(typed!))).toEqual([key]);
	}
	expect(typedName('process.env.APP.CO', false)).toBeUndefined();
	expect(typedName('process.env.APP-CO', false)).toBeUndefined();
	expect(typedName('VALUE=http://${APP.CO', true)).toBeUndefined();
});
