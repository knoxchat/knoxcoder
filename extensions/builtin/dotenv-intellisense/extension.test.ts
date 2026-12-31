import { afterEach, expect, mock, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, readdir, rename, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, relative } from 'node:path';

type Uri = { path: string };
type Complete = (document: { uri: Uri; languageId: string; lineAt(): { text: string } }, position: { character: number; translate(line: number, character: number): number }) => Promise<{ label: string; detail: string; range: { start: number; end: { character: number } } }[]>;

let complete: Complete;
let root: string;
let beforeReadDirectory = async (_: string) => {};
let afterReadDirectory = async (_: string) => {};
let beforeReadFile = async (_: string) => {};

async function fsCall<T>(read: () => Promise<T>): Promise<T> {
	try {
		return await read();
	} catch (error) {
		if ((error as NodeJS.ErrnoException).code === 'ENOENT') {
			throw Object.assign(new Error('File not found'), { code: 'FileNotFound' });
		}
		throw error;
	}
}

mock.module('vscode', () => ({
	Uri: { joinPath: (uri: Uri, part: string) => ({ path: join(uri.path, part) }) },
	FileType: { File: 1, Directory: 2 },
	CompletionItemKind: { Constant: 20 },
	CompletionItem: class { constructor(readonly label: string) {} },
	Range: class { constructor(readonly start: number, readonly end: { character: number }) {} },
	workspace: {
		getWorkspaceFolder: () => ({ uri: { path: root } }),
		asRelativePath: (uri: Uri) => relative(root, uri.path),
		fs: {
			readDirectory: async (uri: Uri) => {
				await beforeReadDirectory(uri.path);
				const entries = await fsCall(() => readdir(uri.path, { withFileTypes: true }));
				await afterReadDirectory(uri.path);
				return entries.map(entry => [entry.name, entry.isFile() ? 1 : 2]);
			},
			readFile: async (uri: Uri) => {
				await beforeReadFile(uri.path);
				return fsCall(() => readFile(uri.path));
			},
		},
	},
	languages: {
		registerCompletionItemProvider: (_: unknown, provider: { provideCompletionItems: Complete }) => {
			complete = provider.provideCompletionItems;
			return { dispose() {} };
		},
	},
}));

require('./extension.js').activate({ subscriptions: [] });

async function completeEnv() {
	const character = 'process.env.APP'.length;
	return complete(
		{ uri: { path: join(root, 'src/file.js') }, languageId: 'javascript', lineAt: () => ({ text: 'process.env.APP' }) },
		{ character, translate: (_, delta) => character + delta },
	);
}

async function makeWorkspace() {
	root = await mkdtemp(join(tmpdir(), 'dotenv-completion-'));
	await mkdir(join(root, 'src'));
	await writeFile(join(root, '.env'), 'APP_ROOT=example\n');
	await writeFile(join(root, 'src/.env.local'), 'APP_LOCAL=example\n');
}

afterEach(async () => {
	beforeReadDirectory = afterReadDirectory = beforeReadFile = async () => {};
	await rm(root, { recursive: true, force: true });
});

test('reads .env completions from a file folder and workspace root', async () => {
	await makeWorkspace();
	expect((await completeEnv()).map(item => [item.label, item.detail])).toEqual([['APP_LOCAL', join('src', '.env.local')], ['APP_ROOT', '.env']]);
});

test('keeps other .env completions when a listed file is renamed before reading', async () => {
	await makeWorkspace();
	await writeFile(join(root, 'src/.env.sibling'), 'APP_SIBLING=example\n');
	afterReadDirectory = async path => {
		if (path === join(root, 'src')) {
			await rename(join(path, '.env.local'), join(path, 'moved.txt'));
		}
	};
	expect((await completeEnv()).map(item => [item.label, item.detail])).toEqual([['APP_SIBLING', join('src', '.env.sibling')], ['APP_ROOT', '.env']]);
});

test('reads parent .env completions when the open document folder has gone away', async () => {
	await makeWorkspace();
	await rename(join(root, 'src'), join(root, 'moved'));
	expect((await completeEnv()).map(item => item.label)).toEqual(['APP_ROOT']);
});

test('does not hide unrelated file system errors', async () => {
	await makeWorkspace();
	const unavailable = Object.assign(new Error('File system unavailable'), { code: 'Unavailable' });
	beforeReadDirectory = async () => { throw unavailable; };
	await expect(completeEnv()).rejects.toBe(unavailable);
	beforeReadDirectory = async () => {};
	beforeReadFile = async () => { throw unavailable; };
	await expect(completeEnv()).rejects.toBe(unavailable);
});
