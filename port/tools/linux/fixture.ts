// A port/tools/linux/package-linux folder and the upstream files port/tools/linux/deb and rpm read, for their tests.
import { copyFileSync, existsSync, mkdirSync, realpathSync, symlinkSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

function write(path: string, text: string, mode = 0o644) {
	mkdirSync(dirname(path), { recursive: true });
	writeFileSync(path, text, { mode });
}

// The upstream files the script reads, with their placeholders (VS Code 1.150.0 resources/linux, resources/completions).
export function fakeVscodeSrc(dir: string) {
	write(join(dir, 'resources/linux/code.desktop'), '[Desktop Entry]\nName=@@NAME_LONG@@\nExec=@@EXEC@@ %F\nIcon=@@ICON@@\nStartupWMClass=@@DESKTOP_NAME@@\nMimeType=application/x-@@NAME@@-workspace;\n');
	write(join(dir, 'resources/linux/code-url-handler.desktop'), '[Desktop Entry]\nName=@@NAME_LONG@@ - URL Handler\nExec=@@EXEC@@ --open-url %U\nIcon=@@ICON@@\nMimeType=x-scheme-handler/@@URLPROTOCOL@@;\n');
	write(join(dir, 'resources/linux/code-workspace.xml'), '<mime-type type="application/x-@@NAME@@-workspace"><comment>@@NAME_LONG@@ Workspace</comment></mime-type>\n');
	write(join(dir, 'resources/linux/debian/prerm.template'), '#!/usr/bin/env bash\nupdate-alternatives --remove editor /usr/bin/@@NAME@@');
	write(join(dir, 'resources/completions/bash/code'), 'complete -F _@@APPNAME@@ @@APPNAME@@\n');
	write(join(dir, 'resources/completions/zsh/_code'), '#compdef @@APPNAME@@\n');
}

// A package-linux folder: an ELF named applicationName (a copy of the system's `true`), bin/<applicationName>, the
// icon, and resources/app/product.json with the fields the script reads.
export function fakeFolder(dir: string, product: Record<string, unknown> | null) {
	mkdirSync(dir, { recursive: true });
	copyFileSync(realpathSync(realTrue()), join(dir, 'knoxcoder'));
	write(join(dir, 'bin/knoxcoder'), '#!/usr/bin/env sh\nexit 0\n', 0o755);
	write(join(dir, 'knoxcoder.png'), 'png');
	write(join(dir, 'resources/app/package.json'), '{}');
	// The link app-files.ts makes where KnoxCoder 2.x has a folder.
	write(join(dir, 'resources/app/node_modules/.pnpm/typescript@6/node_modules/typescript/package.json'), '{"version":"6"}');
	mkdirSync(join(dir, 'resources/app/extensions/node_modules'), { recursive: true });
	symlinkSync('../../node_modules/.pnpm/typescript@6/node_modules/typescript', join(dir, 'resources/app/extensions/node_modules/typescript'));
	if (product) {
		write(join(dir, 'resources/app/product.json'), JSON.stringify(product));
	}
}

function realTrue() {
	return ['/usr/bin/true', '/bin/true'].find(existsSync)!;
}

export const stable = { version: '1.151.0', knoxcoderVersion: '3.0.0', quality: 'stable', applicationName: 'knoxcoder', nameLong: 'KnoxCoder', nameShort: 'KnoxCoder', linuxDesktopName: 'knoxcoder', linuxIconName: 'knoxcoder', urlProtocol: 'knoxcoder' };
