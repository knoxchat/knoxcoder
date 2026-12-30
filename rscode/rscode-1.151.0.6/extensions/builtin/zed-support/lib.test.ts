import { expect, test } from 'bun:test';
import { clientKey, completionItemLabel, configurationSection, encodeMessage, failureText, labelText, Lifecycle, lspLanguageId, MessageReader, outputChannelName, rescoped, resolvedDebugConfiguration, scopeOf, sessionKey, statusText, stoppedExtensions, zedExtensionKeys, unlabelledListsAfter, within, withLanguageId } from './lib.js';

const regExpSpecial = /[\\^$.*+?()[\]{}|]/g;

function globRegExp(pattern: string) {
	const segment = (text: string) => {
		let regExp = '';
		for (let index = 0; index < text.length; index++) {
			const character = text[index];
			if (character === '*') {
				regExp += '[^/]*';
			} else if (character === '?') {
				regExp += '[^/]';
			} else if (character === '[') {
				const negated = text[index + 1] === '!';
				let end = index + (negated ? 2 : 1);
				let inside = text[end];
				while (text[++end] !== ']') {
					inside += text[end];
				}
				index = end;
				const characters = [...inside].filter(insideCharacter => insideCharacter !== '/').map(insideCharacter => insideCharacter === '-' ? '-' : insideCharacter.replace(regExpSpecial, '\\$&'));
				regExp += `[${negated ? '^' : ''}${characters.join('')}]`;
			} else {
				regExp += character.replace(regExpSpecial, '\\$&');
			}
		}
		return regExp;
	};
	return new RegExp(`^${pattern.split('/').map(part => part === '**' ? '.*' : segment(part)).join('/')}$`);
}

function match(relativePattern: { base: string; pattern: string }, file: string) {
	return file.startsWith(`${relativePattern.base}/`) && globRegExp(relativePattern.pattern).test(file.slice(relativePattern.base.length + 1));
}

const taplo = { extensionId: 'zed.toml', extensionName: 'TOML', languageIds: { json: 'jsonc', toml: 'toml' }, languages: ['toml'], name: 'Taplo', server: 'taplo' };

test('a document is opened with the language id its server knows', () => {
	expect(lspLanguageId(taplo, 'json')).toBe('jsonc');
	expect(lspLanguageId(taplo, 'toml')).toBe('toml');
	expect(lspLanguageId(taplo, 'yaml')).toBe('yaml');
	const document = { languageId: 'json', uri: 'file:///w/a.json' };
	const told = withLanguageId(document, 'jsonc');
	expect([told.languageId, told.uri, document.languageId]).toEqual(['jsonc', 'file:///w/a.json', 'json']);
	expect(withLanguageId(document, 'json')).toBe(document);
});

test('a file goes to the server of its innermost workspace folder, a loose file to the server of its own folder', () => {
	const folders = ['/w/p', '/w/p/a/b', '/w/p/ab', '/w/p/x-y.z/q', '/w/other'];
	const served = (file: string) => {
		const scope = scopeOf(file, folders);
		const takers = folders.filter(folder => scopeOf(`${folder}/probe`, folders).patterns.some((pattern: string) => match({ base: folder, pattern }, file)));
		return [scope.folder, scope.loose, takers];
	};
	expect(served('/w/p/Cargo.toml')).toEqual(['/w/p', false, ['/w/p']]);
	expect(served('/w/p/a/Cargo.toml')).toEqual(['/w/p', false, ['/w/p']]);
	expect(served('/w/p/a/b/Cargo.toml')).toEqual(['/w/p/a/b', false, ['/w/p/a/b']]);
	expect(served('/w/p/a/b/c/Cargo.toml')).toEqual(['/w/p/a/b', false, ['/w/p/a/b']]);
	expect(served('/w/p/a/bc/Cargo.toml')).toEqual(['/w/p', false, ['/w/p']]);
	expect(served('/w/p/ab/Cargo.toml')).toEqual(['/w/p/ab', false, ['/w/p/ab']]);
	expect(served('/w/p/abc/.cargo/config.toml')).toEqual(['/w/p', false, ['/w/p']]);
	expect(served('/w/p/x-y.z/q/Cargo.toml')).toEqual(['/w/p/x-y.z/q', false, ['/w/p/x-y.z/q']]);
	expect(served('/w/p/x-y.z/qq/Cargo.toml')).toEqual(['/w/p', false, ['/w/p']]);
	expect(served('/w/p/0/.env')).toEqual(['/w/p', false, ['/w/p']]);
	expect(served('/w/other/Cargo.toml')).toEqual(['/w/other', false, ['/w/other']]);
	expect(scopeOf('/w/other/Cargo.toml', folders).patterns).toEqual(['**']);
	expect(scopeOf('/tmp/notes/Cargo.toml', folders)).toEqual({ folder: '/tmp/notes', loose: true, patterns: ['*'] });
});

test('the scope of a server follows the workspace folders', () => {
	const loose = scopeOf('/tmp/notes/Cargo.toml', ['/w/p']);
	expect(rescoped(loose, ['/w/p'])).toBe(loose);
	expect(rescoped(loose, ['/w/p', '/tmp'])).toBeUndefined();
	expect(rescoped(scopeOf('/w/p/Cargo.toml', ['/w/p']), ['/w/p', '/w/p/a'])?.patterns).toEqual(scopeOf('/w/p/Cargo.toml', ['/w/p', '/w/p/a']).patterns);
	expect(rescoped(scopeOf('/w/p/Cargo.toml', ['/w/p']), ['/w/q'])).toBeUndefined();
	expect(clientKey(taplo, '/w/p')).toBe(clientKey({ ...taplo, extensionId: 'Zed.TOML' }, '/w/p'));
	expect(clientKey(taplo, '/w/p')).not.toBe(clientKey(taplo, '/w/q'));
});

test('overlapping starts run one after another and only the latest goes on', async () => {
	const lifecycle = new Lifecycle();
	const events: string[] = [];
	let release = () => {};
	const download = new Promise<void>(resolve => {
		release = resolve;
	});
	const start = (name: string, wait?: Promise<void>) => lifecycle.run(async (current: () => boolean) => {
		events.push(`${name} begins`);
		await wait;
		events.push(`${name} ${current() ? 'starts its server' : 'gives up'}`);
	});
	const runs = [start('first', download), start('second'), start('third')];
	await Promise.resolve();
	release();
	await Promise.all(runs);
	expect(events).toEqual(['first begins', 'first gives up', 'second begins', 'second gives up', 'third begins', 'third starts its server']);
	const failing = lifecycle.run(async () => {
		throw new Error('no server');
	});
	await expect(failing).rejects.toThrow('no server');
	expect(await lifecycle.run(async (current: () => boolean) => current())).toBe(true);
});

test('workspace/configuration answers a section, the whole configuration without one, null for a missing one', () => {
	const configuration = { evenBetterToml: { formatter: { alignEntries: true } }, off: false };
	expect(configurationSection(configuration, 'evenBetterToml')).toEqual({ formatter: { alignEntries: true } });
	expect(configurationSection(configuration, 'off')).toBe(false);
	expect(configurationSection(configuration, 'missing')).toBeNull();
	expect(configurationSection(configuration, 'evenBetterToml.formatter')).toBeNull();
	expect(configurationSection(configuration, undefined)).toBe(configuration);
	expect(configurationSection(configuration, null)).toBe(configuration);
	expect(configurationSection(null, 'off')).toBeNull();
	expect(configurationSection(undefined, undefined)).toBeNull();
});

test('a completion shows the extension label, keeping the server description', () => {
	expect(completionItemLabel('name', { detail: ': i32', label: 'name' })).toEqual({ description: undefined, detail: ': i32', label: 'name' });
	expect(completionItemLabel({ description: 'std::fmt', label: 'fmt' }, { detail: '', label: 'fn fmt()' })).toEqual({ description: 'std::fmt', detail: undefined, label: 'fn fmt()' });
	expect([labelText('name'), labelText({ label: 'fmt' })]).toEqual(['name', 'fmt']);
});

test('the window shows what the extension does to install its server', () => {
	expect(statusText(taplo, { status: 'downloading' })).toBe('TOML: Downloading taplo');
	expect(statusText(taplo, { status: 'checkingForUpdate' })).toBe('TOML: Checking for update of taplo');
	expect([statusText(taplo, { status: 'none' }), statusText(taplo, { message: 'gone', status: 'failed' }), statusText(taplo, undefined)]).toEqual([undefined, undefined, undefined]);
	expect(failureText(taplo, 'no release for this platform')).toBe('TOML: taplo failed to start: no release for this platform');
	expect(outputChannelName(taplo)).toBe('Taplo (TOML)');
});

test('the servers of an extension that stopped running or runs another version stop', () => {
	const before = new Map([['zed.gleam', '/x/zed.gleam-1.0.0'], ['zed.toml', '/x/zed.toml-1.1.0'], ['zed.zig', '/x/zed.zig-0.3.0']]);
	const after = new Map([['zed.gleam', '/x/zed.gleam-1.0.0'], ['zed.lua', '/x/zed.lua-0.1.0'], ['zed.toml', '/x/zed.toml-1.2.0']]);
	expect(stoppedExtensions(before, after)).toEqual(['zed.toml', 'zed.zig']);
	expect(stoppedExtensions(after, after)).toEqual([]);
});

test('a launch configuration becomes the adapter request arguments', () => {
	const configuration = { __configurationTarget: 5, name: 'Run', preLaunchTask: 'build', program: '${file}', type: 'Delve' };
	const adapter = { configuration: { mode: 'debug', name: 'ignored', program: '/w/main.go', request: 'launch' }, request: 'launch' };
	expect(resolvedDebugConfiguration(configuration, adapter)).toEqual({ __configurationTarget: 5, mode: 'debug', name: 'Run', preLaunchTask: 'build', program: '/w/main.go', request: 'launch', type: 'Delve' });
	expect(resolvedDebugConfiguration({ name: 'Attach', processId: 7, type: 'Delve' }, { configuration: { pid: 7 }, request: 'attach' })).toEqual({ name: 'Attach', pid: 7, request: 'attach', type: 'Delve' });
	expect(sessionKey({ name: 'Run', program: 'a', type: 'Delve' })).toBe(sessionKey({ name: 'Run', program: 'b', type: 'Delve' }));
	expect(sessionKey({ name: 'Run', type: 'Delve' })).not.toBe(sessionKey({ name: 'Run', type: 'CodeLLDB' }));
});

test('a value that comes too late is undefined', async () => {
	expect(await within(Promise.resolve([null]), 100)).toEqual([null]);
	expect(await within(new Promise(resolve => setTimeout(resolve, 200, 'late')), 10)).toBeUndefined();
	await expect(within(Promise.reject(new Error('failed')), 100)).rejects.toThrow('failed');
});

test('a list without a label, or whose labels come too late, counts toward giving up', () => {
	expect(unlabelledListsAfter(3, [null, { label: 'name' }])).toBe(0);
	expect(unlabelledListsAfter(2, [null, null])).toBe(3);
	expect(unlabelledListsAfter(2, undefined)).toBe(3);
});

test('debug adapter messages are framed by their byte length, across and within chunks', () => {
	const first = { body: { text: 'ä' }, seq: 1, type: 'event' };
	const second = { command: 'initialize', seq: 2, type: 'request' };
	const bytes = Buffer.concat([encodeMessage(first), encodeMessage(second)]);
	expect(bytes.subarray(0, 20).toString()).toBe('Content-Length: 45\r\n');
	const reader = new MessageReader();
	expect(reader.append(bytes.subarray(0, 30))).toEqual([]);
	expect(reader.append(bytes.subarray(30, 70))).toEqual([first]);
	expect(reader.append(bytes.subarray(70))).toEqual([second]);
	expect(() => new MessageReader().append(Buffer.from('Length: 2\r\n\r\n{}'))).toThrow('without Content-Length');
	expect(() => new MessageReader().append(Buffer.from('Content-Length: 2\r\n\r\n{]'))).toThrow('not JSON: {]');
});

test('remapping a language stops the old client even when the package path stays the same', () => {
	const keys = (id: string) => zedExtensionKeys([{ id: 'zed.toml', extensionPath: '/x/zed.toml', packageJSON: { zedManifest: {}, contributes: { languages: [{ id }] } } }]);
	expect(stoppedExtensions(keys('toml'), keys('toml'))).toEqual([]);
	expect(stoppedExtensions(keys('toml'), keys('another-toml'))).toEqual(['zed.toml']);
});
