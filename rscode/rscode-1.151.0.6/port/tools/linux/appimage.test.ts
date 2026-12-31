import { expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fakeFolder, stable } from './fixture.ts';

// Exercise the pinned runtime without FUSE or a display. The packager downloads it from GitHub.
const skip = process.platform !== 'linux' || !Bun.which('mksquashfs') || !Bun.which('zsyncmake');
for (const [version, channel] of [['3.0.0', 'latest'], ['3.0.1-insider', 'latest-pre']]) {
	test.skipIf(skip)(`AppImage update metadata and zsync for ${channel}`, async () => {
		const dir = mkdtempSync(join(tmpdir(), 'appimage-'));
		try {
			const folder = join(dir, 'AppDir');
			fakeFolder(folder, stable);
			const desktop = `${stable.linuxDesktopName}.desktop`;
			const original = '[Desktop Entry]\nName=KnoxCoder\nIcon=knoxcoder\n\n[Desktop Action new-empty-window]\nName=New Empty Window\n';
			writeFileSync(join(folder, desktop), original);
			const name = `KnoxCoder-${version}-linux-${process.arch}.AppImage`;
			const image = join(dir, name);
			await Bun.$`${join(import.meta.dir, 'appimage')} ${folder} knoxcoder ${image} ${version}`.quiet();
			const info = await Bun.$`${image} --appimage-updateinformation`.text();
			expect(info.trim()).toBe(`gh-releases-zsync|knoxchat|knoxcoder|${channel}|KnoxCoder-*-linux-${process.arch}.AppImage.zsync`);
			await Bun.$`${image} --appimage-extract`.cwd(dir).quiet();
			expect(readFileSync(join(dir, 'squashfs-root', '.DirIcon'))).toEqual(readFileSync(join(folder, 'knoxcoder.png')));
			const entry = readFileSync(join(dir, 'squashfs-root', desktop), 'utf8').split('[Desktop Action')[0];
			expect(entry.split('\n')).toEqual(expect.arrayContaining([
				'X-AppImage-Name=KnoxCoder',
				`X-AppImage-Version=${version}`,
				`X-AppImage-Arch=${process.arch === 'arm64' ? 'aarch64' : 'x86_64'}`,
				'X-AppImage-Homepage=https://github.com/knoxchat/knoxcoder',
				'X-AppImage-UpdateURL=https://github.com/knoxchat/knoxcoder',
			]));
			expect(readFileSync(join(folder, desktop), 'utf8')).toBe(original);
			const headers = readFileSync(`${image}.zsync`, 'latin1').split('\n\n')[0].split('\n');
			expect(headers).toContain(`Filename: ${name}`);
			expect(headers).toContain(`URL: ${name}`);
			expect(headers).toContain(`SHA-1: ${createHash('sha1').update(readFileSync(image)).digest('hex')}`);
		} finally {
			rmSync(dir, { recursive: true, force: true });
		}
	}, 60_000);
}
