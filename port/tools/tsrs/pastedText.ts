import type { Position, TextEdit } from 'vscode-languageclient/node';

/** A document's text with the paste applied; the pasted part runs from `start` to `end`. */
export interface Pasted { text: string; start: number; end: number }

export function offsetAt(text: string, { line, character }: Position) {
	let lineStart = 0;
	for (; line > 0; line--) lineStart = text.indexOf('\n', lineStart) + 1;
	return lineStart + character;
}

export function positionAt(text: string, offset: number): Position {
	const lines = text.slice(0, offset).split('\n');
	return { line: lines.length - 1, character: lines[lines.length - 1].length };
}

/** `undefined` when an edit crosses the start or the end of the paste. */
export function applyFix({ text, start, end }: Pasted, edits: TextEdit[]): Pasted | undefined {
	const changes = edits.map(({ range, newText }) => ({ from: offsetAt(text, range.start), to: offsetAt(text, range.end), newText }));
	// Last first keeps the other offsets valid; edits at one offset keep their order in the text.
	changes.reverse().sort((a, b) => b.from - a.from);
	for (const { from, to, newText } of changes) {
		const grown = newText.length - (to - from);
		text = text.slice(0, from) + newText + text.slice(to);
		if (from >= end) continue;
		if (from < start && to <= start) start += grown;
		else if (from < start || to > end) return undefined;
		end += grown;
	}
	return { text, start, end };
}

/** The smallest replacement that turns `before` into `after`. */
export function changedPart(before: string, after: string) {
	if (before === after) return undefined;
	const shorter = Math.min(before.length, after.length);
	let start = 0;
	while (start < shorter && before[start] === after[start]) start++;
	let same = 0;
	while (same < shorter - start && before[before.length - 1 - same] === after[after.length - 1 - same]) same++;
	return { start, end: before.length - same, text: after.slice(start, after.length - same) };
}
