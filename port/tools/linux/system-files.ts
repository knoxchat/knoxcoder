// The files VS Code 1.150.0's Linux packages add around the app folder (build/gulpfile.vscode.linux.ts
// `prepareDebPackage`, `prepareRpmPackage`), shared by port/tools/linux/deb and port/tools/linux/rpm.
import { chmodSync, closeSync, cpSync, mkdirSync, openSync, readFileSync, readSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { homepage, license, summary } from '../package/identity.ts';
import { vscodeSrc } from '../lib/vscode-src.ts';

// The package managers' and software centers' text about the app.
export function description(product: Record<string, string>) {
	return `${product.nameLong} is a native code editor written in Rust. It runs VS Code extensions, and Knox, its coding agent, has a memory on your computer and checkpoints of every change it makes.`;
}

export function fill(product: Record<string, string>, text: string, executable?: string) {
	const name = product.applicationName;
	return text
		.replaceAll('@@NAME_LONG@@', product.nameLong)
		.replaceAll('@@NAME_SHORT@@', product.nameShort)
		.replaceAll('@@DESKTOP_NAME@@', product.linuxDesktopName)
		.replaceAll('@@NAME@@', name)
		.replaceAll('@@APPNAME@@', name)
		.replaceAll('@@EXEC@@', executable ?? `/usr/share/${name}/${name}`)
		.replaceAll('@@ICON@@', product.linuxIconName)
		.replaceAll('@@URLPROTOCOL@@', product.urlProtocol)
		.replaceAll('@@HOMEPAGE@@', homepage)
		.replaceAll('@@LICENSE@@', license)
		.replaceAll('@@SUMMARY@@', summary)
		.replaceAll('@@DESCRIPTION@@', description(product));
}

// Not upstream (port/notes.md "Open With for folders"): folders in the main entry's MimeType, as VSCodium's code.desktop.
export function openFolders(desktop: string) {
	return desktop.replace(/^MimeType=/m, 'MimeType=inode/directory;');
}

// The desktop entries, the workspace MIME type, the completions, the appdata and the icon, under `root` (the package's
// /). The zsh folder is the package format's: Debian's vendor-completions, Fedora's site-functions.
export function writeSystemFiles(root: string, folder: string, product: Record<string, string>, zshFolder: string) {
	const name = product.applicationName;
	const upstream = (path: string) => join(vscodeSrc, path);
	for (const [from, to] of [
		[upstream('resources/linux/code.desktop'), `usr/share/applications/${product.linuxDesktopName}.desktop`],
		[upstream('resources/linux/code-url-handler.desktop'), `usr/share/applications/${product.linuxDesktopName}.UrlHandler.desktop`],
		[upstream('resources/linux/code-workspace.xml'), `usr/share/mime/packages/${name}-workspace.xml`],
		[upstream('resources/completions/bash/code'), `usr/share/bash-completion/completions/${name}`],
		[upstream('resources/completions/zsh/_code'), `${zshFolder}/_${name}`],
		[join(import.meta.dir, 'code.appdata.xml'), `usr/share/appdata/${product.linuxDesktopName}.appdata.xml`],
	]) {
		mkdirSync(dirname(join(root, to)), { recursive: true, mode: 0o755 });
		const text = fill(product, readFileSync(from, 'utf8'));
		writeFileSync(join(root, to), from.endsWith('/code.desktop') ? openFolders(text) : text);
		chmodSync(join(root, to), 0o644);
	}
	mkdirSync(join(root, 'usr/share/pixmaps'), { mode: 0o755 });
	cpSync(join(folder, `${product.linuxIconName}.png`), join(root, `usr/share/pixmaps/${product.linuxIconName}.png`));
	chmodSync(join(root, `usr/share/pixmaps/${product.linuxIconName}.png`), 0o644);
}

// Folders of KnoxCoder 2.x that this app has a link in place of, such as resources/app/extensions/node_modules/typescript:
// neither dpkg nor rpm replaces an installed folder with a link, so the packages' scripts move those folders away first.
// All links outside pnpm's store, which 2.x has not. Paths as installed.
export async function folderLinks(folder: string, name: string) {
	const links = (await Bun.$`find ${folder} -name .pnpm -prune -o -type l -printf ${'%P\t%l\n'}`.text()).split('\n').filter(Boolean).sort();
	return links.map(line => line.split('\t')).map(([path, target]) => ({ path: `/usr/share/${name}/${path}`, target }));
}

// The files package-linux checks for the arch (executables, .node, .so), the ELF ones.
export async function elfFiles(dir: string) {
	const candidates = (await Bun.$`find ${dir} -type f ${['(', '-name', '*.node', '-o', '-name', '*.so', '-o', '-perm', '-u+x', ')']}`.text()).split('\n').filter(Boolean);
	return candidates.filter(file => {
		const fd = openSync(file, 'r');
		const magic = Buffer.alloc(4);
		readSync(fd, magic, 0, 4, 0);
		closeSync(fd);
		return magic.toString('latin1') === '\x7fELF';
	});
}
