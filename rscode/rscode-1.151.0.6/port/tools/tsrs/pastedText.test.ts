import { expect, test } from 'bun:test';
import { applyFix, changedPart, offsetAt, positionAt } from './pastedText.ts';

const insert = (line: number, character: number, newText: string) => ({ range: { start: { line, character }, end: { line, character } }, newText });

test('offsets and positions agree, with LF and CRLF', () => {
	for (const text of ['a\nbc\n', 'a\r\nbc\r\n']) {
		const offset = text.indexOf('c');
		expect(positionAt(text, offset)).toEqual({ line: 1, character: 1 });
		expect(offsetAt(text, { line: 1, character: 1 })).toBe(offset);
	}
});

test('a fix keeps track of the pasted text', () => {
	const pasted = { text: 'import a;\nold;\nnew;\n', start: 15, end: 19 };
	expect(pasted.text.slice(pasted.start, pasted.end)).toBe('new;');
	const above = applyFix(pasted, [insert(1, 0, 'import b;\n'), insert(1, 0, 'import c;\n')])!;
	expect(above.text).toBe('import a;\nimport b;\nimport c;\nold;\nnew;\n');
	expect(above.text.slice(above.start, above.end)).toBe('new;');

	const atTheTop = applyFix({ text: 'new;', start: 0, end: 4 }, [insert(0, 0, 'import b;\n')])!;
	expect(atTheTop.text.slice(atTheTop.start, atTheTop.end)).toBe('import b;\nnew;');

	const below = applyFix({ text: 'new;\nimport a;\n', start: 0, end: 5 }, [insert(1, 0, 'import b;\n')])!;
	expect(below).toEqual({ text: 'new;\nimport b;\nimport a;\n', start: 0, end: 5 });

	expect(applyFix(pasted, [{ range: { start: { line: 2, character: 1 }, end: { line: 3, character: 0 } }, newText: '' }])).toBeUndefined();
	expect(applyFix(pasted, [{ range: { start: { line: 1, character: 0 }, end: { line: 2, character: 1 } }, newText: '' }])).toBeUndefined();
});

test('the changed part is the smallest replacement', () => {
	expect(changedPart('same', 'same')).toBeUndefined();
	for (const [before, after] of [['import { a } from "x";\n', 'import { a, b } from "x";\n'], ['', 'import b;\n'], ['aa', 'aaa'], ['aaa', 'a']]) {
		const { start, end, text } = changedPart(before, after)!;
		expect(before.slice(0, start) + text + before.slice(end)).toBe(after);
	}
	expect(changedPart('import { a } from "x";', 'import { a, b } from "x";')).toEqual({ start: 10, end: 10, text: ', b' });
});
