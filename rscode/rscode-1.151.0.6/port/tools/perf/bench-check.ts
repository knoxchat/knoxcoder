#!/usr/bin/env bun
// The performance gate (docs/performance.md): compares one run of port/tools/perf/bench with the budgets of
// port/budgets.json and exits 1 when a median is over its budget by more than the metric's noise margin.
//   port/tools/perf/bench > run.tsv && bun port/tools/perf/bench-check.ts run.tsv [app] [reference app]
// `app` is the bench name of the port (default rscode). With a reference app of the same run (zed), the port must also
// not be behind the reference times the ratio budgets.json allows for it (1 when it names none: as good as the
// reference). That compares the two apps round by round, so the load they shared cancels out: BEHIND or AHEAD when the
// whole 95% interval of the median difference is on one side of 0, UNCLEAR when the run cannot tell. The budgets are
// macOS's: a Linux run needs a reference app and is only compared with it.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

const [runFile, app = 'rscode', reference] = process.argv.slice(2);
if (!runFile) {
	console.error('usage: bun port/tools/perf/bench-check.ts <run.tsv> [app] [reference app]');
	process.exit(2);
}
const budgets = JSON.parse(readFileSync(process.env.BUDGETS ?? join(import.meta.dir, '../../budgets.json'), 'utf8'));
const medians = new Map<string, number>();
const samples = new Map<string, number[]>();
for (const line of readFileSync(runFile, 'utf8').split('\n').slice(1)) {
	const [name, metric, median, values] = line.split('\t');
	if (median) {
		medians.set(`${name} ${metric}`, Number(median));
		samples.set(`${name} ${metric}`, values.trim().split(' ').map(Number));
	}
}

// The exact 95% interval of a median: the order statistics that a fair coin leaves out at most 2.5% of the time on each
// side. It assumes nothing about the shape of the noise and drops no outlier; under 6 values there is none.
function medianInterval(values: number[]): [number, number] | undefined {
	const sorted = values.toSorted((a, b) => a - b);
	let outside = 0;
	// In logarithms: 0.5 ** 1075 is 0, and the tail would never grow.
	let logProbability = sorted.length * Math.log(0.5);
	let tail = Math.exp(logProbability);
	while (tail <= 0.025) {
		outside++;
		logProbability += Math.log((sorted.length - outside + 1) / outside);
		tail += Math.exp(logProbability);
	}
	return outside > 0 ? [sorted[outside - 1], sorted[sorted.length - outside]] : undefined;
}

const linux = medians.has(`${app} max_user_watches`);
if (linux && !reference) {
	console.error('bench-check: Linux has no budgets, name a reference app of the run');
	process.exit(2);
}
const unbudgeted = ['extension_s', 'peak_anonymous_mib', 'pss_mib', 'anonymous_mib'];
const failures: string[] = [];
for (const metric of [...Object.keys(budgets.metrics), ...unbudgeted]) {
	const measured = medians.get(`${app} ${metric}`);
	const budgeted = !linux && metric in budgets.metrics;
	if (measured === undefined) {
		if (budgeted) {
			failures.push(`${metric}: the run has no row for ${app}`);
		}
		continue;
	}
	if (budgeted) {
		const { budget, margin } = budgets.metrics[metric];
		const limit = budget * (1 + margin);
		const verdict = measured > limit ? 'OVER' : 'ok';
		console.log(`${verdict}\t${metric}\t${measured}\tbudget ${budget} +${margin * 100}% = ${limit.toFixed(2)}`);
		if (measured > limit) {
			failures.push(`${metric}: ${measured} is over the budget ${budget} by more than ${margin * 100}%`);
		}
	}
	if (!reference) {
		continue;
	}
	const own = samples.get(`${app} ${metric}`)!;
	const others = samples.get(`${reference} ${metric}`) ?? [];
	// Zed, Winc and Wu do not run the test extension.
	if (metric === 'extension_s' && others.length === 0) {
		continue;
	}
	const ratio = budgets.against?.[reference]?.[metric] ?? 1;
	const interval = own.length === others.length ? medianInterval(own.map((value, round) => value - others[round] * ratio)) : undefined;
	if (!interval) {
		failures.push(`${metric}: ${own.length} rounds of ${app} and ${others.length} of ${reference} give no 95% interval, it takes 6 of each`);
		continue;
	}
	const [low, high] = interval;
	const against = `${reference} ${medians.get(`${reference} ${metric}`)} x${ratio}, difference ${low.toFixed(2)} to ${high.toFixed(2)}`;
	console.log(`${low > 0 ? 'BEHIND' : high < 0 ? 'AHEAD' : 'UNCLEAR'}\t${metric}\t${measured}\t${against}`);
	if (low > 0) {
		failures.push(`${metric}: ${measured} is behind ${against}`);
	}
}
const load = medians.get(`${app} load`);
if (load !== undefined && load > budgets.max_load) {
	console.log(`note: the 1-minute load was ${load} (over ${budgets.max_load}). A time over its budget at this load is no result: run again on a quiet machine.`);
}
for (const failure of failures) {
	console.log(`FAIL ${failure}`);
}
const passed = linux ? `no metric is proven behind ${reference}` : 'every metric is within its budget';
console.log(failures.length === 0 ? `bench-check: ${passed}` : `bench-check: ${failures.length} over budget`);
process.exit(failures.length > 0 ? 1 : 0);
