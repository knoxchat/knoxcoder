// Loaded by the packaged typescript-language-features extension in its normal (non-TSGO) registration.
const path = require('node:path');

// The TypeScript release that package.ts's tsrs version is ported from.
const typescriptVersion = '7.1.2';
exports.typescriptVersion = typescriptVersion;

const removedResolutions = ['node', 'node10', 'classic'];
const classicModules = ['amd', 'umd', 'system', 'none'];

// Package-name `extends` are not followed.
function effectiveOptions(file, read, chain, cache) {
	if (cache.has(file)) return cache.get(file);
	const config = read(file);
	if (!config) return {};
	const next = new Set(chain).add(file);
	let options = {};
	for (const base of [config.extends].flat()) {
		if (typeof base !== 'string') continue;
		const normalized = base.replace(/\\/g, '/');
		if (!/^\.\.?\//.test(normalized) && !path.isAbsolute(normalized)) continue;
		let target = path.resolve(path.dirname(file), normalized);
		if (read(target) === undefined && !target.endsWith('.json')) target += '.json';
		if (!next.has(target)) options = { ...options, ...effectiveOptions(target, read, next, cache) };
	}
	const merged = { ...options, ...config.compilerOptions };
	cache.set(file, merged);
	return merged;
}

function removedTs7Option(file, read) {
	const reads = new Map();
	const readOnce = path => {
		if (!reads.has(path)) reads.set(path, read(path));
		return reads.get(path);
	};
	const options = effectiveOptions(file, readOnce, new Set(), new Map());
	if (options.baseUrl != null) return 'baseUrl';
	const resolution = typeof options.moduleResolution === 'string' ? options.moduleResolution.toLowerCase() : undefined;
	if (resolution && removedResolutions.includes(resolution)) return `moduleResolution: ${options.moduleResolution}`;
	const module = typeof options.module === 'string' ? options.module.toLowerCase() : undefined;
	if (options.moduleResolution == null && module && classicModules.includes(module)) return `module: ${options.module}`;
	return undefined;
}
exports.removedTs7Option = removedTs7Option;

function workspaceRemovedOption(folderPaths, read) {
	for (const folder of folderPaths) {
		for (const name of ['tsconfig.json', 'jsconfig.json']) {
			const option = removedTs7Option(path.join(folder, name), read);
			if (option) return { name, option };
		}
	}
	return undefined;
}
exports.workspaceRemovedOption = workspaceRemovedOption;

// What tsrs does not read, with the value for which both services do the same.
const ignoredSettings = {
	'hover.maximumLength': 500,
	'preferences.includePackageJsonAutoImports': 'auto',
	'preferences.renameMatchingJsxTags': true,
	'suggest.completeFunctionCalls': false,
	'suggest.enabled': true,
	'suggest.names': true,
	'suggest.paths': true,
	'suggestionActions.enabled': true,
};
function usesIgnoredSetting(config) {
	return Object.entries(ignoredSettings).some(([name, standard]) => ['js/ts', 'typescript', 'javascript']
		.some(section => (config.get(`${section}.${name}`) ?? standard) !== standard));
}

function useTsrs(config, plugins, useWorkspaceSdk) {
	return config.get('js/ts.experimental.useTsrs', true) && !plugins.length && !usesIgnoredSetting(config)
		&& !['js/ts.tsserver.node.path', 'typescript.tsserver.nodePath'].some(key => config.get(key))
		&& !['js/ts.tsdk.path', 'typescript.tsdk'].some(key => selectsSdk(config.inspect(key), useWorkspaceSdk));
}
exports.useTsrs = useTsrs;

// What unifiedjs.vscode-mdx 2.0.3 registers through the API of Microsoft's TypeScript extension (its src/extension.js).
function mdxContributions(mdx) {
	if (!mdx) return [];
	const dist = name => path.join(mdx.extensionPath, 'dist', name);
	return [{
		contributorId: mdx.id,
		extensions: ['.mdx'],
		inferredProjectContribution: {
			manifest: {
				name: '@mdx-js/content-mapper',
				extensions: ['.mdx'],
				compilerOptions: ['allowJs', 'jsxImportSource'],
				exec: [process.execPath, dist('mdx-content-mapper.js')],
			},
			options: { remarkPlugins: [dist('remark-frontmatter.js'), dist('remark-gfm.js')] },
		},
	}];
}
exports.mdxContributions = mdxContributions;

// tsserver's versionManager.ts reads a workspace SDK only after the user picked "Use Workspace Version".
function selectsSdk(setting, useWorkspaceSdk) {
	return !!setting?.globalValue || useWorkspaceSdk && !!(setting?.workspaceValue || setting?.workspaceFolderValue);
}

// tsrs has no refactorings (extract, inline, move to a file). When the user asks for some, the window goes to tsserver, which has them,
// and the list opens again with them. The light bulb does not offer that, because it would show at every selection.
function registerRefactorings(vscode, tsserver) {
	const command = '_typescript.tsrs.refactor';
	const title = vscode.env.language.startsWith('zh') ? '更多重构...' : 'More Refactorings...';
	const { Refactor } = vscode.CodeActionKind;
	const provider = {
		provideCodeActions(document, range, context) {
			if (context.triggerKind !== vscode.CodeActionTriggerKind.Invoke || context.only && !Refactor.contains(context.only)) return undefined;
			const action = new vscode.CodeAction(title, context.only ?? Refactor);
			// A keybinding may take the preferred one only.
			action.isPreferred = !!context.only;
			action.command = { command, title, arguments: [document.uri, range, action.kind.value] };
			return [action];
		},
	};
	const languages = ['javascript', 'javascriptreact', 'typescript', 'typescriptreact'];
	const selector = languages.flatMap(language => ['file', 'untitled'].map(scheme => ({ language, scheme })));
	return vscode.Disposable.from(
		vscode.languages.registerCodeActionsProvider(selector, provider, { providedCodeActionKinds: [Refactor] }),
		vscode.commands.registerCommand(command, async (uri, { start, end }, kind) => {
			const client = tsserver();
			await vscode.window.withProgress({ location: vscode.ProgressLocation.Window, title }, async () => {
				await client.onReady(() => { });
				const file = client.toOpenTsFilePath(await vscode.workspace.openTextDocument(uri));
				const range = { startLine: start.line + 1, startOffset: start.character + 1, endLine: end.line + 1, endOffset: end.character + 1 };
				// It answers once the project is loaded.
				if (file) await client.execute('getApplicableRefactors', { file, ...range, triggerReason: 'invoked' }, new vscode.CancellationTokenSource().token);
			});
			await vscode.commands.executeCommand('editor.action.refactor', { kind });
		}),
	);
}

let parserWarned = false;
function readJsonc(file) {
	let parse;
	try {
		({ parse } = require('jsonc-parser'));
	} catch {
		if (!parserWarned) {
			parserWarned = true;
			console.error('tsrs: cannot load jsonc-parser, skipping the TypeScript 7 options check');
		}
		return undefined;
	}
	try {
		return parse(require('node:fs').readFileSync(file, 'utf8'), undefined, { allowTrailingComma: true }) ?? {};
	} catch {
		return undefined;
	}
}
exports.readJsonc = readJsonc;

// tsserver's projectInfo response. isImplicitProjectConfigFile in the extension's tsconfig.ts reads /dev/null/ as no config.
function projectInfoResponse({ configFilePath }) {
	return { type: 'response', body: { configFileName: configFilePath || '/dev/null/inferredProject1*' } };
}
exports.projectInfoResponse = projectInfoResponse;

// Feed the same lazy activation hook as tsserver. The base commands and the task provider read `clientHost` in place of
// tsserver's host: what tsrs cannot answer resolves the upstream Lazy, which switches the window to tsserver.
exports.create = function ({ pluginManager, lazyClientHost, workspaceState }) {
	const vscode = require('vscode');
	if (!useTsrs(vscode.workspace.getConfiguration(), pluginManager.plugins, workspaceState.get('typescript.useWorkspaceTsdk', false))) return undefined;
	const { Lazy } = require('./utils/lazy');
	const { API } = require('./tsServer/api');
	const { disabledSchemes } = require('./configuration/fileSchemes');
	const { doesResourceLookLikeATypeScriptFile } = require('./configuration/languageDescription');
	const { ElectronServiceConfigurationProvider } = require('./configuration/configuration.electron');
	const { default: TypeScriptServiceClient } = require('./typescriptServiceClient');
	const { readUnifiedConfig } = require('./utils/configuration');

	const keepsTsserver = folderPaths => {
		const found = workspaceRemovedOption(folderPaths, readJsonc);
		if (found) console.log(`tsrs: ${found.name} uses ${found.option}, which TypeScript 7 removed; using tsserver`);
		return !!found;
	};
	const rootPaths = () => (vscode.workspace.workspaceFolders ?? []).map(folder => folder.uri.fsPath);
	const updatesImportsOnMove = uri => readUnifiedConfig('updateImportsOnFileMove.enabled', 'prompt', {
		scope: null,
		fallbackSection: doesResourceLookLikeATypeScriptFile(uri) ? 'typescript' : 'javascript',
	}) !== 'never';
	const updatesImportsOnPaste = document => readUnifiedConfig('updateImportsOnPaste.enabled', true, {
		scope: document,
		fallbackSection: document.languageId.startsWith('typescript') ? 'typescript' : 'javascript',
	});

	const exe = { path: path.join(__dirname, '../tsrs', process.platform === 'win32' ? 'tsrs.exe' : 'tsrs'), version: typescriptVersion };
	const output = vscode.window.createOutputChannel('TypeScript (tsrs)', { log: true });
	let disposed = false;
	let client;
	let lastStart = Promise.resolve();

	async function stopClient() {
		try {
			await client?.dispose();
		} catch (error) {
			console.error('Cannot stop tsrs', error);
		}
	}
	async function startNewClient() {
		await stopClient();
		if (disposed) return;
		try {
			client = require('./tsrs-client').createClient(exe, output, updatesImportsOnMove, updatesImportsOnPaste, mdxContributions);
			await client.start();
		} catch (error) {
			if (!disposed) {
				console.error('Cannot start tsrs, falling back to tsserver', error);
				void lazyClientHost.value;
			}
		}
	}
	const activation = new Lazy(async () => {
		if (disposed) return;
		if (usesIgnoredSetting(vscode.workspace.getConfiguration()) || keepsTsserver(rootPaths())) {
			void lazyClientHost.value;
			return;
		}
		await (lastStart = startNewClient());
	});
	function restart() {
		if (!activation.hasValue) return activation.value;
		return lastStart = lastStart.then(startNewClient);
	}

	const tsserver = () => lazyClientHost.value.serviceClient;
	const tsrsHost = {
		reloadProjects: restart,
		serviceClient: {
			apiVersion: API.fromVersionString(typescriptVersion),
			get configuration() {
				return new ElectronServiceConfigurationProvider().loadFromWorkspace();
			},
			// Callers only pass the path back to execute, so it stays a URI: untitled files have no path.
			toTsFilePath: uri => disabledSchemes.has(uri.scheme) ? undefined : uri.toString(),
			toResource: file => vscode.Uri.file(file),
			getWorkspaceRootForResource: TypeScriptServiceClient.prototype.getWorkspaceRootForResource,
			async execute(command, args, token, config) {
				if (command !== 'projectInfo') return tsserver().execute(command, args, token, config);
				await activation.value;
				await lastStart;
				return disposed ? { type: 'noContent' } : projectInfoResponse(await client.getProjectInfo(args.file, token));
			},
			restartTsServer: restart,
			openTsServerLogFile: () => output.show(),
			// typescript.tsserverRequest and typescript.selectTypeScriptVersion need tsserver itself.
			showVersionPicker: () => tsserver().showVersionPicker(),
			toOpenTsFilePath: file => tsserver().toOpenTsFilePath(file),
			get telemetryReporter() {
				return tsserver().telemetryReporter;
			},
		},
	};

	// tsserver cannot type MDX, so an MDX file alone never starts it.
	const startForMdx = document => {
		if (!activation.hasValue && document.languageId === 'mdx' && !keepsTsserver(rootPaths())) void activation.value;
	};
	const runs = (id, command) => vscode.commands.registerCommand(id, () => vscode.commands.executeCommand(command));
	const registrations = vscode.Disposable.from(
		runs('typescript.goToSourceDefinition', 'typescript.native-preview.goToSourceDefinition'),
		runs('typescript.sortImports', 'typescript.native-preview.sortImports'),
		runs('javascript.sortImports', 'typescript.native-preview.sortImports'),
		runs('typescript.removeUnusedImports', 'typescript.native-preview.removeUnusedImports'),
		runs('javascript.removeUnusedImports', 'typescript.native-preview.removeUnusedImports'),
		vscode.workspace.onDidChangeWorkspaceFolders(event => {
			if (activation.hasValue && keepsTsserver(event.added.map(folder => folder.uri.fsPath))) void lazyClientHost.value;
		}),
		vscode.workspace.onDidChangeConfiguration(event => {
			if (client && event.affectsConfiguration('js/ts.contentMappers.enabled')) void restart();
			if (activation.hasValue && usesIgnoredSetting(vscode.workspace.getConfiguration())) void lazyClientHost.value;
		}),
		registerRefactorings(vscode, () => lazyClientHost.value.serviceClient),
		vscode.workspace.onDidOpenTextDocument(startForMdx),
	);
	vscode.workspace.textDocuments.forEach(startForMdx);
	return {
		activation,
		clientHost: {
			get value() {
				return disposed ? lazyClientHost.value : tsrsHost;
			},
		},
		dispose() {
			if (disposed) return;
			disposed = true;
			registrations.dispose();
			void stopClient().then(() => {
				if (!lazyClientHost.hasValue) return output.dispose();
				// A client stopped while it started clears this after tsserver has set it.
				return vscode.commands.executeCommand('setContext', 'tsSupportsSourceDefinition', true);
			});
		},
	};
};
