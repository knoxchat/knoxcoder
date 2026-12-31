import { expect, test } from 'bun:test';
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

function coverageBlock(units: string[], work: string[] = []) {
	const root = mkdtempSync(join(tmpdir(), 'readme-coverage-test-'));
	mkdirSync(join(root, 'port/tools/ledger'), { recursive: true });
	mkdirSync(join(root, 'upstream'));
	mkdirSync(join(root, 'port/ledger/units'), { recursive: true });
	for (const file of ['readme-coverage.ts', '../lib/readme-chart.ts', 'ledger.ts', '../lib/vscode-src.ts']) {
		cpSync(join(import.meta.dir, file), join(root, 'port/tools/ledger', file));
	}
	writeFileSync(join(root, 'upstream/package.json'), '{"version": "1.148.0"}');
	mkdirSync(join(root, 'docs'));
	writeFileSync(join(root, 'docs/coverage.md'), '<!-- coverage:start -->\n<!-- coverage:end -->\n');
	const workHeader = ['| area | item | status | detail | check |', '|---|---|---|---|---|'];
	writeFileSync(join(root, 'port/ledger.md'), ['# Port ledger', '', ...workHeader, ...work.filter(row => !row.includes(' | done | '))].join('\n'));
	writeFileSync(join(root, 'port/ledger/done.md'), [...workHeader, ...work.filter(row => row.includes(' | done | '))].join('\n'));
	writeFileSync(join(root, 'port/ledger/units/a.md'), ['| unit | area | milestone | status | gaps | check |', '|---|---|---|---|---|---|', ...units].join('\n'));
	const run = Bun.spawnSync(['bun', join(root, 'port/tools/ledger/readme-coverage.ts')], { env: { ...process.env, VSCODE_SRC: 'upstream' } });
	expect(run.exitCode).toBe(0);
	const readme = readFileSync(join(root, 'docs/coverage.md'), 'utf8');
	rmSync(root, { recursive: true });
	return readme;
}

test('with every covered part verified, the block names no open parts', () => {
	const readme = coverageBlock(['| a | port feature | M1 | verified |  | check |', '| b | port feature |  | removed |  | why |']);
	expect(readme).toContain('1 of 1 items done.');
	expect(readme).toContain('0 parts with open gaps');
	expect(readme).not.toContain('Each part counts once');
});

test('an open part is listed with its gap count', () => {
	const readme = coverageBlock(['| a | port feature | M1 | verified |  | check |', '| b | port feature | M1 | ported | [x S] | check |']);
	expect(readme).toContain('1 part with open gaps');
	expect(readme).toContain('- `b` · 1 gap');
});

test('one part counts once and links each issue in its gaps once, ignoring historical evidence', () => {
	const readme = coverageBlock(['| b | port feature | M32 | ported | [3 S] rscode#1 <br> [3 M] rscode#1 and rscode#2 | check rscode#3 |']);
	expect(readme).toContain('1 part with open gaps');
	expect(readme).toContain('- `b` · 2 gaps · [#1](https://github.com/rokartur/rscode/issues/1), [#2](https://github.com/rokartur/rscode/issues/2)');
	expect(readme).not.toContain('issues/3');
});

test('the coverage block of docs/coverage.md matches the ledger (fix: bun port/tools/ledger/readme-coverage.ts)', () => {
	const repo = join(import.meta.dir, '../../..');
	const readme = readFileSync(join(repo, 'docs/coverage.md'), 'utf8');
	const root = mkdtempSync(join(tmpdir(), 'readme-coverage-test-'));
	mkdirSync(join(root, 'upstream'));
	// CI checks out no upstream/, so the version comes from the document itself.
	writeFileSync(join(root, 'upstream/package.json'), JSON.stringify({ version: readme.match(/parts of VS Code (\S+) the port/)![1] }));
	for (const path of ['docs/coverage.md', 'port/ledger.md', 'port/ledger', 'port/tools/ledger/readme-coverage.ts', 'port/tools/lib/readme-chart.ts', 'port/tools/ledger/ledger.ts', 'port/tools/lib/vscode-src.ts']) {
		cpSync(join(repo, path), join(root, path), { recursive: true });
	}
	const run = Bun.spawnSync(['bun', join(root, 'port/tools/ledger/readme-coverage.ts')], { env: { ...process.env, VSCODE_SRC: 'upstream' } });
	expect(run.exitCode).toBe(0);
	const asset = 'port/assets/coverage.svg';
	expect(readFileSync(join(root, asset), 'utf8')).toBe(readFileSync(join(repo, asset), 'utf8'));
	const generated = readFileSync(join(root, 'docs/coverage.md'), 'utf8');
	rmSync(root, { recursive: true });
	expect(generated).toBe(readme);
});

test('open milestone work rows keep the total below completion', () => {
	const readme = coverageBlock(['| a | port feature | M1 | verified |  | check |'], ['| M23 Linux | a.rs:1 | done | [linux S] x |  |', '| M23 Linux | b.rs:1 | open | [linux S] y |  |', '| M24 Windows | c.rs:1 | in progress | [windows M] z |  |']);
	expect(readme).toContain('2 of 4 items done.');
	expect(readme).toContain('2 work items are still open: 1 for Linux, 1 for Windows.');
	expect(readme).not.toMatch(/%|█|mermaid/);
	expect(readme).toContain('- M23 Linux · 1 of 2 done');
});
