// What an installed KnoxCoder 2.x (the Electron app in the root of this repository) is known by, so that a package of
// this app replaces it: port/product.json has the names and the bundle id, this file the rest. The values are 2.x's
// product.json's; identity.test.ts compares them while that file is there.
import { join } from 'node:path';

/** The KnoxCoder repository: LICENSE.txt, LICENSE.vscode.txt and the installer pictures of `resources` and `build`. */
export const knoxcoderSrc = process.env.KNOXCODER_SRC ?? join(import.meta.dir, '../../../../..');

/** product.json entries that upstream's file has for Code - OSS and port/product.json leaves out. */
export const identity = {
	win32MutexName: 'knoxcoder',
	win32DirName: 'KnoxCoder',
	win32NameVersion: 'KnoxCoder',
	win32RegValueName: 'KnoxCoder',
	win32AppUserModelId: 'Knox.KnoxCoder',
	win32ShellNameShort: 'K&noxCoder',
	win32x64AppId: '{{D77B7E06-80BA-4137-BCF4-654B95CCEBC5}',
	win32arm64AppId: '{{D1ACE434-89C5-48D1-88D3-E2991DF85475}',
	win32x64UserAppId: '{{CC6B787D-37A0-49E8-AE24-8559A032BE0C}',
	win32arm64UserAppId: '{{3AEBF0C8-F733-4AD4-BADE-FDB816D53D7B}',
	win32TunnelMutex: 'knoxcoder-tunnel',
	win32TunnelServiceMutex: 'knoxcoder-tunnelservice',
	tunnelApplicationName: 'knoxcoder-tunnel',
	serverApplicationName: 'knoxcoder-server',
	serverDataFolderName: '.knoxcoder-server',
	serverLicenseUrl: 'https://github.com/knoxchat/knoxcoder/blob/main/LICENSE.txt',
	licenseFileName: 'LICENSE.txt',
};

export const homepage = 'https://github.com/knoxchat/knoxcoder';
export const maintainer = 'KnoxCoder <knoxchat@users.noreply.github.com>';
export const summary = 'Code editor with the Knox coding agent';
/** The SPDX id of 2.x's package.json `license`; port/product.json's `licenseName` is its short form. */
export const license = 'GPL-3.0-only';
/** The first version that is not Electron's: a package that upgrades an older one replaces 2.x. */
export const firstVersion = '3.0.0';
