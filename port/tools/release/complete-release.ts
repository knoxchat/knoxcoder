#!/usr/bin/env bun
// Completes a published release on GitHub, whoever uploaded its files (docs/packaging.md "What a release needs"):
//   port/tools/release/complete-release.ts v<version>
// The workflow "Complete a release" runs it when a release is published. The macOS app is built on a Mac, and uploaded by hand it is
// neither in SHA256SUMS nor in the notes. This lists every package of the release in both, and adds the feed entry of this app for
// macOS when only the one of 2.x was uploaded. It replaces no package and no feed entry. It fails when it finds a package that is not the
// one that SHA256SUMS listed, and when something is missing that it cannot make.
import { appendFileSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { must, repo, repository, taggedCommit } from './github.ts';
import { expected, platforms, sorted, sumLines, withDownloads, wrongEntry } from './prepare-release.ts';

const tag = process.argv[2] ?? '';
const version = tag.slice(1);
if (!/^v(?:[3-9]|[1-9]\d+)\.\d+\.\d+$/.test(tag)) {
	throw new Error(`"${tag}" is not the tag of a release of KnoxCoder 3 or later, such as v3.0.0`);
}
const release: { draft: boolean; html_url: string; body: string | null; assets: { name: string; digest: string | null }[] } = JSON.parse(await must('api', `repos/${repository}/releases/tags/${tag}`));
if (release.draft) {
	throw new Error(`${tag} is a draft: draft-release.ts adds to it`);
}
const commit = await taggedCommit(tag);
const isPackage = (name: string) => name.startsWith('KnoxCoder-');
// GitHub computes the digest of each file that it gets.
const sums = sorted(release.assets.filter(asset => isPackage(asset.name)).map(({ name, digest }): [string, string] => {
	const sum = /^sha256:([0-9a-f]{64})$/.exec(digest ?? '')?.[1];
	if (!sum) {
		throw new Error(`GitHub has no SHA-256 of ${name}`);
	}
	return [name, sum];
}));
if (!sums.size) {
	throw new Error(`${tag} has no packages`);
}

const dir = mkdtempSync(join(tmpdir(), 'knoxcoder-release-'));
const problems: string[] = [];
const done: string[] = [];
try {
	const names = release.assets.map(asset => asset.name);
	if (names.some(name => name === 'SHA256SUMS' || name.startsWith('latest-'))) {
		await must('release', 'download', tag, ...repo, '--pattern', 'SHA256SUMS', '--pattern', 'latest-*.json', '--dir', dir);
	}
	const read = (name: string) => existsSync(join(dir, name)) ? readFileSync(join(dir, name), 'utf8') : undefined;

	const listed = read('SHA256SUMS') ?? '';
	const replaced = listed.split('\n').map(line => line.trim().split(/\s+\*?/)).filter(([sum, name]) => sums.has(name) && sums.get(name) !== sum).map(([, name]) => name);
	if (replaced.length) {
		throw new Error(`SHA256SUMS lists other files than the release has: ${replaced.join(', ')}. When you replaced them on purpose, delete SHA256SUMS from the release and run this again.`);
	}

	const uploads: string[] = [];
	const write = (name: string, text: string) => {
		writeFileSync(join(dir, name), text);
		uploads.push(join(dir, name));
		done.push(`${name} ${names.includes(name) ? 'is complete now' : 'is added'}`);
	};
	for (const platform of platforms) {
		const { packages, feeds } = expected(version, platform);
		problems.push(...packages.filter(name => !sums.has(name)).map(name => `${name} is missing`));
		const wrong = new Map(Object.entries(feeds).map(([target, file]) => {
			const text = read(`latest-${target}.json`);
			const entry = text && JSON.parse(text);
			return [target, !entry ? 'is missing' : wrongEntry(entry, version, file, sums.get(file) ?? '') ?? (entry.version === commit ? undefined : `was built from ${entry.version}, not from ${commit}`)];
		}));
		// Both entries for macOS are of one build: they name the same app, once with the bundle id of 2.x and once with its own.
		const own = platform.replace('darwin-', 'macos-');
		if (own !== platform && wrong.get(own) === 'is missing' && !wrong.get(platform) && sums.has(feeds[own])) {
			const entry = JSON.parse(read(`latest-${platform}.json`)!);
			write(`latest-${own}.json`, `${JSON.stringify({ ...entry, url: entry.url.replace(feeds[platform], feeds[own]), sha256hash: sums.get(feeds[own]) }, null, '\t')}\n`);
			wrong.delete(own);
		}
		problems.push(...[...wrong].filter(([, what]) => what).map(([target, what]) => `latest-${target}.json ${what}`));
	}
	if (sumLines(sums) !== listed) {
		write('SHA256SUMS', sumLines(sums));
	}
	if (uploads.length) {
		await must('release', 'upload', tag, ...repo, '--clobber', ...uploads);
	}
	const body = (release.body ?? '').replaceAll('\r\n', '\n').trim();
	const notes = withDownloads(version, body, sums).trim();
	if (notes !== body) {
		const file = join(dir, 'notes.md');
		writeFileSync(file, `${notes}\n`);
		await must('release', 'edit', tag, ...repo, '--notes-file', file);
		done.push('The downloads and the sums in the notes are complete now');
	}
} finally {
	rmSync(dir, { recursive: true, force: true });
}
const report = [`${release.html_url} has ${sums.size} packages, all in SHA256SUMS.`, ...done.length ? done : ['Nothing had to be added.'], ...problems];
console.log(report.join('\n'));
if (process.env.GITHUB_STEP_SUMMARY) {
	appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${report.map(line => `- ${line}`).join('\n')}\n`);
}
if (problems.length) {
	console.error(`::error::${tag} is not complete: ${problems.join('; ')}`);
	process.exit(1);
}
