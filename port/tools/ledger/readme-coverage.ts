#!/usr/bin/env bun
// Writes the coverage block of docs/coverage.md (between the `coverage` markers) from the ledger's Units table
// and the milestone work rows of its Work table (`| M23 Linux | ...`), so open platform and uplift work counts too.
// Run after a ledger recount: bun port/tools/ledger/readme-coverage.ts
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { writeChart } from '../lib/readme-chart.ts';
import { readLedger } from './ledger.ts';
import { vscodeSrc } from '../lib/vscode-src.ts';

const root = join(import.meta.dir, '../../..');
const version = JSON.parse(readFileSync(join(vscodeSrc, 'package.json'), 'utf8')).version;
const areaNames: Record<string, string> = {
	'workbench contribution': 'Workbench features: debug, Git, terminal, search, settings, extensions view',
	'src/vs/platform': 'Platform services: files, configuration, keybindings, windows, updates',
	'built-in extension': 'Built-in extensions: languages, themes, Git, Markdown, npm',
	'MainThread* shape (Rust side)': 'Extension API: the calls extensions make into the editor',
	'workbench service': 'Workbench services: editors, views, layout, themes, storage',
	'src/vs/editor/contrib': 'Editor features: find, folding, suggest, hover, multi-cursor',
	'workbench part': 'Window parts: title bar, activity bar, side bar, panel, status bar',
	'extension host seam': 'Extension host: runs unmodified VS Code extensions',
	'cross-cutting check': 'Whole-app checks: look, memory, no telemetry, Open VSX gallery',
	'src/vs/editor': 'Text editor core: model, view, cursor',
	'src/vs/base': 'Base library',
	'port feature': 'Port-only features: settings import from VS Code',
};
const empty = () => ({ verified: 0, ported: 0, stub: 0, todo: 0, removed: 0, 'n/a': 0 });
const areas = new Map<string, ReturnType<typeof empty>>();
const openRows: { id: string; gaps: number; issues: string[] }[] = [];
const workNames: Record<string, string> = {
	'M21 uplift': 'the VS Code 1.148.0 uplift',
	'M29 uplift': 'the VS Code 1.150.0 uplift',
	'M33 uplift': 'the VS Code 1.151.0 uplift',
	'M23 Linux': 'Linux',
	'M24 Windows': 'Windows',
};
const ledger = readLedger(root);
const workItems = new Map<string, { done: number; open: number }>();
for (const line of [...ledger.openWork, ...ledger.doneWork]) {
	const cells = line.split(' | ');
	if (!/^\| M\d+ /.test(line) || cells.length < 5) {
		continue;
	}
	const milestone = cells[0].slice(2);
	if (!(milestone in workNames)) {
		throw new Error(`readme-coverage.ts has no plain name for the ledger work rows "${milestone}"`);
	}
	const counts = workItems.get(milestone) ?? { done: 0, open: 0 };
	counts[cells[2] === 'done' ? 'done' : 'open']++;
	workItems.set(milestone, counts);
}
let workDone = 0;
let workOpen = 0;
for (const counts of workItems.values()) {
	workDone += counts.done;
	workOpen += counts.open;
}
for (const line of ledger.units) {
	const [id, area, , status, gaps] = line.split(' | ');
	if (!(area in areaNames)) {
		throw new Error(`readme-coverage.ts has no plain name for the ledger area "${area}"`);
	}
	const counts = areas.get(area) ?? empty();
	counts[status as keyof typeof counts]++;
	areas.set(area, counts);
	if (status !== 'verified' && status !== 'removed' && status !== 'n/a') {
		const issues = [...new Set(Array.from(gaps.matchAll(/rscode#(\d+)/g), match => match[1]))];
		openRows.push({ id: id.slice(2), gaps: gaps.match(/\[[^\]]+ [SML]\]/g)?.length ?? 0, issues });
	}
}

const total = empty();
for (const counts of areas.values()) {
	for (const status in counts) {
		total[status as keyof typeof total] += counts[status as keyof typeof counts];
	}
}

const inScope = (c: typeof total) => c.verified + c.ported + c.stub + c.todo;
const leftOut = (c: typeof total) => c.removed + c['n/a'];
const itemsDone = total.verified + workDone;
const items = inScope(total) + workDone + workOpen;
const sorted = [...areas].sort((a, b) => inScope(b[1]) - inScope(a[1]));
writeChart('coverage', { label: 'Parts verified and milestone tasks completed', done: itemsDone, total: items },
	`Parts that match VS Code ${version} by area · ${total.verified} of ${inScope(total)} verified`,
	sorted.map(([area, c]) => ({ label: areaNames[area].split(':')[0], done: c.verified, total: inScope(c) })));

const lines = [
	`![${itemsDone} of ${items} items done. ${total.verified} of the ${inScope(total)} parts of VS Code ${version} the port covers match upstream 1:1.](../port/assets/coverage.svg)`,
	'',
	`The [ledger](../port/ledger.md) tracks ${inScope(total)} parts and ${workDone + workOpen} milestone tasks. ${openWork()}A part matches VS Code 1:1 when upstream tests or a named check against VS Code pass. The count excludes ${leftOut(total)} parts left out by design.`,
	'',
	`<details><summary>${openRows.length} ${openRows.length === 1 ? 'part' : 'parts'} with open gaps · Area and milestone details</summary>`,
	'',
];
openRows.sort((a, b) => b.gaps - a.gaps || a.id.localeCompare(b.id));
if (openRows.length > 0) {
	lines.push('Each part counts once, even when several issues describe its gaps.', '');
	for (const row of openRows) {
		const links = row.issues.map(number => `[#${number}](https://github.com/rokartur/rscode/issues/${number})`);
		lines.push(`- \`${row.id}\` · ${row.gaps} ${row.gaps === 1 ? 'gap' : 'gaps'}${links.length ? ' · ' + links.join(', ') : ''}`);
	}
}
lines.push('', '**Parts by area**', '');
for (const [area, c] of sorted) {
	lines.push(`- ${areaNames[area]} · ${c.verified} verified, ${inScope(c) - c.verified} with gaps, ${leftOut(c)} left out`);
}
lines.push('', '**Milestone tasks**', '');
for (const [milestone, c] of [...workItems].sort((a, b) => b[1].open - a[1].open)) {
	lines.push(`- ${milestone} · ${c.done} of ${c.done + c.open} done`);
}
lines.push('', '</details>');

const readmePath = join(root, 'docs/coverage.md');
const readme = readFileSync(readmePath, 'utf8');
const start = '<!-- coverage:start -->';
const end = '<!-- coverage:end -->';
if (!readme.includes(start) || !readme.includes(end)) {
	throw new Error(`docs/coverage.md has no ${start} ... ${end} block`);
}
writeFileSync(readmePath, readme.slice(0, readme.indexOf(start) + start.length) + '\n' + lines.join('\n') + '\n' + readme.slice(readme.indexOf(end)));

function openWork() {
	if (workOpen === 0) {
		return '';
	}
	const parts = [...workItems].filter(([, c]) => c.open > 0).map(([milestone, c]) => `${c.open} for ${workNames[milestone]}`);
	return `${workOpen} work ${workOpen === 1 ? "item is" : "items are"} still open: ${parts.join(', ')}. `;
}
