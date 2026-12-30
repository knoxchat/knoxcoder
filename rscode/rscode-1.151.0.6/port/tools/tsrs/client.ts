// Bundled at package time (package.ts::bundleClient) into the TypeScript extension's out/tsrs-client.js. The editor
// features are Microsoft's TypeScript 7 client, fetched at a pinned commit; tsrs.js decides when to start it.
import * as vscode from 'vscode';
import { ActiveJsTsEditorTracker } from '../../../native/target/tsrs/typescript/packages/vscode-typescript/src/activeJsTsEditorTracker';
import { Client } from '../../../native/target/tsrs/typescript/packages/vscode-typescript/src/client';
import { registerServerCommands } from '../../../native/target/tsrs/typescript/packages/vscode-typescript/src/commands';
import type { SerializedContentMapperContribution } from '../../../native/target/tsrs/typescript/packages/vscode-typescript/src/contentMapperContributions';
import { LspMiddlewareRegistry } from '../../../native/target/tsrs/typescript/packages/vscode-typescript/src/lspMiddleware';
import { ProjectStatus } from '../../../native/target/tsrs/typescript/packages/vscode-typescript/src/projectStatus';
import type { TelemetryReporter } from '../../../native/target/tsrs/typescript/packages/vscode-typescript/src/telemetryReporting';
import { contentMappersEnabled, jsTsLanguageModes } from '../../../native/target/tsrs/typescript/packages/vscode-typescript/src/util';
import { workspaceSymbolSendRequestMiddleware } from '../../../native/target/tsrs/typescript/packages/vscode-typescript/src/workspaceSymbolMiddleware';
import { registerFileReferences } from './fileReferences';
import { registerPasteImports } from './pasteImports';

const noTelemetry: TelemetryReporter = {
	sendTelemetryEvent() { },
	sendTelemetryErrorEvent() { },
	sendTelemetryEventUntyped() { },
	sendTelemetryErrorEventUntyped() { },
	dispose() { },
};

export function createClient(
	exe: { path: string; version: string },
	output: vscode.LogOutputChannel,
	updatesImportsOnMove: (newUri: vscode.Uri) => boolean,
	updatesImportsOnPaste: (document: vscode.TextDocument) => boolean,
	mdxContributions: (mdx: vscode.Extension<unknown> | undefined) => SerializedContentMapperContribution[],
) {
	const middleware = new LspMiddlewareRegistry((method, error) => output.error(`${method}: ${error}`), [workspaceSymbolSendRequestMiddleware]);
	const client = new Client(output, () => {
		projectStatus.onLanguageServerInitialized();
		registerMappers();
	}, noTelemetry, middleware);
	// Sent at every start, also after a crash: a new process knows no mappers.
	const registerMappers = () => client.setContentMapperContributions(mdxContributions(vscode.extensions.getExtension('unifiedjs.vscode-mdx')), [])
		.catch(error => output.error(`Cannot register the MDX content mapper: ${error}`));
	const options = client['clientOptions'];
	options.initializationOptions.enableTelemetry = false;
	options.middleware!.workspace!.willRenameFiles = async (event, next) => {
		const files = event.files.filter(file => updatesImportsOnMove(file.newUri));
		return files.length ? next({ ...event, files }) : undefined;
	};
	// Content mappers run code a folder's tsconfig names, and a window stays trusted when an untrusted folder joins it.
	// Client.start assigns this option, and vscode-languageclient reads it again when it restarts a crashed server.
	const trustedFolders = new Set<string>();
	Object.defineProperty(options.initializationOptions, 'runExternalCode', {
		enumerable: true,
		get: () => contentMappersEnabled() && vscode.workspace.isTrusted && (vscode.workspace.workspaceFolders ?? []).every(folder => trustedFolders.has(folder.uri.toString())),
		set() { },
	});
	const findTrusted = (folders: readonly vscode.WorkspaceFolder[]) => Promise.all(folders.map(async ({ uri }) => {
		const trusted = await vscode.workspace.isResourceTrusted(uri).then(answer => answer === true, () => false);
		if (trusted) trustedFolders.add(uri.toString());
	}));

	let disposed = false;
	let starting: Promise<void> | undefined;
	const server = async () => {
		await starting;
		return client['client']!;
	};

	const editorTracker = new ActiveJsTsEditorTracker();
	const projectStatus = new ProjectStatus(client, editorTracker);
	const features = vscode.Disposable.from(editorTracker, projectStatus, registerServerCommands(output), showVersion(exe.version),
		registerFileReferences(server), registerPasteImports(client['documentSelector'], server, output, updatesImportsOnPaste),
		// MDX can be enabled or disabled while tsrs runs.
		vscode.extensions.onDidChange(registerMappers),
		vscode.workspace.onDidChangeWorkspaceFolders(({ added, removed }) => {
			for (const folder of removed) trustedFolders.delete(folder.uri.toString());
			void findTrusted(added);
		}));

	async function start() {
		await findTrusted(vscode.workspace.workspaceFolders ?? []);
		if (!disposed) await client.start(exe);
	}

	return {
		start: () => starting = start(),
		getProjectInfo: (uri: string, token: vscode.CancellationToken) => client.getProjectInfo(uri, token),
		async dispose() {
			disposed = true;
			features.dispose();
			// vscode-languageclient 11 throws when it is stopped while it starts.
			if (!client.isInitialized) await starting?.catch(() => { });
			await client.dispose();
		},
	};
}

function showVersion(version: string) {
	const item = vscode.languages.createLanguageStatusItem('typescript.version', jsTsLanguageModes);
	item.name = 'TypeScript Version';
	item.text = version;
	item.detail = 'TypeScript version (tsrs)';
	item.command = { command: 'typescript.openTsServerLog', title: 'Open Log' };
	return item;
}
