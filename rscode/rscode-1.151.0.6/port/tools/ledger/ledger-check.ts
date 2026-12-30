#!/usr/bin/env bun
// Checks that the ledger's Work and Units tables agree (port/ledger.md, port/ledger/); prints each disagreement and exits 1 if any.
// Run after editing the ledger: bun port/tools/ledger/ledger-check.ts
import { readLedger } from './ledger.ts';

const { openWork, doneWork, units } = readLedger();

const workStatuses = ['open', 'in progress', 'waiting on Artur', 'later', 'done', 'decided'];
const unitStatuses = ['todo', 'stub', 'ported', 'verified', 'removed', 'n/a'];
const gapClasses = ['1', '2', '3', 'scheduling', 'linux'];
const unfinished = (status: string) => ['ported', 'todo', 'stub'].includes(status);
const maxEvidence = 2000;
const errors: string[] = [];

const milestones = new Map<string, string>();
for (const line of [...openWork, ...doneWork]) {
	const [area, item, status] = line.slice(1, -1).split('|').map(cell => cell.trim());
	if (!workStatuses.includes(status)) {
		errors.push(`Work ${item}: unknown status "${status}"`);
	}
	if ((status === 'done') !== doneWork.includes(line)) {
		errors.push(`Work ${item}: ${status}, so its row belongs in ${status === 'done' ? 'port/ledger/done.md' : 'port/ledger.md'}`);
	}
	if (area === 'Milestones') {
		milestones.set(item.match(/^M\d+/)![0], status);
	}
}

// Evidence may hold `|` (MOCHA_GREP alternations), so the row ends at the last cell.
const unitsOf = new Map<string, string[]>();
for (const line of units) {
	const match = line.match(/^\| (\S+) \| [^|]+ \| (M\d+)? ?\| (\S+) \| ([^|]*?) ?\| (.*) \|$/);
	if (!match) {
		errors.push(`unit row does not parse: ${line.slice(0, 80)}`);
		continue;
	}
	const [, id, milestone, status, gapCell, evidence] = match;
	const gaps = gapCell ? gapCell.split(' <br> ') : [];
	// Evidence names the checks; the story behind them goes to port/notes.md.
	if (evidence.length > maxEvidence) {
		errors.push(`\`${id}\`: evidence is ${evidence.length} chars, over ${maxEvidence}`);
	}
	if (!unitStatuses.includes(status)) {
		errors.push(`\`${id}\`: unknown status "${status}"`);
	}
	if (milestone && !milestones.has(milestone)) {
		errors.push(`\`${id}\`: ${milestone} is not a Work milestone row`);
	}
	if (milestone) {
		unitsOf.set(milestone, [...(unitsOf.get(milestone) ?? []), status]);
	}
	if (unfinished(status) && !milestone) {
		errors.push(`\`${id}\` (${status}) has no milestone`);
	}
	if (status === 'ported' && gaps.length === 0) {
		errors.push(`\`${id}\`: ported with no open gap`);
	}
	for (const gap of gaps) {
		const gapClass = gap.match(/^\[(\S+)(?: [SML])?\] /)?.[1];
		if (!gapClass || !gapClasses.includes(gapClass)) {
			errors.push(`\`${id}\`: gap without a known [class size]: ${gap.slice(0, 60)}`);
		}
		if (gapClass === '3' && !unfinished(status)) {
			errors.push(`\`${id}\`: an open class 3 gap, but the row is ${status}`);
		}
	}
}

for (const [milestone, status] of milestones) {
	const units = unitsOf.get(milestone) ?? [];
	const open = units.filter(unfinished).length;
	if (status === 'done' && open > 0) {
		errors.push(`${milestone}: done, but ${open} of its unit rows are not verified`);
	}
	// A milestone's own Work rows ("M29 uplift") keep it open after its units are verified.
	const openItems = openWork.filter(line => line.startsWith(`| ${milestone} `)).length;
	if (status !== 'done' && units.length > 0 && open === 0 && openItems === 0) {
		errors.push(`${milestone}: ${status}, but every unit row is verified, removed or n/a`);
	}
}

for (const error of errors) {
	console.log(error);
}
process.exit(errors.length > 0 ? 1 : 0);
