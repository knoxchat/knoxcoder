const path = require('node:path');

const debugConfigurationKeys = ['debugServer', 'internalConsoleOptions', 'name', 'postDebugTask', 'preLaunchTask', 'presentation', 'suppressMultipleSessionWarning', 'type'];
const globSpecialCharacters = '*?[]{}';
const separatorRange = '\\.-0';
const separatorRangeNames = ['.', '0'];

function lspLanguageId(server, languageId) {
	return server.languageIds[languageId] ?? languageId;
}

function withLanguageId(document, languageId) {
	return languageId === document.languageId ? document : Object.create(document, { languageId: { value: languageId } });
}

function configurationSection(configuration, section) {
	if (section === undefined || section === null) {
		return configuration ?? null;
	}
	return configuration !== null && typeof configuration === 'object' && Object.hasOwn(configuration, section) ? configuration[section] : null;
}

function completionItemLabel(original, label) {
	return { description: typeof original === 'string' ? undefined : original.description, detail: label.detail || undefined, label: label.label };
}

function labelText(label) {
	return typeof label === 'string' ? label : label.label;
}

function unlabelledListsAfter(unlabelledLists, labels) {
	return Array.isArray(labels) && labels.some(Boolean) ? 0 : unlabelledLists + 1;
}

function statusText(server, status) {
	switch (status?.status) {
		case 'checkingForUpdate':
			return `${server.extensionName}: Checking for update of ${server.server}`;
		case 'downloading':
			return `${server.extensionName}: Downloading ${server.server}`;
		default:
			return undefined;
	}
}

function failureText(server, message) {
	return `${server.extensionName}: ${server.server} failed to start: ${message}`;
}

function outputChannelName(server) {
	return `${server.name} (${server.extensionName})`;
}

function clientKey(server, folder) {
	return JSON.stringify([server.extensionId.toLowerCase(), server.server, folder]);
}

// Enabling a language provider can change the document selector without changing the package path.
function zedExtensionKeys(extensions) {
	return new Map(extensions.filter(extension => extension.packageJSON.zedManifest).map(extension => {
		const languages = extension.packageJSON.contributes?.languages?.map(language => language.id);
		return [extension.id.toLowerCase(), JSON.stringify([extension.extensionPath, languages])];
	}));
}

function stoppedExtensions(before, after) {
	return [...before].filter(([id, key]) => after.get(id) !== key).map(([id]) => id);
}

function isInside(folder, file) {
	const relative = path.relative(folder, file);
	return relative !== '' && relative !== '..' && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative);
}

function scopeOf(file, workspaceFolders) {
	const innermost = workspaceFolders.filter(folder => isInside(folder, file)).sort((a, b) => b.length - a.length)[0];
	return innermost === undefined ? looseScope(path.dirname(file)) : workspaceFolderScope(innermost, workspaceFolders);
}

function rescoped(scope, workspaceFolders) {
	if (scope.loose) {
		return workspaceFolders.some(folder => folder === scope.folder || isInside(folder, scope.folder)) ? undefined : scope;
	}
	return workspaceFolders.includes(scope.folder) ? workspaceFolderScope(scope.folder, workspaceFolders) : undefined;
}

function looseScope(folder) {
	return { folder, loose: true, patterns: ['*'] };
}

function workspaceFolderScope(folder, workspaceFolders) {
	const nested = workspaceFolders.filter(other => isInside(folder, other)).map(other => path.relative(folder, other).split(path.sep)).filter(segments => !segments.some(segment => segment.includes(']')));
	return { folder, loose: false, patterns: patternsOutside(nested) };
}

function patternsOutside(excludedFolders) {
	const root = { children: new Map(), excluded: false };
	for (const segments of excludedFolders) {
		let node = root;
		for (const segment of segments) {
			if (node.excluded) {
				break;
			}
			if (!node.children.has(segment)) {
				node.children.set(segment, { children: new Map(), excluded: false });
			}
			node = node.children.get(segment);
		}
		node.excluded = true;
		node.children.clear();
	}
	const patterns = [];
	const visit = (node, prefix) => {
		if (node.children.size === 0) {
			patterns.push(`${prefix}**`);
			return;
		}
		patterns.push(`${prefix}*`, ...namesOutside([...node.children.keys()]).map(name => `${prefix}${name}/**`));
		for (const [segment, child] of [...node.children].sort(([a], [b]) => a.localeCompare(b))) {
			if (!child.excluded) {
				visit(child, `${prefix}${globLiteral(segment)}/`);
			}
		}
	};
	visit(root, '');
	return patterns;
}

function namesOutside(names) {
	const root = { children: new Map(), name: false };
	for (const name of names) {
		let node = root;
		for (const character of name) {
			if (!node.children.has(character)) {
				node.children.set(character, { children: new Map(), name: false });
			}
			node = node.children.get(character);
		}
		node.name = true;
	}
	const globs = [];
	const visit = (node, prefix) => {
		if (prefix !== '' && !node.name) {
			globs.push(prefix);
		}
		if (node.children.size === 0) {
			globs.push(`${prefix}?*`);
			return;
		}
		const characters = [...node.children.keys()].sort((a, b) => a.localeCompare(b));
		const hyphen = characters.includes('-') ? '-' : '';
		globs.push(`${prefix}[!${characters.filter(character => character !== '-').join('')}${separatorRange}${hyphen}]*`);
		globs.push(...separatorRangeNames.filter(character => !node.children.has(character)).map(character => `${prefix}${character}*`));
		for (const character of characters) {
			visit(node.children.get(character), prefix + globLiteral(character));
		}
	};
	visit(root, '');
	return globs;
}

function globLiteral(text) {
	return [...text].map(character => globSpecialCharacters.includes(character) ? `[${character}]` : character).join('');
}

function resolvedDebugConfiguration(configuration, adapter) {
	const kept = Object.entries(configuration).filter(([key]) => debugConfigurationKeys.includes(key) || key.startsWith('__'));
	return { ...adapter.configuration, ...Object.fromEntries(kept), request: adapter.request };
}

function sessionKey(configuration) {
	return JSON.stringify([configuration.type, configuration.name]);
}

function within(promise, milliseconds) {
	let timer;
	const timeout = new Promise(resolve => {
		timer = setTimeout(resolve, milliseconds, undefined);
	});
	return Promise.race([promise, timeout]).finally(() => clearTimeout(timer));
}

class Lifecycle {
	generation = 0;
	queue = Promise.resolve();

	run(task) {
		const generation = ++this.generation;
		const run = this.queue.then(() => task(() => generation === this.generation));
		this.queue = run.catch(() => undefined);
		return run;
	}
}

function encodeMessage(message) {
	const body = Buffer.from(JSON.stringify(message), 'utf8');
	return Buffer.concat([Buffer.from(`Content-Length: ${body.length}\r\n\r\n`, 'ascii'), body]);
}

class MessageReader {
	buffer = Buffer.alloc(0);

	append(chunk) {
		this.buffer = Buffer.concat([this.buffer, chunk]);
		const messages = [];
		for (;;) {
			const headerEnd = this.buffer.indexOf('\r\n\r\n');
			if (headerEnd < 0) {
				return messages;
			}
			const header = this.buffer.subarray(0, headerEnd).toString('ascii');
			const length = Number(/^Content-Length: *(\d+)/im.exec(header)?.[1]);
			if (!Number.isInteger(length)) {
				throw new Error(`The debug adapter sent a message without Content-Length: ${header}`);
			}
			const start = headerEnd + 4;
			if (this.buffer.length < start + length) {
				return messages;
			}
			const body = this.buffer.subarray(start, start + length).toString('utf8');
			this.buffer = this.buffer.subarray(start + length);
			try {
				messages.push(JSON.parse(body));
			} catch {
				throw new Error(`The debug adapter sent a message that is not JSON: ${body}`);
			}
		}
	}
}

module.exports = { clientKey, completionItemLabel, configurationSection, encodeMessage, failureText, labelText, Lifecycle, lspLanguageId, MessageReader, outputChannelName, rescoped, resolvedDebugConfiguration, scopeOf, sessionKey, statusText, stoppedExtensions, zedExtensionKeys, unlabelledListsAfter, within, withLanguageId };
