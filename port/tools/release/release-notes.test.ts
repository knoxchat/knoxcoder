import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { render } from './release-notes.ts';

const template = readFileSync(new URL('../../../.github/RELEASE_TEMPLATE.md', import.meta.url), 'utf8');
const draft = template.replace(/\{\{(?!channel|version|upstream|previous|release|assets|compare|chart)[^{}]+\}\}/g, 'example')
	.replaceAll('| | | | | |', '| 1 | 2 | 4 | 3 | 2.5 |').replace('| | | - | - | - |', '| 1 | 2 | - | - | - |');
const tag = 'v3.0.1';
const previous = 'v3.0.0';
const upstream = '1.151.0';

test('the chart and full table use the same medians, with an independent scale for each panel', () => {
	const { notes, svg } = render(draft.replace('1 | 2 | 4 | 3 | 2.5', '0 | 0 | 0 | 0 | 0'), tag, previous, upstream);
	expect(notes).toContain('Stable · KnoxCoder 3.0.1 · VS Code 1.151.0');
	expect(notes).toContain('/compare/v3.0.0...v3.0.1');
	expect(notes).toContain('/port/results/releases/v3.0.1.svg');
	expect(notes).toContain('| First window (s) | 0 | 0 | 0 | 0 | 0 |');
	expect(svg).toContain('width="0.00"');
	expect(svg).toContain('width="43.00"');
	expect(svg).toContain('>1 MiB</text>');
	expect(svg.match(/>Winc<\/text>/g)).toHaveLength(4);
	expect(svg.match(/>Wu<\/text>/g)).toHaveLength(4);
	expect(svg).toContain('>2.5 MiB</text>');
	expect(svg).not.toContain('NaN');
});

test('a historical three-editor release draft still renders its three measured series', () => {
	const [intro, benchmark] = draft.split('## Benchmark\n');
	const historical = benchmark.replace(/^\|.*$/gm, row => row.split('|').slice(0, 5).join('|') + '|');
	const { svg } = render(intro + '## Benchmark\n' + historical, tag, previous, upstream);
	expect(svg).toContain('compared with VS Code and Zed</title>');
	expect(svg).not.toContain('Winc');
	expect(svg).not.toContain('Wu');
});

test('downloads and checksums stay outside the chart and the changelog uses the published baseline', () => {
	const { notes, svg } = render(draft, 'v3.1.0', 'v2.3.6', upstream);
	expect(notes).toContain('## Full changelog since 2.3.6');
	expect(notes).toContain('/compare/v2.3.6...v3.1.0');
	expect(notes).toContain('/download/v3.1.0/KnoxCoder-3.1.0-win32-x64.zip');
	expect(notes).toContain('/download/v3.1.0/KnoxCoder-3.1.0-win32-x64-system-setup.exe) | — |');
	expect(notes).toContain('<summary>SHA-256 checksums</summary>');
	expect(svg).not.toContain('SHA-256');
	expect(svg).toContain('First window (s)');
});

test('Insiders links target the pre-release, never latest', () => {
	const { notes } = render(draft, tag + '-insider', previous, upstream);
	expect(notes).toContain('Insiders · KnoxCoder 3.0.1-insider');
	expect(notes).toContain('/download/v3.0.1-insider/KnoxCoder-3.0.1-insider-win32-arm64-user-setup.exe');
	expect(notes).not.toContain('/latest');
});

test('incomplete drafts, wrong tags and invalid measurements fail before writing', () => {
	expect(() => render(template, tag, previous, upstream)).toThrow('Fill in');
	expect(() => render(draft, tag + '-beta', previous, upstream)).toThrow();
	expect(() => render(draft, tag, previous, '')).toThrow('VS Code version');
	expect(() => render(draft.replace('1 | 2', ' | 2'), tag, previous, upstream)).toThrow();
	expect(() => render(draft.replace('1 | 2', '<svg> | 2'), tag, previous, upstream)).toThrow();
	expect(() => render(draft.replace('3 | 2.5 |', '3 |'), tag, previous, upstream)).toThrow();
	expect(() => render(draft.replace('Wu example', 'Winc example'), tag, previous, upstream)).toThrow();
	expect(() => render(draft.replace('Peak RSS', 'Peak footprint'), tag, previous, upstream)).toThrow();
});
