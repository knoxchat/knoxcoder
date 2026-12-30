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

function useTsrs(config, plugins, useWorkspaceSdk) {
	return config.get('js/ts.experimental.useTsrs', true) && !plugins.length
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
		if (keepsTsserver(rootPaths())) {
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
		}),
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
