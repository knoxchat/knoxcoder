import { expect, mock, test } from 'bun:test';

const microsoft = '../../../native/target/tsrs/typescript/packages/vscode-typescript/src';
const disposable = { dispose() {} };
const listener = () => disposable;

const sent: unknown[][] = [];
let running = () => {};
let extensionsChanged = () => {};
let options: { initializationOptions: { runExternalCode?: boolean }; middleware: object };
let mdx: object | undefined = {};
const untrusted = new Set<string>();
const workspace = {
	isTrusted: true, workspaceFolders: ['a', 'b'].map(uri => ({ uri })), onDidChangeWorkspaceFolders: listener,
	isResourceTrusted: async (uri: string) => !untrusted.has(uri),
};
mock.module('vscode', () => ({
	workspace,
	extensions: { getExtension: () => mdx, onDidChange: (changed: () => void) => (extensionsChanged = changed, disposable) },
	languages: { createLanguageStatusItem: () => ({ ...disposable }) },
	Disposable: { from: () => disposable },
}));
mock.module(`${microsoft}/client`, () => ({
	Client: class {
		clientOptions = options = { initializationOptions: {}, middleware: { workspace: {} } };
		constructor(_output: object, initialized: () => void) { running = initialized; }
		async start() { running(); }
		async setContentMapperContributions(contributions: unknown[]) { sent.push(contributions); }
	},
}));
mock.module(`${microsoft}/activeJsTsEditorTracker`, () => ({ ActiveJsTsEditorTracker: class {} }));
mock.module(`${microsoft}/commands`, () => ({ registerServerCommands: listener }));
mock.module(`${microsoft}/lspMiddleware`, () => ({ LspMiddlewareRegistry: class {} }));
mock.module(`${microsoft}/projectStatus`, () => ({ ProjectStatus: class { onLanguageServerInitialized() {} } }));
mock.module(`${microsoft}/util`, () => ({ contentMappersEnabled: () => true, jsTsLanguageModes: [] }));
mock.module(`${microsoft}/workspaceSymbolMiddleware`, () => ({ workspaceSymbolSendRequestMiddleware: {} }));
mock.module('./fileReferences', () => ({ registerFileReferences: listener }));
mock.module('./pasteImports', () => ({ registerPasteImports: listener }));
const { createClient } = await import('./client.ts');

test('tsrs gets the MDX mapper at each start and when MDX is switched, and runs mappers only where every folder is trusted', async () => {
	const start = async () => {
		await createClient({ path: 'tsrs', version: '7' }, { error() {} } as never, () => true, () => true, mdx => mdx ? ['mdx'] as never : []).start();
		return options.initializationOptions.runExternalCode;
	};

	expect(await start()).toBe(true);
	running();
	mdx = undefined;
	extensionsChanged();
	expect(sent).toEqual([['mdx'], ['mdx'], []]);

	untrusted.add('b');
	expect(await start()).toBe(false);
	untrusted.clear();
	workspace.isTrusted = false;
	expect(await start()).toBe(false);
});
