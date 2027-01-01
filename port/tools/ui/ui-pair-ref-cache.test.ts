import { expect, test } from 'bun:test';
import { cpSync, mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { referenceCacheKey } from './ui-pair-ref-cache.ts';

test('the reference cache key follows the fixture, theme, run env and reference build, not the port', () => {
	const scratch = mkdtempSync(join(tmpdir(), 'ref-cache-test-'));
	const root = join(scratch, 'root');
	cpSync('port/fixtures/workspace', join(root, 'port/fixtures/workspace'), { recursive: true });
	cpSync('port/tools/reference/ref-user-data.ts', join(root, 'port/tools/reference/ref-user-data.ts'));
	mkdirSync(join(root, 'native/target/release'), { recursive: true });
	writeFileSync(join(root, 'native/target/release/knoxcoder'), 'port 1');
	const steps = join(scratch, 'steps.json');
	writeFileSync(steps, '[{ "shot": "a" }]');
	const ref = join(scratch, 'ref');
	mkdirSync(join(ref, '.build/electron/Code - OSS.app/Contents/MacOS'), { recursive: true });
	writeFileSync(join(ref, '.build/electron/Code - OSS.app/Contents/MacOS/Code - OSS'), 'electron');
	writeFileSync(join(ref, '.build/electron/version'), '37.0.0');
	writeFileSync(join(ref, 'product.json'), '{"version": "1.147.0"}');
	writeFileSync(join(ref, 'package.json'), '{}');
	const key = (theme = 'dark', env: Record<string, string> = {}) => referenceCacheKey(root, steps, theme, env, ref);

	const base = key();
	expect(key()).toBe(base);
	writeFileSync(join(root, 'native/target/release/knoxcoder'), 'port 2');
	expect(key()).toBe(base);

	expect(key('light')).not.toBe(base);
	expect(key('dark', { FILE: 'src/main.ts' })).not.toBe(base);
	writeFileSync(join(root, 'port/fixtures/workspace/README.md'), 'changed');
	const changedWorkspace = key();
	expect(changedWorkspace).not.toBe(base);
	writeFileSync(steps, '[{ "shot": "b" }]');
	const changedSteps = key();
	expect(changedSteps).not.toBe(changedWorkspace);
	writeFileSync(join(ref, 'product.json'), '{"version": "1.148.0"}');
	expect(key()).not.toBe(changedSteps);
});
