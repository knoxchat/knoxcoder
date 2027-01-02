import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { homepage, identity } from './identity.ts';

const read = (path: string) => JSON.parse(readFileSync(path, 'utf8'));
const old = read(join(import.meta.dir, 'knoxcoder-2.json'));
const port = read(join(import.meta.dir, '../../product.json'));

test('a package has the names and ids of KnoxCoder 2.x', () => {
	const { updateUrl, ...names } = old;
	expect({ ...port, ...identity }).toMatchObject(names);
	expect(Object.keys(names)).toEqual(expect.arrayContaining(Object.keys(identity)));
	expect(updateUrl).toBe(homepage);
	expect(port.updateUrl).toBe(`${homepage}/releases`);
	expect(Bun.semver.order(port.knoxcoderVersion, '2.9999.0')).toBe(1);
});
