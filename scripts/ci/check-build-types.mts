/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
export const REPO_ROOT = path.resolve(here, '..', '..');
export const BASELINE_PATH = path.join(here, 'build-ts-baseline.txt');

/**
 * tsc6/tsrs still resolve `typescript` to the TS 7 API stub for files that
 * import the compiler. Those diagnostics are noise, not packaging bugs.
 */
export const TS7_API_NOISE = /typescript\/lib\/version|typeof ts['"]?|on type 'Node'|'Node' is not assignable|does not exist on type 'Declaration'|does not exist on type 'Expression/;

const DIAG_RE = /^(.+)\((\d+),(\d+)\): error (TS\d+): (.*)$/;

export interface TscDiagnostic {
	file: string;
	code: string;
	message: string;
	raw: string;
}

export function toRepoBuildPath(filePath: string): string {
	const normalized = filePath.replaceAll('\\', '/');
	const idx = normalized.lastIndexOf('/build/');
	if (idx >= 0) {
		return normalized.slice(idx + 1);
	}
	return normalized.replace(/^\.\//, '');
}

export function parseTscErrors(output: string): TscDiagnostic[] {
	const diagnostics: TscDiagnostic[] = [];
	for (const line of output.split(/\r?\n/)) {
		const match = DIAG_RE.exec(line);
		if (!match) {
			continue;
		}
		const file = toRepoBuildPath(match[1]);
		if (!file.startsWith('build/')) {
			continue;
		}
		diagnostics.push({
			file,
			code: match[4],
			message: match[5],
			raw: line,
		});
	}
	return diagnostics;
}

export function normalizeDiagnostic(diagnostic: TscDiagnostic): string {
	return `${diagnostic.file}: error ${diagnostic.code}: ${diagnostic.message}`;
}

export function classifyDiagnostics(output: string): {
	all: TscDiagnostic[];
	ignored: TscDiagnostic[];
	actionable: TscDiagnostic[];
} {
	const all = parseTscErrors(output);
	const ignored: TscDiagnostic[] = [];
	const actionable: TscDiagnostic[] = [];
	for (const diagnostic of all) {
		if (TS7_API_NOISE.test(diagnostic.message) || TS7_API_NOISE.test(diagnostic.raw)) {
			ignored.push(diagnostic);
		} else {
			actionable.push(diagnostic);
		}
	}
	return { all, ignored, actionable };
}

export function readBaseline(text: string): string[] {
	return text.split(/\r?\n/).map(line => line.trimEnd()).filter(line => line.length > 0 && !line.startsWith('#'));
}

function bag(lines: string[]): Map<string, number> {
	const counts = new Map<string, number>();
	for (const line of lines) {
		counts.set(line, (counts.get(line) || 0) + 1);
	}
	return counts;
}

export function diffAgainstBaseline(actionable: TscDiagnostic[], baselineLines: string[]): {
	added: string[];
	removed: string[];
	currentCount: number;
	baselineCount: number;
} {
	const currentLines = actionable.map(normalizeDiagnostic);
	const current = bag(currentLines);
	const baseline = bag(baselineLines);
	const added: string[] = [];
	const removed: string[] = [];
	for (const [key, count] of current) {
		const extra = count - (baseline.get(key) || 0);
		for (let i = 0; i < extra; i++) {
			added.push(key);
		}
	}
	for (const [key, count] of baseline) {
		const extra = count - (current.get(key) || 0);
		for (let i = 0; i < extra; i++) {
			removed.push(key);
		}
	}
	added.sort();
	removed.sort();
	return {
		added,
		removed,
		currentCount: currentLines.length,
		baselineCount: baselineLines.length,
	};
}

export function formatBaseline(actionable: TscDiagnostic[]): string {
	const header = [
		'# Known build/ TypeScript diagnostics (path + code + message, no line numbers).',
		'# Pre-commit fails on any diagnostic not listed here. Refresh with:',
		'#   node --experimental-strip-types scripts/ci/check-build-types.mts --write-baseline',
		'',
	];
	return `${header.join('\n')}${actionable.map(normalizeDiagnostic).sort().join('\n')}\n`;
}

export function runBuildTsc(root = REPO_ROOT): { status: number | null; output: string } {
	const tscJs = path.join(root, 'node_modules', 'tsrs', 'lib', 'tsrs.js');
	const result = spawnSync(process.execPath, [tscJs, '--project', 'build/tsconfig.json', '--noEmit', '--pretty', 'false'], {
		cwd: root,
		encoding: 'utf8',
		maxBuffer: 32 * 1024 * 1024,
	});
	if (result.error) {
		throw result.error;
	}
	return {
		status: result.status,
		output: `${result.stdout || ''}${result.stderr || ''}`,
	};
}

export function reportBuildTypes(input: { output: string; baselineText: string; status: number | null }): {
	classified: ReturnType<typeof classifyDiagnostics>;
	diff: ReturnType<typeof diffAgainstBaseline>;
	lines: string[];
} {
	const classified = classifyDiagnostics(input.output);
	const baselineLines = readBaseline(input.baselineText);
	const diff = diffAgainstBaseline(classified.actionable, baselineLines);
	const lines = [
		`build/ typecheck: ${classified.all.length} compiler diagnostics (tsc exit ${input.status ?? 'null'})`,
		`  ignored (TS7 compiler-API stub): ${classified.ignored.length}`,
		`  known (baseline): ${diff.currentCount - diff.added.length}`,
		`  new: ${diff.added.length}`,
	];
	if (diff.removed.length > 0) {
		lines.push(`  gone from baseline (refresh with --write-baseline): ${diff.removed.length}`);
	}
	return { classified, diff, lines };
}

function print(stream: NodeJS.WritableStream, text: string): void {
	stream.write(`${text}\n`);
}

interface CliIo {
	stdout: NodeJS.WritableStream;
	stderr: NodeJS.WritableStream;
	exit: (code: number) => void;
}

function cli(argv: string[], io: CliIo = { stdout: process.stdout, stderr: process.stderr, exit: process.exit }): number {
	const writeBaseline = argv.includes('--write-baseline');
	const { output, status } = runBuildTsc();
	const classified = classifyDiagnostics(output);
	if (classified.all.length === 0 && status !== 0) {
		print(io.stderr, output.trim() || `tsrs failed with exit ${status} and no parseable diagnostics`);
		io.exit(1);
		return 1;
	}
	if (writeBaseline) {
		fs.writeFileSync(BASELINE_PATH, formatBaseline(classified.actionable));
		print(io.stdout, `Wrote ${classified.actionable.length} baseline diagnostics to ${path.relative(REPO_ROOT, BASELINE_PATH)}`);
		io.exit(0);
		return 0;
	}
	const baselineText = fs.readFileSync(BASELINE_PATH, 'utf8');
	const report = reportBuildTypes({ output, baselineText, status });
	for (const line of report.lines) {
		print(io.stdout, line);
	}
	if (report.diff.added.length > 0) {
		print(io.stderr, '');
		print(io.stderr, 'New build/ type errors (not in scripts/ci/build-ts-baseline.txt):');
		for (const line of report.diff.added) {
			print(io.stderr, `  ${line}`);
		}
		print(io.stderr, '');
		print(io.stderr, 'These are project-wide. A gulp/lib change that breaks another file still fails.');
		io.exit(1);
		return 1;
	}
	io.exit(0);
	return 0;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
	cli(process.argv.slice(2));
}
