import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

type Row = { label: string; done: number; total: number };

export function writeChart(name: string, summary: Row, subtitle: string, rows: Row[]) {
	const escape = Bun.escapeHTML;
	const half = Math.ceil(rows.length / 2);
	const height = 114 + half * 30;
	function bar(x: number, y: number, width: number, { done, total }: Row) {
		const filled = total ? Math.round(width * done / total) : 0;
		return `<rect x="${x}" y="${y}" width="${width}" height="10" rx="4" fill="var(--track)"/>
<rect x="${x}" y="${y}" width="${filled}" height="10" rx="4" fill="var(--green)"/>`;
	}
	const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 880 ${height}" role="img" aria-labelledby="title description">
<title id="title">${escape(summary.label)} · ${summary.done} of ${summary.total}</title>
<desc id="description">${escape(subtitle)}. ${rows.map(row => escape(row.label) + ' ' + row.done + ' of ' + row.total).join(', ')}.</desc>
<style>
:root{--bg:#fff;--fg:#1f2328;--muted:#59636e;--track:#d1d9e0;--green:#1a7f37;--panel:#f6f8fa}
@media(prefers-color-scheme:dark){:root{--bg:#0d1117;--fg:#e6edf3;--muted:#a0a9b3;--track:#3d444d;--green:#3fb950;--panel:#161b22}}
text{font:14px -apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif;fill:var(--fg)}
.count{text-anchor:end;font-variant-numeric:tabular-nums;fill:var(--muted)}
.heading{font-size:18px;font-weight:600}
</style>
<rect width="880" height="${height}" rx="10" fill="var(--bg)"/>
<rect width="880" height="66" rx="10" fill="var(--panel)"/>
<text class="heading" x="18" y="28">${escape(summary.label)}</text>
<text class="heading" x="862" y="28" text-anchor="end">${summary.done} / ${summary.total}</text>
${bar(18, 42, 844, summary)}
<text x="18" y="92" style="fill:var(--muted)">${escape(subtitle)}</text>
${rows.map((row, i) => {
		const x = i < half ? 18 : 462;
		const y = 121 + (i % half) * 30;
		return `<text x="${x}" y="${y}">${escape(row.label)}</text>
${bar(x + 158, y - 10, 142, row)}
<text class="count" x="${x + 400}" y="${y}">${row.total ? row.done + ' / ' + row.total : 'Left out'}</text>`;
	}).join('\n')}
</svg>
`;
	const assets = join(import.meta.dir, '../../assets');
	mkdirSync(assets, { recursive: true });
	writeFileSync(join(assets, name + '.svg'), svg);
}
