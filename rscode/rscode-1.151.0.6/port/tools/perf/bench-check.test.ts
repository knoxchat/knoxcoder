import { expect, test } from 'bun:test';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

// The budgets of port/budgets.json, as docs/performance.md "Whole app, measured from outside" says where each comes from.
const held = { window_s: 0.66, extension_s: 1.1, ready_s: 2.89, cpu_s: 2.42, idle_pct: 0.5, exthost_mib: 78, quit_s: 0.13, peak_footprint_mib: 228, peak_rss_mib: 343, process_peaks_footprint_mib: 370, process_peaks_rss_mib: 701, footprint_mib: 207, rss_mib: 326, load: 3 };

// A metric's value is its samples in the order of the rounds, or one number that every round measured.
function check(runs: Record<string, Record<string, number | number[]>>, ...args: string[]) {
	const dir = mkdtempSync(join(tmpdir(), 'bench-check-test-'));
	const rows = Object.entries(runs).flatMap(([app, metrics]) => Object.entries(metrics).map(([metric, value]) => {
		const samples = Array.isArray(value) ? value : Array(6).fill(value);
		return `${app}\t${metric}\t${samples.toSorted((a, b) => a - b)[samples.length >> 1] ?? ''}\t${samples.join(' ')} `;
	}));
	writeFileSync(join(dir, 'run.tsv'), ['app\tmetric\tmedian\tsamples', ...rows].join('\n'));
	const run = Bun.spawnSync(['bun', join(import.meta.dir, 'bench-check.ts'), join(dir, 'run.tsv'), ...args]);
	rmSync(dir, { recursive: true });
	return { code: run.exitCode, out: run.stdout.toString() };
}

test('the run the budgets were taken from passes', () => {
	const { code, out } = check({ rscode: held });
	expect(out).toContain('every metric is within its budget');
	expect(code).toBe(0);
});

test('noise inside the margin passes, a regression past it fails', () => {
	expect(check({ rscode: { ...held, window_s: 0.8 } }).code).toBe(0);
	const slow = check({ rscode: { ...held, window_s: 1.2, footprint_mib: 260 } });
	expect(slow.out).toContain('FAIL window_s: 1.2 is over the budget 0.66 by more than 30%');
	expect(slow.out).toContain('FAIL footprint_mib: 260 is over the budget 207 by more than 10%');
	expect(slow.code).toBe(1);
});

test('a run without the app fails instead of passing empty', () => {
	expect(check({ other: held }).code).toBe(1);
});

test('with a reference app of the same run, a metric behind it fails', () => {
	const level = check({ rscode: held, zed: held }, 'rscode', 'zed');
	expect(level.code).toBe(0);
	const behind = check({ rscode: held, zed: { ...held, footprint_mib: 150 } }, 'rscode', 'zed');
	expect(behind.out).toContain('FAIL footprint_mib: 207 is behind zed 150 x1, difference 57.00 to 57.00');
	expect(behind.code).toBe(1);
});

test('the rounds are compared in pairs, so a load both apps shared does not hide a small lead', () => {
	const zed = [0.5, 0.9, 0.6, 1.4, 0.5, 0.8];
	const ahead = check({ rscode: { ...held, window_s: zed.map(value => value - 0.02) }, zed: { ...held, window_s: zed } }, 'rscode', 'zed');
	expect(ahead.out).toContain('AHEAD\twindow_s');
	const behind = check({ rscode: { ...held, window_s: zed.map(value => value + 0.02) }, zed: { ...held, window_s: zed } }, 'rscode', 'zed');
	expect(behind.out).toContain('BEHIND\twindow_s');
	expect(behind.code).toBe(1);
});

test('a difference the rounds disagree on is unclear, not a failure', () => {
	const { code, out } = check({ rscode: { ...held, window_s: [0.5, 0.6, 0.5, 0.6, 0.5, 0.5] }, zed: { ...held, window_s: 0.55 } }, 'rscode', 'zed');
	expect(out).toContain('UNCLEAR\twindow_s');
	expect(code).toBe(0);
});

test('twenty rounds leave out the five lowest and highest differences, six rounds none, and 2,000 still end', () => {
	const rounds = (count: number) => Array.from({ length: count }, (_, round) => round + 1);
	const interval = (count: number) => check({ rscode: { ...held, idle_pct: rounds(count) }, zed: { ...held, idle_pct: Array(count).fill(0) } }, 'rscode', 'zed').out;
	expect(interval(20)).toContain('difference 6.00 to 15.00');
	expect(interval(6)).toContain('difference 1.00 to 6.00');
	expect(interval(2000)).toContain('difference 956.00 to 1045.00');
});

test('extension_s has no budget and is compared with an app that runs the test extension', () => {
	const behind = check({ rscode: held, vscode: { ...held, extension_s: 0.9 } }, 'rscode', 'vscode');
	expect(behind.out).toContain('FAIL extension_s: 1.1 is behind vscode 0.9 x1, difference 0.20 to 0.20');
	expect(behind.code).toBe(1);
	const none = check({ rscode: held, zed: { ...held, extension_s: [] } }, 'rscode', 'zed');
	expect(none.out).not.toContain('extension_s');
	expect(none.code).toBe(0);
});

test('a Linux run is compared with its reference and not with the budgets of macOS', () => {
	const linux = { extension_s: 5, window_s: 1, ready_s: 8, cpu_s: 4, idle_pct: 4, exthost_mib: 100, quit_s: 3, peak_anonymous_mib: 203, peak_rss_mib: 421, process_peaks_rss_mib: 442, pss_mib: 392, anonymous_mib: 202, rss_mib: 416, watches: 1000, max_user_watches: 97261, load: 3 };
	const level = check({ rscode: linux, vscode: linux }, 'rscode', 'vscode');
	expect(level.out).not.toContain('budget');
	expect(level.out.match(/^UNCLEAR/gm)?.length).toBe(13);
	expect(level.out).toContain('no metric is proven behind vscode');
	expect(level.code).toBe(0);
	const behind = check({ rscode: linux, vscode: { ...linux, pss_mib: 300 } }, 'rscode', 'vscode');
	expect(behind.out).toContain('FAIL pss_mib: 392 is behind vscode 300 x1, difference 92.00 to 92.00');
	expect(behind.code).toBe(1);
	expect(check({ rscode: linux }).code).toBe(2);
});

test('too few rounds to compare fail instead of passing unproven', () => {
	const five = check({ rscode: { ...held, window_s: Array(5).fill(0.5) }, zed: { ...held, window_s: Array(5).fill(0.9) } }, 'rscode', 'zed');
	expect(five.out).toContain('FAIL window_s: 5 rounds of rscode and 5 of zed give no 95% interval');
	expect(five.code).toBe(1);
});
