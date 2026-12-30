#!/usr/bin/env bun
// Prints every place the ledger and the GitHub issues of rokartur/rscode disagree, and exits 1 if any. A row names an issue
// as `rscode#N` in any cell. Open issues still labeled needs-triage are only counted. Needs gh: bun port/tools/ledger/ledger-issues.ts
import { readLedger } from './ledger.ts';

const closedStatuses = ['done', 'decided', 'verified', 'removed', 'n/a'];

const gh = Bun.spawnSync(['gh', 'issue', 'list', '-R', 'rokartur/rscode', '--state', 'all', '--limit', '10000', '--json', 'number,title,state,labels']);
if (gh.exitCode !== 0) {
	throw new Error(`gh issue list failed: ${gh.stderr.toString()}`);
}
const issues = new Map<number, { title: string; state: string; labels: { name: string }[] }>();
for (const issue of JSON.parse(gh.stdout.toString())) {
	issues.set(issue.number, issue);
}

const { openWork, doneWork, units } = readLedger();
const rows = [...[...openWork, ...doneWork].map(line => ({ line, status: line.split(' | ')[2] })), ...units.map(line => ({ line, status: line.split(' | ')[3] }))];
const named = new Set<number>();
const errors: string[] = [];
for (const { line, status } of rows) {
	const row = line.split(' | ').slice(0, 2).join(' | ');
	for (const match of line.matchAll(/rscode#(\d+)/g)) {
		const number = Number(match[1]);
		const issue = issues.get(number);
		named.add(number);
		if (!issue) {
			errors.push(`${row} |: rscode#${number} is not an issue`);
		} else if (issue.state === 'OPEN' && closedStatuses.includes(status)) {
			errors.push(`${row} |: ${status}, but rscode#${number} "${issue.title}" is open`);
		} else if (issue.state === 'CLOSED' && !closedStatuses.includes(status)) {
			errors.push(`${row} |: ${status}, but rscode#${number} "${issue.title}" is closed`);
		}
	}
}

let untriaged = 0;
for (const [number, issue] of issues) {
	if (issue.state !== 'OPEN' || named.has(number)) {
		continue;
	}
	if (issue.labels.some(label => label.name === 'needs-triage')) {
		untriaged++;
	} else {
		errors.push(`rscode#${number} "${issue.title}" is open, but no ledger row names it`);
	}
}

for (const error of errors) {
	console.log(error);
}
console.log(`${untriaged} open issues still need triage (label needs-triage), not checked against the ledger.`);
process.exit(errors.length > 0 ? 1 : 0);
