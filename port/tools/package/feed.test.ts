import { expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { copyKnoxResources, copyLicenses, crateNotices, displayVersion, writeFeedEntries } from './app-files.ts';
import { expected } from '../release/prepare-release.ts';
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
		['linux-x64', 'KnoxCoder-3.0.0-linux-x64.tar.gz'], ['linux-arm64', 'KnoxCoder-3.0.0-linux-arm64.tar.gz'],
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

// This app has another bundle id there, so Squirrel.Mac in 2.x would download it every hour and refuse it.
test.skipIf(!existsSync(reader))('KnoxCoder 2.x on macOS opens the download in the browser', async () => {
	const v2 = await import(reader);
	const query = v2.platformToGitHubAssetQuery('darwin-arm64');
	const { packages, feeds } = expected('3.0.0', 'darwin-arm64');
	const assets = [...packages, ...Object.keys(feeds).map(target => `latest-${target}.json`)].map(name => ({ name, browser_download_url: `${product.updateUrl}/download/v3.0.0/${name}` }));
	expect(assets.map(asset => asset.name)).toContain('latest-macos-arm64.json');
	expect(assets.map(asset => asset.name)).not.toContain(v2.squirrelFeedAssetName(query));
	const release = { tag_name: 'v3.0.0', assets };
	expect(v2.selectSquirrelFeedUrl(release, query)).toBeUndefined();
	expect(v2.githubReleaseToUpdate(release, query)).toMatchObject({ productVersion: '3.0.0', url: `${product.updateUrl}/download/v3.0.0/KnoxCoder-3.0.0-darwin-arm64.zip` });
});

test("a package holds KnoxCoder's license and RSCode's license and notice", () => inTemp(dir => {
	copyLicenses(dir);
	const read = (file: string) => readFileSync(join(dir, file), 'utf8');
	expect(read('LICENSE.txt')).toContain('GNU GENERAL PUBLIC LICENSE');
	expect(read('LICENSE.vscode.txt')).toContain('Microsoft Corporation');
	expect(read('licenses/rscode/LICENSE.txt')).toContain('Apache License');
	expect(read('licenses/rscode/NOTICE.txt')).toStartWith('RSCode\n');
}));

test("a package holds Knox's grammars", () => inTemp(async dir => {
	const packages = [{ name: 'tree-sitter-rust', version: '1.0.0', languages: ['rust'] }];
	const copy = () => copyKnoxResources(join(dir, 'app'), join(dir, 'grammars'), packages);
	await Bun.write(join(dir, 'grammars/tree-sitter-rust.wasm'), 'wasm');
	expect(copy).toThrow('tree-sitter-rust.LICENSE missing. "bun port/tools/package/knox-grammars.ts"');
	await Bun.write(join(dir, 'grammars/tree-sitter-rust.LICENSE'), 'MIT');
	copy();
	expect(readdirSync(join(dir, 'app/knox/tree-sitter'))).toEqual(['tree-sitter-rust.wasm']);
}));

test('the notices name every crate that is linked, and each license once', () => inTemp(async dir => {
	const registry = 'registry+https://example.com';
	const crate = (name: string, source: string | null = registry) => ({ id: name, name, version: '1.0.0', license: 'MIT', repository: `https://example.com/${name}`, source, manifest_path: join(dir, name, 'Cargo.toml') });
	const dep = (pkg: string, kind: string | null = null) => ({ pkg, dep_kinds: [{ kind }] });
	for (const name of ['one', 'two', 'bare', 'linked', 'named', 'builder']) {
		await Bun.write(join(dir, name, 'Cargo.toml'), '');
	}
	await Bun.write(join(dir, 'one/LICENSE-MIT'), 'the shared text');
	await Bun.write(join(dir, 'two/COPYING'), 'the shared text');
	// As git makes a link, and as it writes one where it may not.
	await Bun.write(join(dir, 'LICENSE-APACHE'), 'the text of the repository');
	symlinkSync('../LICENSE-APACHE', join(dir, 'linked/LICENSE-APACHE'));
	await Bun.write(join(dir, 'named/LICENSE-APACHE'), '../LICENSE-APACHE');
	const notices = crateNotices('app', {
		packages: [crate('app', null), crate('ours', null), crate('one'), crate('two'), crate('bare'), crate('linked'), crate('named'), crate('builder')],
		resolve: { nodes: [
			{ id: 'app', deps: [dep('ours'), dep('one'), dep('builder', 'build')] },
			{ id: 'ours', deps: [dep('two'), dep('bare'), dep('linked'), dep('named')] },
			{ id: 'one', deps: [dep('two')] },
			...['two', 'bare', 'linked', 'named', 'builder'].map(id => ({ id, deps: [] })),
		] },
	});
	expect(notices.split('the shared text')).toHaveLength(2);
	expect(notices).toContain('one 1.0.0 (MIT) https://example.com/one\ntwo 1.0.0 (MIT) https://example.com/two');
	expect(notices).toContain('bare 1.0.0 (MIT)');
	expect(notices).toContain('linked 1.0.0 (MIT) https://example.com/linked\nnamed 1.0.0 (MIT) https://example.com/named\n\n\nthe text of the repository');
	expect(notices).not.toMatch(/builder|ours|app /);
}));
