// port/tools/perf/memory-soak: repeats a workload and fails when the window process's footprint keeps growing (issue 116).
// browse: 40 files not opened before, each scrolled, then closed. typing: 300 edits in a file, reverted and closed.
// all: Quick Open, Find in Files, and the same 60 files opened and closed.
const assert = require('assert');
const vscode = require('vscode');
const { execFileSync } = require('child_process');

const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const rounds = Number(process.env.ROUNDS || 20);
const mode = process.env.MODE || 'browse';

// footprint(1) of the window process, which starts the extension host.
function footprintMib() {
	const out = execFileSync('/usr/bin/footprint', ['-p', String(process.ppid)], { encoding: 'utf8' });
	const [, value, unit] = out.match(/Footprint:\s+([\d.]+)\s+(\w+)/);
	return Number(value) * ({ KB: 1 / 1024, MB: 1, GB: 1024 })[unit];
}

const median = values => [...values].sort((a, b) => a - b)[Math.floor(values.length / 2)];

async function browse(files, round) {
	for (const uri of files.slice(round * 40, round * 40 + 40)) {
		const editor = await vscode.window.showTextDocument(uri, { preview: false });
		for (let line = 0; line < Math.min(editor.document.lineCount, 2000); line += 40) {
			editor.revealRange(new vscode.Range(line, 0, line, 0));
			await sleep(16);
		}
	}
	await vscode.commands.executeCommand('workbench.action.closeAllEditors');
}

async function typing(files, round) {
	const editor = await vscode.window.showTextDocument(files[round % files.length]);
	for (let i = 0; i < 300; i++) {
		await editor.edit(builder => builder.insert(new vscode.Position(i % 50, 0), 'let x = 1; '));
	}
	await vscode.commands.executeCommand('workbench.action.files.revert');
	await vscode.commands.executeCommand('workbench.action.closeActiveEditor');
}

async function all(files, round) {
	for (const filter of ['a', 'co', 'con', 'cont', 'contr', 'controller', 'index.ts', 'zz']) {
		await vscode.commands.executeCommand('workbench.action.quickOpen', filter);
		await sleep(400);
	}
	await vscode.commands.executeCommand('workbench.action.closeQuickOpen');
	await vscode.commands.executeCommand('workbench.action.findInFiles', { query: round % 2 ? 'function' : 'return', triggerSearch: true });
	await sleep(3000);
	await vscode.commands.executeCommand('search.action.clearSearchResults');
	for (const uri of files.slice(0, 60)) {
		await vscode.window.showTextDocument(uri, { preview: false });
	}
	await vscode.commands.executeCommand('workbench.action.closeAllEditors');
}

exports.run = async () => {
	const workload = { browse, typing, all }[mode];
	assert(workload, `MODE ${mode}: browse, typing or all`);
	const files = await vscode.workspace.findFiles('**/*.{ts,rs,js,md,json,css}', '**/node_modules/**', (rounds + 1) * 40);
	const samples = [];
	for (let round = 1; round <= rounds; round++) {
		await workload(files, round);
		await sleep(1500);
		samples.push(footprintMib());
		console.log(`round ${round}: ${samples.at(-1).toFixed(0)} MiB`);
	}
	// The first rounds fill caches up to their bounds; growth after them is a leak.
	const early = median(samples.slice(2, 7));
	const late = median(samples.slice(-5));
	console.log(`median of rounds 3 to 7: ${early.toFixed(0)} MiB, of the last 5: ${late.toFixed(0)} MiB`);
	assert(late <= early * 1.3, `the footprint grew from ${early.toFixed(0)} to ${late.toFixed(0)} MiB`);
};
