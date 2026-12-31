import { expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { copyKnoxResources, copyLicenses, displayVersion, writeFeedEntries } from './app-files.ts';
import { knoxcoderSrc } from './identity.ts';

const product = { version: '1.151.0', knoxcoderVersion: '3.0.0', release: 6, quality: 'stable', commit: 'abc', date: '2026-12-31T10:00:00.000Z', updateUrl: 'https://github.com/knoxchat/knoxcoder/releases' };
const insider = { ...product, version: '1.151.0-insider', quality: 'insider' };

async function inTemp(run: (dir: string) => Promise<void> | void) {
	const dir = mkdtempSync(join(tmpdir(), 'feed-test-'));
	try {
		await run(dir);
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
}

test("users see KnoxCoder's version, not VS Code's", () => {
	expect(displayVersion(product)).toBe('3.0.0');
	expect(displayVersion(insider)).toBe('3.0.0-insider');
});

test('a release writes both feeds, a pre-release only its own', () => inTemp(async dir => {
	const archive = join(dir, 'KnoxCoder-3.0.0-win32-x64-user-setup.exe');
	writeFileSync(archive, 'setup');
	await writeFeedEntries(archive, product, 'win32-x64-user');
	expect(readdirSync(dir).filter(name => name.endsWith('.json')).sort()).toEqual(['latest-win32-x64-user-prerelease.json', 'latest-win32-x64-user.json']);
	const entry = JSON.parse(readFileSync(join(dir, 'latest-win32-x64-user.json'), 'utf8'));
	expect(entry).toEqual({
		url: 'https://github.com/knoxchat/knoxcoder/releases/download/v3.0.0/KnoxCoder-3.0.0-win32-x64-user-setup.exe',
		name: '3.0.0', version: 'abc', productVersion: '3.0.0', sha256hash: createHash('sha256').update('setup').digest('hex'),
		// update.rs `parse_feed` takes the same version with a later timestamp for a newer build.
		timestamp: Date.parse(product.date), notes: 'KnoxCoder 3.0.0', pub_date: product.date,
	});
	await writeFeedEntries(archive, insider, 'win32-x64-user');
	expect(existsSync(join(dir, 'latest-win32-x64-user.json'))).toBe(false);
	expect(JSON.parse(readFileSync(join(dir, 'latest-win32-x64-user-prerelease.json'), 'utf8')).productVersion).toBe('3.0.0-insider');
}));

// 2.x's own reader, while its source is in the repository.
const reader = join(knoxcoderSrc, 'src/vs/platform/update/common/githubReleaseUpdate.ts');
test.skipIf(!existsSync(reader))('KnoxCoder 2.x asks for these feeds and finds the update in them', () => inTemp(async dir => {
	const v2 = await import(reader);
	for (const [target, file] of [
		['linux-x64', 'KnoxCoder-3.0.0-linux-x64.tar.gz'], ['linux-arm64', 'KnoxCoder-3.0.0-linux-arm64.tar.gz'], ['darwin-arm64', 'KnoxCoder-3.0.0-darwin-arm64.zip'],
		['win32-x64-user', 'KnoxCoder-3.0.0-win32-x64-user-setup.exe'], ['win32-x64-system', 'KnoxCoder-3.0.0-win32-x64-system-setup.exe'], ['win32-x64-archive', 'KnoxCoder-3.0.0-win32-x64.zip'],
	]) {
		writeFileSync(join(dir, file), file);
		await writeFeedEntries(join(dir, file), product, target);
		const query = v2.platformToGitHubAssetQuery(target);
		const feed = v2.createGitHubLatestFeedUrl('https://github.com/knoxchat/knoxcoder', query);
		expect(feed).toBe(`${product.updateUrl}/latest/download/latest-${target}.json`);
		const url = `${product.updateUrl}/download/v3.0.0/${file}`;
		const update = v2.squirrelFeedToUpdate(JSON.parse(readFileSync(join(dir, `latest-${target}.json`), 'utf8')));
		expect(update).toMatchObject({ productVersion: '3.0.0', url });
		expect(v2.isCurrentVersionLatest('2.3.6', update.productVersion)).toBe(false);
		// Without the feed it picks the asset by its name.
		const assets = [file, file.replace(/x64|arm64/, 'other'), 'SHA256SUMS'].map(name => ({ name, browser_download_url: `${product.updateUrl}/download/v3.0.0/${name}` }));
		expect(v2.githubReleaseToUpdate({ tag_name: 'v3.0.0', assets }, query).url).toBe(url);
	}
}));

test("a package holds KnoxCoder's license and RSCode's license and notice", () => inTemp(dir => {
	copyLicenses(dir);
	const read = (file: string) => readFileSync(join(dir, file), 'utf8');
	expect(read('LICENSE.txt')).toContain('GNU GENERAL PUBLIC LICENSE');
	expect(read('LICENSE.vscode.txt')).toContain('Microsoft Corporation');
	expect(read('licenses/rscode/LICENSE.txt')).toContain('Apache License');
	expect(read('licenses/rscode/NOTICE.txt')).toStartWith('RSCode\n');
}));

test("a package holds Knox's grammars", () => inTemp(async dir => {
	expect(() => copyKnoxResources(join(dir, 'app'), join(dir, 'missing'))).toThrow('treeSitterGrammars.mts');
	await Bun.write(join(dir, 'grammars/tree-sitter-rust.wasm'), 'wasm');
	await Bun.write(join(dir, 'grammars/notes.txt'), 'notes');
	copyKnoxResources(join(dir, 'app'), join(dir, 'grammars'));
	expect(readdirSync(join(dir, 'app/knox/tree-sitter'))).toEqual(['tree-sitter-rust.wasm']);
}));
