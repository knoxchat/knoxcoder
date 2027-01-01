#!/usr/bin/env bun
// Puts the packages of one build into the draft release of their version on GitHub, and makes the draft when there is none
// (docs/packaging.md "What a release needs"):
//   port/tools/release/draft-release.ts <out> <dir>...
// The workflow "Build desktop apps" runs it with its artifacts. On the Mac that built and signed the app from the same commit,
// `port/tools/release/draft-release.ts <new folder> native/target` adds that app. Either can be first: SHA256SUMS and the notes then
// name the files of both. <out> is as prepare-release.ts leaves it. A person reads the draft and publishes it, never this script.
import { appendFileSync, existsSync, mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { changes, checkTicket, current, expected, find, isDated, platforms, prepare, writeSums } from './prepare-release.ts';

const repo = ['--repo', 'knoxchat/knoxcoder'];

type Draft = { isDraft: boolean; targetCommitish: string; url: string; assets: { name: string }[] };

async function gh(...args: string[]) {
	const { exitCode, stdout, stderr } = await Bun.$`gh ${args}`.quiet().nothrow();
	return { ok: exitCode === 0, text: stdout.toString(), error: stderr.toString().trim() };
}

async function must(...args: string[]) {
	const answer = await gh(...args);
	if (!answer.ok) {
		throw new Error(`gh ${args.slice(0, 3).join(' ')} failed: ${answer.error}`);
	}
	return answer.text;
}

/** The release of `tag`, a draft too. */
async function release(tag: string): Promise<Draft | undefined> {
	const answer = await gh('release', 'view', tag, ...repo, '--json', 'isDraft,targetCommitish,url,assets');
	if (!answer.ok && !answer.error.includes('release not found')) {
		throw new Error(`gh release view failed: ${answer.error}`);
	}
	return answer.ok ? JSON.parse(answer.text) : undefined;
}

/** The commit of `tag` on GitHub, when it was pushed before the packages were built. */
async function taggedCommit(tag: string): Promise<string | undefined> {
	const answer = await gh('api', `repos/knoxchat/knoxcoder/commits/refs/tags/${tag}`, '--jq', '.sha');
	if (!answer.ok && !answer.error.includes('No commit found')) {
		throw new Error(`gh api failed: ${answer.error}`);
	}
	return answer.ok ? answer.text.trim() : undefined;
}

/** The sums that the draft lists for files it has. */
async function sumsOf(tag: string, draft: Draft): Promise<[string, string][]> {
	const names = new Set(draft.assets.map(asset => asset.name));
	if (!names.has('SHA256SUMS')) {
		return [];
	}
	const dir = mkdtempSync(join(tmpdir(), 'knoxcoder-sums-'));
	try {
		await must('release', 'download', tag, ...repo, '--pattern', 'SHA256SUMS', '--dir', dir);
		const lines = readFileSync(join(dir, 'SHA256SUMS'), 'utf8').trim().split('\n').map(line => line.split('  '));
		return lines.filter(([, file]) => names.has(file)).map(([sum, file]) => [file, sum]);
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
}

const [folder, ...dirs] = process.argv.slice(2);
if (!folder || !dirs.length) {
	throw new Error('Usage: port/tools/release/draft-release.ts <out> <dir>...');
}
const out = folder.replace(/\/+$/, '');
if (existsSync(out)) {
	throw new Error(`${out} is there already: name a new folder`);
}
if (!Bun.which('gh')) {
	throw new Error('gh is missing. On a Mac: brew install gh, then gh auth login.');
}
const { version, commit, changelog } = await current();
const files = find(dirs);
// A platform with some of its packages has to have all of them: `prepare` says which are missing.
const present = platforms.filter(platform => expected(version, platform).packages.some(name => files.has(name)));
if (!present.length) {
	throw new Error(`There is no package of ${version} in ${dirs.join(', ')}`);
}
const tag = `v${version}`;
const draft = await release(tag);
if (draft && !draft.isDraft) {
	throw new Error(`${tag} is published already: ${draft.url}. Raise knoxcoderVersion in port/product.json for another release.`);
}
const tagged = await taggedCommit(tag);
if (tagged && tagged !== commit) {
	throw new Error(`${tag} is the tag of ${tagged}, these packages are of ${commit}. Build them from the tag: on GitHub choose ${tag} under "Use workflow from", on a Mac \`git checkout ${tag}\`.`);
}
// For a tag that is there already GitHub does not use the target, and can name a branch instead.
const builtFrom = draft && tagged && !/^[0-9a-f]{40}$/.test(draft.targetCommitish) ? tagged : draft?.targetCommitish;
const isSameBuild = builtFrom === commit;
if (draft && !isSameBuild && present.every(platform => platform.startsWith('darwin'))) {
	throw new Error(`The draft of ${tag} was built from ${builtFrom}, this app from ${commit}. Check out that commit and build again.`);
}
const own = await prepare(out, dirs, { version, commit, without: platforms.filter(platform => !present.includes(platform)), changelog, isDraft: true });
if (present.includes('darwin-arm64')) {
	await checkTicket(out);
}
const sums = writeSums(out, version, changes(changelog, version, true), new Map([...draft && isSameBuild ? await sumsOf(tag, draft) : [], ...own]));
const names = readdirSync(out, { withFileTypes: true }).filter(entry => entry.isFile()).map(entry => entry.name);
const paths = names.map(name => join(out, name));
const about = ['--draft', '--target', commit, '--title', `KnoxCoder ${version}`, '--notes-file', `${out}.md`];
if (draft) {
	await must('release', 'upload', tag, ...repo, '--clobber', ...paths);
	await must('release', 'edit', tag, ...repo, ...about);
} else {
	await must('release', 'create', tag, ...repo, ...about, ...paths);
}

const { url, assets } = (await release(tag))!;
const missing = platforms.filter(platform => expected(version, platform).packages.some(name => !sums.has(name)));
const older = draft && !isSameBuild ? assets.map(asset => asset.name).filter(name => !names.includes(name)) : [];
const report = [
	`The draft of KnoxCoder ${version} has ${sums.size} packages: ${url}`,
	missing.includes('darwin-arm64') ? `The macOS app is missing. On a Mac, in a checkout of ${commit}: \`./build_dmg.sh\`, then \`port/tools/release/draft-release.ts <new folder> native/target\`.` : '',
	...missing.filter(platform => !platform.startsWith('darwin')).map(platform => `There is no package for ${platform}: an installed 2.x there finds no update.`),
	older.length ? `Delete these files of an earlier build from the draft, or replace them: ${older.join(', ')}` : '',
	changelog.split('\n').some(line => line.startsWith(`## [${version}]`) && isDated(line)) ? '' : `CHANGELOG.md has no date for ${version} yet.`,
].filter(Boolean);
console.log(report.join('\n'));
if (process.env.GITHUB_STEP_SUMMARY) {
	appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${report.map(line => `- ${line}`).join('\n')}\n`);
}
