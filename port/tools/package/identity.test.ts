import { expect, test } from 'bun:test';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { homepage, identity, knoxcoderSrc, license } from './identity.ts';

const read = (path: string) => JSON.parse(readFileSync(path, 'utf8'));
const v2 = join(knoxcoderSrc, 'product.json');
const port = read(join(import.meta.dir, '../../product.json'));

test.skipIf(!existsSync(v2))('a package has the names and ids of KnoxCoder 2.x', () => {
	const old = read(v2);
	for (const [key, value] of Object.entries(identity)) {
		expect([key, value]).toEqual([key, old[key]]);
	}
	for (const key of ['nameShort', 'nameLong', 'applicationName', 'dataFolderName', 'sharedDataFolderName', 'darwinBundleIdentifier', 'linuxDesktopName', 'linuxIconName', 'urlProtocol', 'licenseName']) {
		expect([key, port[key]]).toEqual([key, old[key] ?? port[key]]);
	}
	expect(old.updateUrl).toBe(homepage);
	expect(port.updateUrl).toBe(`${homepage}/releases`);
	const manifest = read(join(knoxcoderSrc, 'package.json'));
	expect(license).toBe(manifest.license);
	expect(Bun.semver.order(port.knoxcoderVersion, manifest.version)).toBe(1);
});
