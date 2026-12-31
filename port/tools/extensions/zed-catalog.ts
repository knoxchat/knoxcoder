#!/usr/bin/env bun
// Manual refresh only. Requires gh. Review source, authorship, licenses and hashes in the diff before committing.
// bun port/tools/extensions/zed-catalog.ts [additional-theme-id ...]
import { $ } from 'bun';
import { strict as assert } from 'node:assert';
import { join } from 'node:path';

const path = join(import.meta.dir, '../../../native/crates/exthost/src/stores/zed/catalog.json');
const current: { id: string }[] = await Bun.file(path).json();
const ids = [...new Set([...current.map(row => row.id), ...process.argv.slice(2)])].sort();

type Entry = { path: string; type: string; sha: string; mode: string };

async function tree(repo: string, ref: string): Promise<{ sha: string; tree: Entry[] }> {
	const result = await $`gh api --hostname github.com ${'repos/' + repo + '/git/trees/' + ref + '?recursive=1'}`.json();
	assert(!result.truncated, repo);
	return result;
}

async function raw(repo: string, revision: string, file: string) {
	const url = `https://raw.githubusercontent.com/${repo}/${revision}/${file}`;
	const response = await fetch(url, { redirect: 'error' });
	assert(response.ok, `${url} returned ${response.status}`);
	return response.bytes();
}

// Resolve both the version and the gitlink from the same registry snapshot.
const registry = 'zed-industries/extensions';
const commit = (await $`gh api --hostname github.com repos/zed-industries/extensions/commits/main --jq .sha`.text()).trim();
assert(/^[a-f0-9]{40}$/.test(commit));
const snapshot = await tree(registry, commit);
const decode = (bytes: Uint8Array) => new TextDecoder('utf-8', { fatal: true }).decode(bytes);
const index = Bun.TOML.parse(decode(await raw(registry, commit, 'extensions.toml'))) as Record<string, { submodule: string; version: string }>;
const modules = decode(await raw(registry, commit, '.gitmodules')).split(/^\[submodule /m);
console.log(registry, commit);

async function refresh(id: string) {
	const entry = index[id];
	assert(entry?.submodule === 'extensions/' + id, id);
	const link = snapshot.tree.find(item => item.path === entry.submodule);
	assert(link?.type === 'commit' && /^[a-f0-9]{40}$/.test(link.sha), id);
	const revision = link.sha;
	const section = modules.find(text => text.match(/^\s*path\s*=\s*(\S+)/m)?.[1] === entry.submodule);
	const repository = section?.match(/^\s*url\s*=\s*(\S+)/m)?.[1].replace(/\.git$/, '');
	const repo = repository?.match(/^https:\/\/github\.com\/([\w-]+\/[\w-][\w.-]*)$/)?.[1];
	assert(repo, id);
	const source = await tree(repo, revision);
	const names = source.tree.filter(item => item.path.startsWith('themes/') || ['LICENSE', 'extension.toml'].includes(item.path));
	const files: Record<string, string> = {};
	let variants = 0;
	let manifest;
	for (const { path, mode } of names) {
		assert(mode === '100644' && /^(LICENSE|extension\.toml|themes\/[\w.-]+\.json)$/.test(path), id + '/' + path);
		const bytes = await raw(repo, revision, path);
		files[path] = new Bun.CryptoHasher('sha256').update(bytes).digest('hex');
		const text = decode(bytes);
		if (path === 'LICENSE') {
			assert(text.startsWith('MIT License') && text.includes('Permission is hereby granted'), id);
		} else if (path === 'extension.toml') {
			manifest = Bun.TOML.parse(text);
			assert(Object.keys(manifest).every(key => ['id', 'name', 'description', 'version', 'repository', 'schema_version', 'authors'].includes(key)), id);
		} else {
			const { themes } = Bun.JSONC.parse(text);
			assert(Array.isArray(themes) && themes.length > 0, path);
			variants += themes.length;
		}
	}
	assert(files.LICENSE && variants && manifest?.id === id && manifest.version === entry.version && manifest.schema_version === 1 && manifest.repository === repository, id);
	const { name, version, description, schema_version } = manifest;
	assert(typeof name === 'string' && typeof description === 'string', id);
	console.log(id, version, variants);
	// Credit the repository account without copying personal contact details.
	return { id, name, version, description, authors: [repo.split('/')[0]], repository, revision, schema_version, provides: ['themes'], files };
}

const rows = [];
for (const id of ids) {
	rows.push(await refresh(id));
}
await Bun.write(path, JSON.stringify(rows, null, 2) + '\n');
