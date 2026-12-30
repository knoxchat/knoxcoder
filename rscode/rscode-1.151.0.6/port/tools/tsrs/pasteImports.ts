import * as path from 'node:path';
import * as vscode from 'vscode';
import type { CodeAction, Diagnostic, LanguageClient, Position, TextEdit } from 'vscode-languageclient/node';
import { applyFix, changedPart, offsetAt, positionAt, type Pasted } from './pastedText';

const kind = vscode.DocumentDropOrPasteEditKind.TextUpdateImports.append('jsts');
const copiedFromMime = 'application/vnd.code.jsts.metadata';
// Codes of "Cannot find name", its "did you mean" and "install types" forms, namespaces, shorthand properties and JSX.
const missingName = new Set([2304, 2503, 2552, 2580, 2581, 2582, 2583, 2584, 2591, 2592, 2593, 2662, 2663, 2686, 2693, 2833, 2874, 18004]);
const eagerTimeout = 200;

interface CopiedFrom { uri: string; start: Position }

class ImportsPasteEdit extends vscode.DocumentPasteEdit {
	constructor(insertText: string, readonly pending?: Promise<vscode.WorkspaceEdit | undefined>) {
		super(insertText, vscode.l10n.t('Paste with imports'), kind);
		this.yieldTo = [vscode.DocumentDropOrPasteEditKind.Text.append('plain')];
	}
}

// languageFeatures/copyPaste.ts. TypeScript 7 has no getPasteEdits request, so the imports come from its quick fixes.
export function registerPasteImports(
	selector: vscode.DocumentSelector,
	server: () => Promise<LanguageClient>,
	output: vscode.LogOutputChannel,
	enabled: (document: vscode.TextDocument) => boolean,
) {
	return vscode.languages.registerDocumentPasteEditProvider(selector, {
		prepareDocumentPaste(document, ranges, dataTransfer) {
			if (!enabled(document) || ranges.length !== 1) return;
			// An empty selection copies its line.
			const start = ranges[0].isEmpty ? ranges[0].start.with({ character: 0 }) : ranges[0].start;
			const copiedFrom: CopiedFrom = { uri: document.uri.toString(), start: { line: start.line, character: start.character } };
			dataTransfer.set(copiedFromMime, new vscode.DataTransferItem(JSON.stringify(copiedFrom)));
		},
		async provideDocumentPasteEdits(document, ranges, dataTransfer) {
			if (!enabled(document) || ranges.length !== 1) return;
			const text = await dataTransfer.get('text/plain')?.asString();
			const metadata = await dataTransfer.get(copiedFromMime)?.asString();
			if (!text || !metadata) return;
			const copiedFrom: CopiedFrom = JSON.parse(metadata);
			if (copiedFrom.uri === document.uri.toString()) return;

			const pending = pasteWithImports(server, document, ranges[0], text, copiedFrom).catch(error => {
				output.error(`Paste with imports: ${error}`);
				return undefined;
			});
			const late = Symbol();
			const additionalEdit = await Promise.race([pending, new Promise<typeof late>(resolve => setTimeout(resolve, eagerTimeout, late))]);
			if (additionalEdit === late) return [new ImportsPasteEdit(text, pending)];
			if (!additionalEdit) return;
			const edit = new ImportsPasteEdit('');
			edit.additionalEdit = additionalEdit;
			return [edit];
		},
		async resolveDocumentPasteEdit(edit: ImportsPasteEdit) {
			const additionalEdit = await edit.pending;
			if (!additionalEdit) return edit;
			const resolved = new ImportsPasteEdit('');
			resolved.additionalEdit = additionalEdit;
			return resolved;
		},
	}, { providedPasteEditKinds: [kind], copyMimeTypes: [copiedFromMime], pasteMimeTypes: [copiedFromMime] });
}

let scratches = 0;

// Pastes into a scratch document only the server sees, and adds an import there for each pasted name that is missing.
async function pasteWithImports(server: () => Promise<LanguageClient>, document: vscode.TextDocument, range: vscode.Range, text: string, copiedFrom: CopiedFrom) {
	const before = document.getText();
	const start = document.offsetAt(range.start);
	const end = document.offsetAt(range.end);
	const client = await server();
	const source = await vscode.workspace.openTextDocument(vscode.Uri.parse(copiedFrom.uri));
	const directory = path.posix.dirname(document.uri.path);
	const uri = document.uri.with({ path: path.posix.join(directory, `__paste${++scratches}__${path.posix.basename(document.uri.path)}`) }).toString();

	let pasted: Pasted = { text: before.slice(0, start) + text + before.slice(end), start, end: start + text.length };
	let version = 1;
	const show = (text: string) => client.sendNotification('textDocument/didChange', { textDocument: { uri, version: ++version }, contentChanges: [{ text }] });
	const definitions = async (uri: string, position: Position) => {
		const answer = await client.sendRequest<any>('textDocument/definition', { textDocument: { uri }, position });
		return [answer ?? []].flat().map(({ targetUri, targetSelectionRange, uri, range }) => `${targetUri ?? uri}:${(targetSelectionRange ?? range).start.line}`);
	};
	const diagnose = async () => (await client.sendRequest<{ items?: Diagnostic[] }>('textDocument/diagnostic', { textDocument: { uri } })).items ?? [];
	// Imports go in front of a name, so its distance from the end of the paste stays the one it had when copied.
	const byPlace = (item: Diagnostic, { text, end }: Pasted) => `${item.code}@${end - offsetAt(text, item.range.end)}`;

	await client.sendNotification('textDocument/didOpen', { textDocument: { uri, languageId: document.languageId, version, text: pasted.text } });
	try {
		const tried = new Set<string>();
		for (;;) {
			const items = await diagnose();
			const nameOf = ({ range }: Diagnostic) => pasted.text.slice(offsetAt(pasted.text, range.start), offsetAt(pasted.text, range.end));
			// One tag can miss both its component and React, and a fix through `import * as ns` changes only one use of a name.
			const byName = (item: Diagnostic) => `${item.code}:${nameOf(item)}`;
			// React's 2874 goes before the tag's 2304: the server has no import for it on a dotted tag such as `<ns.Tag />`.
			const missing = items.sort((a, b) => Number(b.code) - Number(a.code)).find(item => {
				const offset = offsetAt(pasted.text, item.range.start);
				return missingName.has(Number(item.code)) && offset >= pasted.start && offset < pasted.end && !tried.has(byName(item)) && !tried.has(byPlace(item, pasted));
			});
			if (!missing) break;
			const name = nameOf(missing);
			const failed = byName(missing);
			const place = byPlace(missing, pasted);
			tried.add(failed).add(place);

			const offset = offsetAt(pasted.text, missing.range.start);
			const inCopy = positionAt(text, text.length - (pasted.end - offset));
			const line = copiedFrom.start.line + inCopy.line;
			const character = inCopy.character + (inCopy.line ? 0 : copiedFrom.start.character);
			// 2686 and 2874 can sit on a JSX tag while React is what is missing, so the tag's definition proves nothing.
			const provenByDefinition = ![2686, 2874].includes(Number(missing.code));
			if (provenByDefinition && (line >= source.lineCount || !source.lineAt(line).text.startsWith(name, character))) continue;
			const original = provenByDefinition ? await definitions(copiedFrom.uri, { line, character }) : [];

			const fixes = await client.sendRequest<CodeAction[] | null>('textDocument/codeAction', {
				textDocument: { uri }, range: missing.range, context: { diagnostics: [missing], only: ['quickfix'] },
			});
			for (const fix of fixes ?? []) {
				const edits: TextEdit[] | undefined = fix.edit?.changes?.[uri];
				const fixed = edits && applyFix(pasted, edits);
				if (!fixed) continue;
				await show(fixed.text);
				// Several modules can export the name: only the import of the symbol the copied code used is right.
				const right = provenByDefinition
					? (await definitions(uri, positionAt(fixed.text, fixed.end - (pasted.end - offset)))).some(definition => original.includes(definition))
					: !(await diagnose()).some(item => byPlace(item, fixed) === place);
				if (right) {
					pasted = fixed;
					tried.delete(failed);
					break;
				}
				await show(pasted.text);
			}
		}
	} finally {
		await client.sendNotification('textDocument/didClose', { textDocument: { uri } });
	}

	const inserted = pasted.text.slice(pasted.start, pasted.end);
	const header = changedPart(before.slice(0, start), pasted.text.slice(0, pasted.start));
	const below = changedPart(before.slice(end), pasted.text.slice(pasted.end));
	if (inserted === text && !header && !below) return undefined;
	const edits = [vscode.TextEdit.replace(range, inserted)];
	if (header) edits.unshift(vscode.TextEdit.replace(new vscode.Range(document.positionAt(header.start), document.positionAt(header.end)), header.text));
	if (below) edits.push(vscode.TextEdit.replace(new vscode.Range(document.positionAt(end + below.start), document.positionAt(end + below.end)), below.text));
	const edit = new vscode.WorkspaceEdit();
	edit.set(document.uri, edits);
	return edit;
}
