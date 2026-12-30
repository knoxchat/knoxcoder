// An in-memory `memfs` file system for milestone 25's virtual workspace runs (port/fixtures/ui-pair/m25).
const vscode = require('vscode');

const encoder = new TextEncoder();
const seed = {
	'/sample/README.md': '# Sample\n\nServed by the memfs provider.\n',
	'/sample/src/app.ts': 'export const answer = 42;\n',
	'/sample/.vscode/settings.json': '{ "workbench.tree.indent": 24 }\n',
};

function activate(context) {
	const entries = new Map();
	const now = Date.now();
	const folder = path => entries.set(path, { type: vscode.FileType.Directory, ctime: now, mtime: now, size: 0 });
	folder('/');
	for (const [path, text] of Object.entries(seed)) {
		const parts = path.split('/').slice(1, -1);
		for (let index = 1; index <= parts.length; index++) {
			folder('/' + parts.slice(0, index).join('/'));
		}
		entries.set(path, { type: vscode.FileType.File, ctime: now, mtime: now, size: text.length, data: encoder.encode(text) });
	}
	const changed = new vscode.EventEmitter();
	const lookup = uri => {
		const entry = entries.get(uri.path);
		if (!entry) {
			throw vscode.FileSystemError.FileNotFound(uri);
		}
		return entry;
	};
	const parentOf = path => path.slice(0, path.lastIndexOf('/')) || '/';
	const fire = (type, uri) => changed.fire([{ type, uri }]);
	const provider = {
		onDidChangeFile: changed.event,
		watch: () => new vscode.Disposable(() => { }),
		stat: uri => lookup(uri),
		readDirectory: uri => {
			lookup(uri);
			const prefix = uri.path === '/' ? '/' : uri.path + '/';
			return [...entries].filter(([path]) => path !== uri.path && path.startsWith(prefix) && !path.slice(prefix.length).includes('/')).map(([path, entry]) => [path.slice(prefix.length), entry.type]);
		},
		readFile: uri => lookup(uri).data,
		writeFile: (uri, content, options) => {
			const existing = entries.get(uri.path);
			if (!existing && !options.create) {
				throw vscode.FileSystemError.FileNotFound(uri);
			}
			entries.set(uri.path, { type: vscode.FileType.File, ctime: existing?.ctime ?? Date.now(), mtime: Date.now(), size: content.length, data: content });
			fire(existing ? vscode.FileChangeType.Changed : vscode.FileChangeType.Created, uri);
		},
		createDirectory: uri => {
			lookup(uri.with({ path: parentOf(uri.path) }));
			folder(uri.path);
			fire(vscode.FileChangeType.Created, uri);
		},
		delete: uri => {
			lookup(uri);
			for (const path of [...entries.keys()]) {
				if (path === uri.path || path.startsWith(uri.path + '/')) {
					entries.delete(path);
				}
			}
			fire(vscode.FileChangeType.Deleted, uri);
		},
		rename: (oldUri, newUri) => {
			lookup(oldUri);
			for (const [path, entry] of [...entries]) {
				if (path === oldUri.path || path.startsWith(oldUri.path + '/')) {
					entries.delete(path);
					entries.set(newUri.path + path.slice(oldUri.path.length), entry);
				}
			}
			fire(vscode.FileChangeType.Deleted, oldUri);
			fire(vscode.FileChangeType.Created, newUri);
		},
	};
	context.subscriptions.push(vscode.workspace.registerFileSystemProvider('memfs', provider, { isCaseSensitive: true }));
}

module.exports = { activate };
