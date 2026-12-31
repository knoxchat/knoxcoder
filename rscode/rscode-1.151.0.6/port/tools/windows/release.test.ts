import { expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { release } from './release.ts';

for (const suffix of ['', '-insider']) {
	test(`Windows release feeds hash final packages for ${suffix || 'stable'}`, async () => {
		const root = mkdtempSync(join(tmpdir(), 'win-release-'));
		try {
			const version = `3.0.0${suffix}`;
			const ref = `refs/tags/v${version}`;
			const product = { version: `1.151.0${suffix}`, knoxcoderVersion: '3.0.0', quality: suffix ? 'insider' : 'stable', commit: 'abc', date: new Date().toISOString(), updateUrl: 'https://example.org' };
			const packages = [];
			const arch = 'x64';
			await Bun.write(join(root, 'native/target', `KnoxCoder-win32-${arch}/resources/app/product.json`), JSON.stringify(product));
			const out = join(root, 'release', arch);
			for (const kind of ['archive', 'user', 'system']) {
				const file = `KnoxCoder-${version}-win32-${arch}${kind === 'archive' ? '.zip' : `-${kind}-setup.exe`}`;
				await Bun.write(join(out, file), `signed ${file}`);
				packages.push({ file, feed: join(out, `latest-win32-${arch}-${kind}`) });
			}
			await expect(release('feeds', root, 'other', ref)).rejects.toThrow('Unexpected');
			await expect(release('feeds', root, 'abc', ref + '-wrong')).rejects.toThrow('Unexpected');
			await release('feeds', root, 'abc', ref);
			for (const { file, feed } of packages) {
				const entry = await Bun.file(feed + '-prerelease.json').json();
				expect(entry.sha256hash).toBe(createHash('sha256').update(`signed ${file}`).digest('hex'));
				expect(entry.url).toBe(`${product.updateUrl}/download/v${version}/${file}`);
				const stable = Bun.file(feed + '.json');
				if (suffix) {
					expect(await stable.exists()).toBe(false);
				} else {
					expect(await stable.json()).toEqual(entry);
				}
			}
		} finally {
			rmSync(root, { recursive: true, force: true });
		}
	});
}
