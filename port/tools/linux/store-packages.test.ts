import { expect, test } from 'bun:test';
import { copyFileSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fakeFolder, fakeVscodeSrc, stable } from './fixture.ts';
import { displayVersion } from '../package/app-files.ts';

const skip = ['snap', 'unsquashfs', 'flatpak', 'ostree'].some(tool => !Bun.which(tool));
for (const insider of [false, true]) {
	const branch = insider ? 'beta' : 'stable';
	test.skipIf(skip)(`Snap and Flatpak carry the ${branch} app without its archive update feed`, async () => {
		const dir = mkdtempSync(join(tmpdir(), 'store-test-'));
		try {
			const folder = join(dir, 'app');
			const product = { ...stable, updateUrl: 'https://example.org', ...(insider ? { version: stable.version + '-insider', quality: 'insider' } : {}) };
			fakeFolder(folder, product);
			fakeVscodeSrc(dir);
			copyFileSync(join(import.meta.dir, '../../AppIcon.png'), join(folder, 'knoxcoder.png'));
			const script = join(import.meta.dir, 'store-packages');
			await Bun.$`VSCODE_SRC=${dir} ${script} ${folder}`.quiet();
			const version = displayVersion(product);
			const base = join(dir, `KnoxCoder-${version}-linux-${process.arch}`);
			const file = 'resources/app/product.json';
			expect(JSON.parse(readFileSync(join(folder, file), 'utf8'))).toEqual(product);
			const snap = await Bun.$`unsquashfs -cat ${base}.snap meta/snap.yaml`.text();
			expect(snap).toContain(`version: '${version}'`);
			expect(snap).toContain(`grade: ${insider ? 'devel' : 'stable'}`);
			expect(snap).toContain('command: app/bin/knoxcoder');
			expect(await Bun.$`unsquashfs -cat ${base}.snap app/${file}`.json()).not.toHaveProperty('updateUrl');
			const repo = join(dir, 'repo');
			await Bun.$`ostree --repo=${repo} init --mode=archive`;
			await Bun.$`flatpak build-import-bundle ${repo} ${base}.flatpak`.quiet();
			const id = 'io.github.knoxchat.knoxcoder';
			const arch = (await Bun.$`flatpak --default-arch`.text()).trim();
			const ref = `app/${id}/${arch}/${branch}`;
			const flatpak = await Bun.$`ostree --repo=${repo} cat ${ref} /files/lib/knoxcoder/${file}`.json();
			expect(flatpak).not.toHaveProperty('updateUrl');
			expect(flatpak.linuxDesktopName).toBe(id);
			const desktop = await Bun.$`ostree --repo=${repo} cat ${ref} /files/share/applications/${id}.desktop`.text();
			expect(desktop).toContain('Exec=knoxcoder %F');
			expect(desktop).toContain(`Icon=${id}`);
			expect(desktop).toContain('MimeType=inode/directory;application/x-knoxcoder-workspace;');
		} finally {
			rmSync(dir, { recursive: true, force: true });
		}
	}, 30_000);
}
