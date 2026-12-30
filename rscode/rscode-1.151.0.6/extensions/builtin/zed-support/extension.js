const childProcess = require('node:child_process');
const net = require('node:net');
const path = require('node:path');
const vscode = require('vscode');
const { clientKey, completionItemLabel, configurationSection, encodeMessage, failureText, labelText, Lifecycle, lspLanguageId, MessageReader, outputChannelName, rescoped, resolvedDebugConfiguration, scopeOf, sessionKey, statusText, stoppedExtensions, zedExtensionKeys, unlabelledListsAfter, within, withLanguageId } = require('./lib');

const connectRetryMs = 100;
const defaultConnectTimeoutMs = 2000;
const labelTimeoutMs = 100;
const statusIntervalMs = 250;
const unlabelledListsBeforeGivingUp = 4;

let bridge;

exports.activate = async context => {
	bridge = new Bridge();
	context.subscriptions.push(
		vscode.commands.registerCommand('_zedSupport.extensionsChanged', () => bridge.extensionsChanged()),
		vscode.commands.registerCommand('zedSupport.restartLanguageServer', () => bridge.restartActiveDocumentServers()),
		vscode.workspace.onDidChangeConfiguration(event => bridge.configurationChanged(event)),
		vscode.workspace.onDidChangeWorkspaceFolders(() => bridge.foldersChanged()),
		vscode.workspace.onDidCloseTextDocument(() => bridge.stopUnusedLooseClients()),
		vscode.workspace.onDidOpenTextDocument(document => bridge.open(document)),
	);
	await bridge.adapters.refresh();
	void bridge.refreshServers();
};

exports.deactivate = () => bridge?.dispose();

const execute = (command, argument) => vscode.commands.executeCommand(command, argument);
const errorMessage = error => error?.message ?? String(error);

class Bridge {
	adapters = new Adapters();
	clients = new Map();
	extensions = zedExtensionKeys(vscode.extensions.all);
	hasClients = false;
	servers = [];

	async refreshServers() {
		try {
			this.servers = await execute('_zed.languageServers');
		} catch (error) {
			console.error(`Zed language servers: ${errorMessage(error)}`);
			return;
		}
		for (const document of vscode.workspace.textDocuments) {
			this.open(document);
		}
	}

	open(document) {
		if (document.uri.scheme !== 'file') {
			return;
		}
		const scope = scopeOf(document.uri.fsPath, workspaceFolderPaths());
		for (const server of this.servers.filter(server => server.languages.includes(document.languageId))) {
			const key = clientKey(server, scope.folder);
			const client = this.clients.get(key);
			if (client === undefined) {
				const created = new Client(server, scope, document.languageId);
				this.clients.set(key, created);
				void created.start();
			} else if (client.failed) {
				void client.start();
			}
		}
		this.updateContext();
	}

	stopUnusedLooseClients() {
		const folders = workspaceFolderPaths();
		for (const [key, client] of this.clients) {
			if (client.scope.loose && !vscode.workspace.textDocuments.some(document => client.serves(document, folders))) {
				this.clients.delete(key);
				void client.dispose();
			}
		}
		this.updateContext();
	}

	restartActiveDocumentServers() {
		const document = vscode.window.activeTextEditor?.document;
		if (document?.uri.scheme !== 'file') {
			return;
		}
		const folders = workspaceFolderPaths();
		for (const client of this.clients.values()) {
			if (client.serves(document, folders)) {
				void client.start();
			}
		}
		this.open(document);
	}

	async extensionsChanged() {
		const folders = zedExtensionKeys(vscode.extensions.all);
		const stopped = stoppedExtensions(this.extensions, folders);
		this.extensions = folders;
		const stopping = [...this.clients].filter(([, client]) => stopped.includes(client.server.extensionId.toLowerCase()));
		for (const [key] of stopping) {
			this.clients.delete(key);
		}
		this.updateContext();
		await Promise.all(stopping.map(([, client]) => client.dispose()));
		await Promise.all([this.adapters.refresh(), this.refreshServers()]);
	}

	configurationChanged(event) {
		for (const client of this.clients.values()) {
			client.configurationChanged(event);
		}
	}

	foldersChanged() {
		const folders = workspaceFolderPaths();
		for (const [key, client] of this.clients) {
			const scope = rescoped(client.scope, folders);
			if (scope === undefined) {
				this.clients.delete(key);
				void client.dispose();
			} else if (scope.patterns.join('\n') !== client.scope.patterns.join('\n')) {
				client.scope = scope;
				void client.start();
			}
		}
		for (const document of vscode.workspace.textDocuments) {
			this.open(document);
		}
		this.updateContext();
	}

	updateContext() {
		const hasClients = this.clients.size > 0;
		if (hasClients !== this.hasClients) {
			this.hasClients = hasClients;
			void vscode.commands.executeCommand('setContext', 'zedSupport.languageServers', hasClients);
		}
	}

	dispose() {
		this.adapters.dispose();
		const clients = [...this.clients.values()];
		this.clients.clear();
		return Promise.all(clients.map(client => client.dispose()));
	}
}

function workspaceFolderPaths() {
	return (vscode.workspace.workspaceFolders ?? []).filter(folder => folder.uri.scheme === 'file').map(folder => folder.uri.fsPath);
}

class Client {
	client;
	failed = false;
	labelled = new WeakMap();
	lifecycle = new Lifecycle();
	unlabelledLists = 0;

	constructor(server, scope, language) {
		this.language = language;
		this.output = vscode.window.createOutputChannel(outputChannelName(server), { log: true });
		this.scope = scope;
		this.server = server;
	}

	serves(document, folders) {
		return document.uri.scheme === 'file' && this.server.languages.includes(document.languageId) && scopeOf(document.uri.fsPath, folders).folder === this.scope.folder;
	}

	request(extra) {
		return { extensionId: this.server.extensionId, folder: this.scope.folder, server: this.server.server, ...extra };
	}

	start() {
		return this.lifecycle.run(async current => {
			await this.stopClient();
			if (current()) {
				await this.launch(current);
			}
		});
	}

	async launch(current) {
		this.failed = false;
		let command;
		let initializationOptions;
		let LanguageClient;
		try {
			[command, initializationOptions] = await this.withInstallationStatus(Promise.all([
				execute('_zed.languageServerCommand', this.request({ language: this.language })),
				execute('_zed.languageServerInitializationOptions', this.request({ language: this.language })),
			]));
			({ LanguageClient } = require('vscode-languageclient/node'));
		} catch (error) {
			if (current()) {
				this.failed = true;
				this.reportStartFailure(error);
			}
			return;
		}
		if (!current()) {
			return;
		}
		const serverOptions = { args: command.args, command: command.command, options: { cwd: this.scope.folder, env: { ...process.env, ...command.env } } };
		this.client = new LanguageClient(this.server.server, outputChannelName(this.server), serverOptions, this.clientOptions(initializationOptions));
		try {
			await this.client.start();
		} catch {
			this.failed = current();
			return;
		}
		if (current()) {
			await this.sendConfiguration();
		}
	}

	clientOptions(initializationOptions) {
		const folder = vscode.Uri.file(this.scope.folder);
		return {
			documentSelector: this.server.languages.flatMap(language => this.scope.patterns.map(pattern => ({ language, pattern: { baseUri: folder.toString(), pattern }, scheme: 'file' }))),
			initializationOptions: initializationOptions ?? undefined,
			middleware: {
				didOpen: (document, next) => next(withLanguageId(document, lspLanguageId(this.server, document.languageId))),
				provideCompletionItem: async (document, position, context, token, next) => {
					const result = await next(document, position, context, token);
					const items = Array.isArray(result) ? result : result?.items;
					if (items?.length && this.unlabelledLists < unlabelledListsBeforeGivingUp) {
						await this.label(items);
					}
					return result;
				},
				resolveCompletionItem: (item, token, next) => {
					const original = this.labelled.get(item);
					if (original === undefined) {
						return next(item, token);
					}
					const shown = item.label;
					item.label = original;
					const resolved = next(item, token);
					item.label = shown;
					return resolved;
				},
				workspace: {
					configuration: (params, _token, _next) => this.configuration(params.items),
					didChangeConfiguration: async () => undefined,
				},
			},
			outputChannel: this.output,
			workspaceFolder: this.workspaceFolder(folder),
		};
	}

	workspaceFolder(folder) {
		const folders = vscode.workspace.workspaceFolders ?? [];
		if (this.scope.loose) {
			return { index: folders.length, name: path.basename(this.scope.folder), uri: folder };
		}
		return folders.find(workspaceFolder => workspaceFolder.uri.scheme === 'file' && workspaceFolder.uri.fsPath === this.scope.folder);
	}

	async withInstallationStatus(work) {
		let shown;
		let done = false;
		const show = text => {
			if (shown?.text === text) {
				return;
			}
			shown?.end();
			shown = undefined;
			if (text !== undefined) {
				const entry = { text };
				vscode.window.withProgress({ location: vscode.ProgressLocation.Window, title: text }, () => new Promise(resolve => {
					entry.end = resolve;
				}));
				shown = entry;
			}
		};
		const poll = async () => {
			while (!done) {
				const status = await execute('_zed.languageServerStatus', { extensionId: this.server.extensionId, server: this.server.server }).catch(() => undefined);
				if (done) {
					return;
				}
				show(statusText(this.server, status));
				await new Promise(resolve => setTimeout(resolve, statusIntervalMs));
			}
		};
		void poll();
		try {
			return await work;
		} finally {
			done = true;
			show(undefined);
		}
	}

	reportStartFailure(error) {
		const message = failureText(this.server, errorMessage(error));
		this.output.error(message);
		void vscode.window.showErrorMessage(message, 'Show Output').then(choice => choice && this.output.show());
	}

	async workspaceConfiguration(folder) {
		try {
			return await execute('_zed.languageServerWorkspaceConfiguration', this.request({ folder }));
		} catch (error) {
			this.output.error(`${this.server.extensionName}: workspace configuration: ${errorMessage(error)}`);
			return null;
		}
	}

	configuration(items) {
		const configurations = new Map();
		return Promise.all(items.map(async item => {
			const scope = item.scopeUri ? vscode.workspace.getWorkspaceFolder(vscode.Uri.parse(item.scopeUri)) : undefined;
			const folder = scope?.uri.fsPath ?? this.scope.folder;
			if (!configurations.has(folder)) {
				configurations.set(folder, this.workspaceConfiguration(folder));
			}
			return configurationSection(await configurations.get(folder), item.section);
		}));
	}

	async sendConfiguration() {
		const settings = await this.workspaceConfiguration(this.scope.folder);
		const client = this.client;
		if (settings === null || !client?.isRunning()) {
			return;
		}
		try {
			await client.sendNotification('workspace/didChangeConfiguration', { settings });
		} catch (error) {
			this.output.error(`${this.server.extensionName}: workspace configuration: ${errorMessage(error)}`);
		}
	}

	async label(items) {
		const completions = items.map(item => this.client.code2ProtocolConverter.asCompletionItem(item));
		let labels;
		try {
			labels = await within(execute('_zed.completionLabels', { completions, extensionId: this.server.extensionId, server: this.server.server }), labelTimeoutMs);
		} catch (error) {
			this.output.error(`${this.server.extensionName}: completion labels: ${errorMessage(error)}`);
			this.unlabelledLists = unlabelledListsBeforeGivingUp;
			return;
		}
		this.unlabelledLists = unlabelledListsAfter(this.unlabelledLists, labels);
		if (!Array.isArray(labels)) {
			return;
		}
		labels.forEach((label, index) => {
			if (label) {
				const item = items[index];
				const text = labelText(item.label);
				this.labelled.set(item, item.label);
				if (item.insertText === undefined && item.textEdit === undefined) {
					item.insertText = text;
				}
				item.filterText ??= text;
				item.sortText ??= text;
				item.label = completionItemLabel(item.label, label);
			}
		});
	}

	configurationChanged(event) {
		const affects = key => event.affectsConfiguration(`${this.server.server}.${key}`, vscode.Uri.file(this.scope.folder));
		if (affects('binary') || affects('initializationOptions')) {
			void this.start();
		} else if (affects('settings')) {
			void this.sendConfiguration();
		}
	}

	async stopClient() {
		const client = this.client;
		this.client = undefined;
		try {
			await client?.dispose();
		} catch (error) {
			this.output.error(errorMessage(error));
		}
	}

	async dispose() {
		await this.lifecycle.run(() => this.stopClient());
		this.output.dispose();
	}
}

class Adapters {
	adapters = [];
	outputs = new Map();
	registrations = [];
	resolved = new Map();
	types = '';

	async refresh() {
		try {
			this.adapters = await execute('_zed.debugAdapters');
		} catch (error) {
			console.error(`Zed debug adapters: ${errorMessage(error)}`);
			return;
		}
		const types = this.adapters.map(adapter => adapter.adapter).sort().join('\n');
		if (types === this.types) {
			return;
		}
		this.types = types;
		this.unregister();
		for (const { adapter } of this.adapters) {
			try {
				this.registrations.push(
					vscode.debug.registerDebugAdapterDescriptorFactory(adapter, { createDebugAdapterDescriptor: session => this.descriptor(session) }),
					vscode.debug.registerDebugConfigurationProvider(adapter, { resolveDebugConfigurationWithSubstitutedVariables: (folder, configuration) => this.resolve(folder, configuration) }),
				);
			} catch (error) {
				console.error(`Zed debug adapter '${adapter}': ${errorMessage(error)}`);
			}
		}
	}

	adapter(type) {
		const adapter = this.adapters.find(adapter => adapter.adapter === type);
		if (!adapter) {
			throw new Error(`No Zed extension provides the debug adapter '${type}'.`);
		}
		return adapter;
	}

	async binary(folder, configuration) {
		const adapter = this.adapter(configuration.type);
		return execute('_zed.debugAdapter', { adapter: adapter.adapter, configuration, extensionId: adapter.extensionId, folder: folder?.uri.fsPath });
	}

	async resolve(folder, configuration) {
		const binary = await this.binary(folder, configuration);
		const resolved = resolvedDebugConfiguration(configuration, binary);
		this.resolved.set(sessionKey(resolved), binary);
		return resolved;
	}

	async descriptor(session) {
		const key = sessionKey(session.configuration);
		const resolved = this.resolved.get(key);
		this.resolved.delete(key);
		const binary = resolved ?? await this.binary(session.workspaceFolder, session.configuration);
		if (binary.connection) {
			return new vscode.DebugAdapterInlineImplementation(await SocketAdapter.start(binary, this.output(session.type)));
		}
		if (!binary.command) {
			throw new Error(`The debug adapter '${session.type}' has no command.`);
		}
		return new vscode.DebugAdapterExecutable(binary.command, binary.args, { cwd: binary.cwd ?? undefined, env: binary.env });
	}

	output(type) {
		if (!this.outputs.has(type)) {
			const { extensionName } = this.adapter(type);
			this.outputs.set(type, vscode.window.createOutputChannel(outputChannelName({ extensionName, name: type }), { log: true }));
		}
		return this.outputs.get(type);
	}

	unregister() {
		for (const registration of this.registrations) {
			registration.dispose();
		}
		this.registrations = [];
	}

	dispose() {
		this.unregister();
		for (const output of this.outputs.values()) {
			output.dispose();
		}
		this.outputs.clear();
	}
}

class SocketAdapter {
	emitter = new vscode.EventEmitter();
	onDidSendMessage = this.emitter.event;

	constructor(socket, child, output) {
		this.child = child;
		this.socket = socket;
		const reader = new MessageReader();
		socket.on('data', chunk => {
			let messages;
			try {
				messages = reader.append(chunk);
			} catch (error) {
				output.error(errorMessage(error));
				socket.destroy();
				return;
			}
			for (const message of messages) {
				this.emitter.fire(message);
			}
		});
		socket.on('error', error => output.error(errorMessage(error)));
		socket.on('close', () => this.emitter.fire({ event: 'terminated', seq: 0, type: 'event' }));
	}

	static async start({ args, command, connection, cwd, env }, output) {
		const child = command ? spawnAdapter(command, args, cwd, env, output) : undefined;
		let spawnError;
		child?.on('error', error => {
			spawnError = error;
		});
		const timeout = connection.timeout ?? defaultConnectTimeoutMs;
		const deadline = Date.now() + timeout;
		for (;;) {
			try {
				return new SocketAdapter(await connect(connection.host, connection.port, Math.max(deadline - Date.now(), connectRetryMs)), child, output);
			} catch (error) {
				const exited = child !== undefined && child.exitCode !== null;
				if (spawnError || exited || Date.now() >= deadline) {
					if (child) {
						stopProcessTree(child);
					}
					const message = `Couldn't connect to the debug adapter at ${connection.host}:${connection.port} within ${timeout} ms: ${errorMessage(spawnError ?? error)}`;
					output.error(message);
					throw new Error(message);
				}
				await new Promise(resolve => setTimeout(resolve, connectRetryMs));
			}
		}
	}

	handleMessage(message) {
		this.socket.write(encodeMessage(message));
	}

	dispose() {
		this.socket.destroy();
		if (this.child) {
			stopProcessTree(this.child);
		}
		this.emitter.dispose();
	}
}

function spawnAdapter(command, args, cwd, env, output) {
	const child = childProcess.spawn(command, args, { cwd: cwd ?? undefined, detached: process.platform !== 'win32', env: { ...process.env, ...env }, stdio: ['ignore', 'pipe', 'pipe'] });
	for (const stream of [child.stdout, child.stderr]) {
		stream.setEncoding('utf8');
		stream.on('data', text => output.info(text.trimEnd()));
	}
	return child;
}

function stopProcessTree(child) {
	if (child.pid === undefined) {
		return;
	}
	if (process.platform === 'win32') {
		if (child.exitCode === null) {
			childProcess.spawn('taskkill', ['/F', '/T', '/PID', String(child.pid)], { stdio: 'ignore' }).on('error', () => child.kill());
		}
		return;
	}
	try {
		process.kill(-child.pid, 'SIGTERM');
	} catch {
		child.kill();
	}
}

function connect(host, port, timeout) {
	return new Promise((resolve, reject) => {
		const socket = net.connect({ host, port });
		const fail = error => {
			clearTimeout(timer);
			socket.destroy();
			reject(error);
		};
		const timer = setTimeout(() => fail(new Error(`no connection within ${timeout} ms`)), timeout);
		socket.once('connect', () => {
			clearTimeout(timer);
			socket.off('error', fail);
			resolve(socket);
		});
		socket.once('error', fail);
	});
}
