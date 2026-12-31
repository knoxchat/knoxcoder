// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
// The extension of extension_host.rs: another extension that uses Knox. The command `live.run` gets the name of a step and answers what it saw.
const vscode = require('vscode');

const failure = async work => { try { await work(); return null; } catch (error) { return { name: error.name, code: error.code, message: error.message }; } };
const all = async parts => { let text = ''; for await (const part of parts) { text += part; } return text; };
const heard = [];
let api, knox, context;

const provider = {
	provideLanguageModelChatInformation: () => [{ id: 'one', name: 'One', family: 'acme', version: '1', maxInputTokens: 10, maxOutputTokens: 10, capabilities: {} }],
	async provideLanguageModelChatResponse(model, messages, options, progress) { progress.report(new vscode.LanguageModelTextPart('You said ' + messages[0].content[0].value)); },
	provideTokenCount: async (model, text) => text.length,
};
const providerOf2x = {
	provideTextModelApiChatInformation: provider.provideLanguageModelChatInformation,
	provideTextModelApiAssistResponse: provider.provideLanguageModelChatResponse,
	provideTokenCount: provider.provideTokenCount,
};

const steps = {
	async select() {
		const models = await vscode.lm.selectChatModels({ vendor: 'knox' });
		const of2x = await vscode.lm.selectAssistModels({ vendor: 'knox' });
		return { models: models.map(model => ({ ...model })), ids: models.map(model => model.id), of2x: of2x.map(model => model.id) };
	},
	async send() {
		const [model] = await vscode.lm.selectAssistModels({ vendor: 'knox' });
		const response = await model.sendRequest([vscode.TextModelApiAssistMessage.User('hello')], { justification: 'To test it' });
		return { text: await all(response.text), tokens: await model.countTokens('12345678') };
	},
	refused: () => failure(steps.send),
	async provide() {
		const registered = [vscode.lm.registerLanguageModelChatProvider('acme', provider), vscode.lm.registerTextModelApiAssistProvider('acme-of-2x', providerOf2x)];
		const answers = [];
		for (const vendor of ['acme', 'acme-of-2x']) {
			const [model] = await vscode.lm.selectChatModels({ vendor });
			const response = await model.sendRequest([vscode.LanguageModelChatMessage.User('hi')]);
			answers.push([model.vendor, await all(response.text), await model.countTokens('abc')]);
		}
		registered.forEach(one => one.dispose());
		return answers;
	},
	// The cases of lm.test.ts in vscode-api-tests.
	async upstream() {
		const ask = async answer => {
			const registered = vscode.lm.registerLanguageModelChatProvider('acme', { ...provider, provideLanguageModelChatResponse: answer });
			try {
				const [model] = await vscode.lm.selectChatModels({ id: 'one' });
				const response = await model.sendRequest([vscode.LanguageModelChatMessage.User('Hello')]);
				return await all(response.text);
			} catch (error) {
				return [error instanceof Error, error instanceof vscode.LanguageModelError, error.message];
			} finally {
				registered.dispose();
			}
		};
		const later = () => new Promise(done => setTimeout(done, 50));
		return {
			stream: await ask(async (model, messages, options, progress) => { await later(); progress.report(new vscode.LanguageModelTextPart('Hello')); }),
			requestFails: await ask(async () => { throw new Error('BAD'); }),
			streamFails: await ask(async () => { await later(); throw new Error('STREAM FAIL'); }),
			blockedSync: await ask(() => { throw vscode.LanguageModelError.Blocked('You have been blocked SYNC'); }),
			blockedAsync: await ask(async () => { throw vscode.LanguageModelError.Blocked('You have been blocked ASYNC'); }),
		};
	},
	sameAccess: () => context.languageModelAccessInformation === context.textModelApiAccessInformation,
	names: () => Object.keys(vscode).filter(name => name.startsWith('TextModelApi')).map(name => [name, vscode[name] === vscode[name.replace('TextModelApiAssist', 'LanguageModelChat').replace('TextModelApi', 'LanguageModel')]]),
	async tools() {
		vscode.lm.registerTool('acme_count', { invoke: options => new vscode.LanguageModelToolResult([new vscode.LanguageModelTextPart('' + options.input.of.length)]) });
		const read = await vscode.lm.invokeTool('builtin_read_file', { input: { filepath: 'a.txt' }, toolInvocationToken: undefined });
		const count = await vscode.lm.invokeTool('acme_count', { input: { of: 'four' }, toolInvocationToken: undefined });
		return { tools: vscode.lm.tools, read: read.content[0].value, count: count.content[0].value };
	},
	run: () => failure(() => vscode.lm.invokeTool('builtin_run_terminal_command', { input: { command: 'touch made' }, toolInvocationToken: undefined })),
	async exports() {
		knox = vscode.extensions.getExtension('vscode.knox');
		for (let wait = 0; wait < 200 && !knox.isActive; wait++) { await new Promise(done => setTimeout(done, 50)); }
		api = knox.exports.getAPI(1);
		api.onDidChangeAgentMode(active => heard.push(['agentMode', active]));
		api.onDidReceiveGuiMessage(message => heard.push(message));
		knox.exports.onDidChangeEnablement(enabled => heard.push(['enabled', enabled]));
		const before = await api.isAgentModeActive();
		await knox.exports.agentMode.toggleAgentMode();
		await api.openChat();
		await api.newSession();
		await api.handleGuiMessage({ messageType: 'copyText', messageId: 'm1', data: { text: 'copied' } });
		api.registerCustomContextProvider({
			description: { title: 'tickets', displayTitle: 'Tickets' },
			getContextItems: async (query, extras) => [{ name: 'T-1', description: query, content: JSON.stringify(extras) }],
		});
		return {
			before, names: Object.keys(knox.exports), methods: Object.keys(api), enabled: knox.exports.enabled,
			version: await failure(async () => knox.exports.getAPI(2)),
			items: await api.executeToolCall({ function: { name: 'builtin_read_file', arguments: JSON.stringify({ filepath: 'a.txt' }) } }, 'fake'),
			refused: await failure(() => api.handleGuiMessage({ messageType: 'config/addModel', messageId: 'm2', data: {} })),
		};
	},
	heard: () => heard,
	async off() {
		return { enabled: knox.exports.enabled, open: await failure(() => api.openChat()), models: (await vscode.lm.selectChatModels({ vendor: 'knox' })).length, tools: vscode.lm.tools.filter(tool => tool.tags.includes('knox')).length };
	},
	async connectWithoutKnox() {
		const extension = vscode.extensions.getExtension('vscode.knox');
		await extension.activate();
		return { exports: typeof extension.exports, models: (await vscode.lm.selectChatModels()).length, tools: vscode.lm.tools.filter(tool => tool.tags.includes('knox')).length };
	},
};

exports.activate = given => {
	context = given;
	context.subscriptions.push(vscode.commands.registerCommand('live.run', step => steps[step]()));
};
