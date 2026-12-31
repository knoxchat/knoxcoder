import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { knoxcoderSrc } from '../package/identity.ts';

const template = readFileSync(join(import.meta.dir, '../../../.github/RELEASE_TEMPLATE.md'), 'utf8');
const metrics = benchmarkRows(template).slice(2).map(row => row[0]);

function benchmarkRows(notes: string) {
	const table = notes.split('## Benchmark\n')[1]?.split('</details>')[0] ?? '';
	return table.split('\n').filter(line => line.startsWith('|')).map(line => line.split('|').slice(1, -1).map(cell => cell.trim()));
}

const repo = 'https://github.com/knoxchat/knoxcoder';
const tagPattern = /^v\d+\.\d+\.\d+(-insider)?$/;
const charts = join(import.meta.dir, '../../results/releases');
const editors = ['KnoxCoder', 'VS Code', 'Zed', 'Winc', 'Wu'];
const colors = ['#f3632f', '#418bd6', '#879299', '#a065c4', '#348869'];
const panels = [
	['First window (s)', 'First window', 's'],
	['Ready (s)', 'Ready (CPU settled)', 's'],
	['Peak footprint (MiB)', 'Peak memory', 'MiB'],
	['Idle CPU (% of a core)', 'Idle CPU', '%'],
] as const;

function chart(notes: string, version: string) {
	const rows = benchmarkRows(notes);
	// Older release drafts compare the original three editors.
	const apps = rows[0]?.length === 4 ? editors.slice(0, 3) : editors;
	if (rows.length !== metrics.length + 2 || rows[0].length !== apps.length + 1 || !apps.every((app, index) => rows[0][index + 1]?.startsWith(app + ' '))) {
		throw new Error('Expected the benchmark columns for ' + apps.join(', '));
	}
	const values = new Map<string, string[]>();
	for (const [label, ...cells] of rows.slice(2)) {
		if (!metrics.includes(label) || values.has(label) || cells.length !== apps.length || !cells.every((cell, i) =>
			(/^\d+(\.\d+)?$/.test(cell) && Number.isFinite(Number(cell))) ||
			(label === 'Extension host footprint (MiB)' && i >= 2 && cell === '-'))) {
			throw new Error('Check measurements for ' + label);
		}
		values.set(label, cells);
	}
	const cardHeight = 50 + 33 * apps.length;
	const chartHeight = 51 + 2 * (cardHeight + 12);
	const plots = panels.map(([key, title, unit], i) => {
		const cells = values.get(key);
		if (!cells) throw new Error('Missing ' + key);
		const max = Math.max(...cells.map(Number)) || 1;
		return `<g transform="translate(${i % 2 * 392 + 12} ${Math.floor(i / 2) * (cardHeight + 12) + 51})">
<rect width="380" height="${cardHeight}" rx="12" fill="var(--card)"/>
<text x="16" y="29" class="heading">${title}</text>
${cells.map((value, j) => `<g transform="translate(16 ${59 + j * 33})">
<text>${apps[j]}</text>
<rect x="76" y="-10" width="172" height="10" rx="5" fill="var(--track)"/>
<rect x="76" y="-10" width="${(172 * Number(value) / max).toFixed(2)}" height="10" rx="5" fill="${colors[j]}"/>
<text x="348" text-anchor="end" font-weight="600">${value}${unit === '%' ? '' : ' '}${unit}</text>
</g>`).join('\n')}
</g>`;
	});
	return `<svg xmlns="http://www.w3.org/2000/svg" width="796" height="${chartHeight}" viewBox="0 0 796 ${chartHeight}" role="img" aria-labelledby="title description">
<title id="title">KnoxCoder ${version} compared with ${new Intl.ListFormat('en').format(apps.slice(1))}</title>
<desc id="description">${panels.map(([key]) => key + ' in that order: ' + values.get(key)!.join(', ')).join('. ')}</desc>
<style>
:root{--fg:#1f2328;--card:#f6f8fa;--track:#dfe5ec}
@media(prefers-color-scheme:dark){:root{--fg:#e6edf3;--card:#161b22;--track:#30363d}}
text{fill:var(--fg);font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif;font-size:15px;font-variant-numeric:tabular-nums}
.heading{font-size:18px;font-weight:600}
</style>
<text x="14" y="31" class="heading">KnoxCoder ${version}</text>
<text x="782" y="31" text-anchor="end">Median · Lower is better</text>
${plots.join('\n')}
</svg>\n`;
}

export function render(draft: string, tag: string, previous: string, upstream: string) {
	const match = tagPattern.exec(tag);
	if (!match || !tagPattern.test(previous) || previous === tag || !/^\d+\.\d+\.\d+$/.test(upstream)) throw new Error('Expected distinct KnoxCoder version tags and a VS Code version');
	const version = tag.slice(1);
	const release = `${repo}/releases/tag/${tag}`;
	const image = `https://raw.githubusercontent.com/knoxchat/knoxcoder/main/${relative(knoxcoderSrc, charts)}/${tag}.svg`;
	const fields = new Map(Object.entries({
		channel: match[1] ? 'Insiders' : 'Stable', version, upstream, previous: previous.slice(1), release,
		assets: `${repo}/releases/download/${tag}`, compare: `${repo}/compare/${previous}...${tag}`,
		chart: `![First window, ready time, peak memory and idle CPU by editor. Exact values below.](${image})`,
	}));
	if (!draft.includes('{{chart}}')) throw new Error('Missing {{chart}}');
	const notes = draft.replaceAll('\r\n', '\n').replace(/\{\{([^{}]+)\}\}/g, (field, name) => fields.get(name) ?? field);
	const missing = notes.match(/\{\{[^{}]+\}\}/g);
	if (missing) throw new Error('Fill in ' + missing.join(', '));
	return { notes, svg: chart(notes, version) };
}

if (import.meta.main) {
	const [file, tag, previous, upstream] = process.argv.slice(2);
	if (!upstream) throw new Error('Usage: bun port/tools/release/release-notes.ts draft.md vCURRENT vPREVIOUS VS_CODE_VERSION');
	const { notes, svg } = render(readFileSync(file, 'utf8'), tag, previous, upstream);
	mkdirSync(charts, { recursive: true });
	writeFileSync(join(charts, tag + '.svg'), svg);
	process.stdout.write(notes);
}
