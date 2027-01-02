#!/usr/bin/env bun
// Collects what one release on GitHub needs, and refuses packages that do not belong together (docs/packaging.md "What a release needs"):
//   port/tools/release/prepare-release.ts <out> <dir>...
// The <dir>s hold the artifacts of one run of the workflow "Build desktop apps", and what build_dmg.sh signed on a Mac.
// <out> gets the packages and the stable feed entries, SHA256SUMS, `pre-release/` with the entries of that channel, and beside it
// `<out>.md`, the release notes: the version's section of CHANGELOG.md with the downloads and their sums. Publishes nothing: it prints
// the commands that do. draft-release.ts does the same for a draft on GitHub, in two steps.
// WITHOUT=win32-arm64,... leaves out a platform that 3.x does not ship: an installed 2.x there finds no update.
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const root = join(import.meta.dir, '../../..');
const repository = 'https://github.com/knoxchat/knoxcoder';

type Entry = { url: string; version: string; productVersion: string; sha256hash: string };

/** The packages of a platform, and for each of its feed entries the package that it names. */
export function expected(version: string, platform: string) {
	const [system, arch] = platform.split('-');
	const name = `KnoxCoder-${version}-${platform}`;
	if (system === 'linux') {
		return { packages: ['.deb', '.rpm', '.pacman', '.AppImage', '.AppImage.zsync', '.tar.gz'].map(end => name + end), feeds: { [platform]: `${name}.tar.gz` } };
	}
	if (system === 'darwin') {
		// `darwin-<arch>` is the feed that 2.x asks for, which installs only an app with its own bundle id: see docs/packaging.md "Update feed".
		const for2x = `${name}-from-2.x.zip`;
		return { packages: [image, `${name}.zip`, for2x], feeds: { [`macos-${arch}`]: `${name}.zip`, [platform]: for2x } };
	}
	const [user, all, archive] = [`${name}-user-setup.exe`, `${name}-system-setup.exe`, `${name}.zip`];
	return { packages: [user, all, archive], feeds: { [`win32-${arch}-user`]: user, [`win32-${arch}-system`]: all, [`win32-${arch}-archive`]: archive } };
}

/** The disk image, which has no version in its name, as in 2.x: links to the latest release lead to it. */
export const image = 'KnoxCoder-darwin-arm64.dmg';

export const platforms = ['darwin-arm64', 'win32-x64', 'win32-arm64', 'linux-x64', 'linux-arm64'];

/** What is wrong with a feed entry, if anything. */
export function wrongEntry(entry: Entry, version: string, file: string, sha256: string): string | undefined {
	const url = `${repository}/releases/download/v${version}/${file}`;
	if (entry.productVersion !== version) {
		return `is for ${entry.productVersion}`;
	}
	if (entry.url !== url) {
		return `points at ${entry.url}`;
	}
	return entry.sha256hash === sha256 ? undefined : `has the sum of another ${file}`;
}

/** The section of `version` in the changelog. Without a date it is not finished, which only a draft may be. */
export function changes(changelog: string, version: string, isDraft = false): string {
	const sections = changelog.replaceAll('\r\n', '\n').split(/^(?=## \[)/m);
	const section = sections.find(section => section.startsWith(`## [${version}]`));
	if (!section) {
		throw new Error(`CHANGELOG.md has no section for ${version}`);
	}
	const [title, ...lines] = section.split('\n');
	if (!isDraft && !isDated(title)) {
		throw new Error(`"${title}" in CHANGELOG.md needs the date of the release: ## [${version}] - YYYY-MM-DD`);
	}
	return lines.join('\n').trim();
}

export const isDated = (title: string) => /^## \[[^\]]+\] - \d{4}-\d{2}-\d{2}$/.test(title);

const notarized = 'The macOS app is signed and notarized.';

export function notes(version: string, text: string, sums: Map<string, string>, isNotarized = sums.has(image)): string {
	const rows = [
		['macOS 13 or later', 'Apple Silicon', [image]],
		['Windows 10 or later, for you', 'x64', ['win32-x64-user-setup.exe']],
		['Windows, for all users', 'x64', ['win32-x64-system-setup.exe']],
		['Windows, without a setup', 'x64', ['win32-x64.zip']],
		['Windows on Arm', 'ARM64', ['win32-arm64-user-setup.exe', 'win32-arm64-system-setup.exe', 'win32-arm64.zip']],
		...['x64', 'arm64'].map(arch => ['Linux', arch === 'x64' ? 'x64' : 'ARM64', ['deb', 'rpm', 'pacman', 'AppImage', 'tar.gz'].map(end => `linux-${arch}.${end}`)]),
	] as [string, string, string[]][];
	const kind = (file: string) => /-(user|system)-setup\.exe$/.exec(file)?.[1] ?? file.replace(/^.*?(\.(?:tar\.gz|\w+))$/, '$1').slice(1);
	const table = rows.map(([system, arch, ends]) => {
		const links = ends.map(end => end === image ? end : `KnoxCoder-${version}-${end}`).filter(file => sums.has(file)).map(file => `[${kind(file)}](${repository}/releases/download/v${version}/${file})`);
		return links.length ? `| ${system} | ${arch} | ${links.join(' · ')} |` : undefined;
	}).filter(Boolean);
	return `${text}

## Download

| System | Processor | Files |
|---|---|---|
${table.join('\n')}

The setups for Windows are not signed yet, so Windows can warn of an unknown publisher: compare the sum of the file first.${isNotarized ? ` ${notarized}` : ''}

<details>
<summary>SHA-256 sums</summary>

| File | SHA-256 |
|---|---|
${[...sums].map(([file, sum]) => `| \`${file}\` | \`${sum}\` |`).join('\n')}

</details>
`;
}

/** `body`, the notes of a release that a person may have edited, with the downloads and sums of `sums`. All other text stays. */
export function withDownloads(version: string, body: string, sums: Map<string, string>): string {
	const [title, end] = ['\n## Download\n', '</details>'];
	const text = body.replaceAll('\r\n', '\n');
	const start = text.lastIndexOf(title);
	const stop = start < 0 ? -1 : text.indexOf(end, start);
	// Nobody checked the ticket of an app that was uploaded by hand: only notes that say it already go on saying it.
	const own = notes(version, text.slice(0, start < 0 ? undefined : start).trim(), sums, text.includes(notarized));
	const rest = stop < 0 ? '' : text.slice(stop + end.length).trim();
	return own + (rest && `\n${rest}\n`);
}

export async function sha256(file: string) {
	const hasher = new Bun.CryptoHasher('sha256');
	for await (const part of Bun.file(file).stream()) {
		hasher.update(part);
	}
	return hasher.digest('hex');
}

/** What the names of the artifacts with packages begin with in .github/workflows/build-desktop.yml. */
export const artifacts = 'knoxcoder-';

/** Every file under the folders by its name. */
export function find(dirs: string[]): Map<string, string[]> {
	const files = new Map<string, string[]>();
	const walk = (dir: string, depth: number) => {
		for (const entry of readdirSync(dir, { withFileTypes: true })) {
			const path = join(dir, entry.name);
			if (entry.isDirectory()) {
				// `native/target` holds the packages beside the folders of cargo: only artifacts are one level deeper.
				if (depth === 0 && entry.name.startsWith(artifacts)) {
					walk(path, 1);
				}
			} else if (/^(KnoxCoder-|latest-)/.test(entry.name)) {
				files.set(entry.name, [...files.get(entry.name) ?? [], path]);
			}
		}
	};
	dirs.forEach(dir => walk(dir, 0));
	return files;
}

export async function prepare(out: string, dirs: string[], { version, commit, without = [] as string[], changelog, isDraft }: { version: string; commit: string; without?: string[]; changelog: string; isDraft?: boolean }) {
	const unknown = without.filter(platform => !platforms.includes(platform));
	if (unknown.length) {
		throw new Error(`WITHOUT names ${unknown.join(', ')}; the platforms are ${platforms.join(', ')}`);
	}
	const text = changes(changelog, version, isDraft);
	const files = find(dirs);
	const problems: string[] = [];
	const one = (name: string) => {
		const found = files.get(name) ?? [];
		if (found.length !== 1) {
			problems.push(found.length ? `${name} is there more than once: ${found.join(', ')}` : `${name} is missing`);
		}
		return found.length === 1 ? found[0] : undefined;
	};
	const packages = new Map<string, string>();
	const feeds: [string, string][] = [];
	const sums = new Map<string, string>();
	for (const platform of platforms.filter(platform => !without.includes(platform))) {
		const { packages: names, feeds: entries } = expected(version, platform);
		for (const name of names) {
			const path = one(name);
			if (path) {
				packages.set(name, path);
				sums.set(name, await sha256(path));
			}
		}
		for (const [target, file] of Object.entries(entries)) {
			for (const name of [`latest-${target}.json`, ...target === platform && platform.startsWith('darwin') ? [] : [`latest-${target}-prerelease.json`]]) {
				const path = one(name);
				if (!path || !sums.has(file)) {
					continue;
				}
				const entry: Entry = JSON.parse(readFileSync(path, 'utf8'));
				const wrong = wrongEntry(entry, version, file, sums.get(file)!) ?? (entry.version === commit ? undefined : `was built from ${entry.version}, not from ${commit}`);
				if (wrong) {
					problems.push(`${name} ${wrong}`);
				}
				feeds.push([name, path]);
			}
		}
	}
	if (problems.length) {
		throw new Error(`These packages are no release of ${version}:\n  ${problems.join('\n  ')}`);
	}
	mkdirSync(join(out, 'pre-release'), { recursive: true });
	for (const [name, path] of packages) {
		copyFileSync(path, join(out, name));
	}
	for (const [name, path] of feeds) {
		copyFileSync(path, join(out, name.endsWith('-prerelease.json') ? 'pre-release' : '', name));
	}
	return writeSums(out, version, text, sums);
}

/** SHA256SUMS as `shasum -a 256 -c` and `sha256sum -c` read it. */
export const sumLines = (sums: Map<string, string>) => [...sums].map(([file, sum]) => `${sum}  ${file}\n`).join('');

export const sorted = (sums: Iterable<[string, string]>) => new Map([...sums].sort(([a], [b]) => a < b ? -1 : 1));

/** SHA256SUMS and the release notes, which list the same files. */
export function writeSums(out: string, version: string, text: string, sums: Map<string, string>) {
	const all = sorted(sums);
	writeFileSync(join(out, 'SHA256SUMS'), sumLines(all));
	writeFileSync(`${out}.md`, notes(version, text, all));
	return all;
}

/** Refuses a disk image in `out` that is not notarized. Only a Mac can tell. */
export async function checkTicket(out: string) {
	const path = join(out, image);
	if (process.platform !== 'darwin' || !existsSync(path)) {
		console.log('Not checked, because this is no Mac: that the disk image is notarized.');
		return;
	}
	const ticket = await Bun.$`xcrun stapler validate ${path}`.quiet().nothrow();
	if (ticket.exitCode !== 0) {
		rmSync(out, { recursive: true });
		throw new Error(`${image} is not notarized: ${ticket.stderr.toString().trim() || ticket.stdout.toString().trim()}`);
	}
}

/** What this checkout would release. */
export async function current() {
	const { knoxcoderVersion: version } = JSON.parse(readFileSync(join(root, 'port/product.json'), 'utf8')) as { knoxcoderVersion: string };
	const commit = process.env.COMMIT ?? (await Bun.$`git rev-parse HEAD`.cwd(root).text()).trim();
	return { version, commit, changelog: readFileSync(join(root, 'CHANGELOG.md'), 'utf8') };
}

if (import.meta.main) {
	const [out, ...dirs] = process.argv.slice(2);
	if (!out || !dirs.length) {
		throw new Error('Usage: port/tools/release/prepare-release.ts <out> <dir>...');
	}
	if (existsSync(out)) {
		throw new Error(`${out} is there already: name a new folder`);
	}
	const without = process.env.WITHOUT?.split(',').filter(Boolean);
	const { version, commit, changelog } = await current();
	const sums = await prepare(out.replace(/\/+$/, ''), dirs, { version, commit, without, changelog });
	await checkTicket(out);
	console.log(`${sums.size} packages, their feed entries and SHA256SUMS are in ${out}, the notes in ${out}.md. To publish:
  gh release create v${version} --repo knoxchat/knoxcoder --draft --target ${commit} --title 'KnoxCoder ${version}' --notes-file ${out}.md ${out}/KnoxCoder-* ${out}/latest-* ${out}/SHA256SUMS
Read the draft on GitHub and publish it as the latest release. Then, for who chose the pre-release channel (create that release once, as a pre-release):
  gh release upload pre-release --repo knoxchat/knoxcoder --clobber ${out}/pre-release/*`);
}
