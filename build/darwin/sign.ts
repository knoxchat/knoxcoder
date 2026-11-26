/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import fs from 'fs';
import path from 'path';
import { sign, type SignOptions } from '@electron/osx-sign';
import { spawn } from '@malept/cross-spawn-promise';
import { getElectronVersion } from '../lib/electronVersion.ts';

const root = path.dirname(path.dirname(import.meta.dirname));
const product = JSON.parse(fs.readFileSync(path.join(root, 'product.json'), 'utf8'));

/**
 * Azure Pipelines stores the Developer ID in `buildagent.keychain`.
 * Local `build_dmg.sh` leaves `AGENT_TEMPDIRECTORY` unset so codesign uses
 * the login keychain.
 */
function getKeychainPath(tempDir: string | undefined): string | undefined {
	return tempDir ? path.join(tempDir, 'buildagent.keychain') : undefined;
}

function getEntitlementsForFile(filePath: string): string {
	if (filePath.includes(' Helper (GPU).app')) {
		return path.join(import.meta.dirname, 'helper-gpu-entitlements.plist');
	} else if (filePath.includes(' Helper (Renderer).app')) {
		return path.join(import.meta.dirname, 'helper-renderer-entitlements.plist');
	} else if (filePath.includes(' Helper (Plugin).app')) {
		return path.join(import.meta.dirname, 'helper-plugin-entitlements.plist');
	} else if (filePath.includes(' Helper.app')) {
		return path.join(import.meta.dirname, 'helper-entitlements.plist');
	}
	return path.join(import.meta.dirname, 'app-entitlements.plist');
}

function isRetriableSignError(errorMessage: string): boolean {
	return (
		errorMessage.includes('The specified item could not be found in the keychain.') ||
		// Apple's timestamp authority is intermittent; Electron apps hit it once per nested file.
		errorMessage.includes('The timestamp service is not available') ||
		errorMessage.includes('A timestamp was expected but was not found') ||
		errorMessage.includes('timestamp service')
	);
}

async function retrySignOnTransientError<T>(fn: () => Promise<T>, maxRetries: number = 5): Promise<T> {
	let lastError: Error | undefined;

	for (let attempt = 1; attempt <= maxRetries; attempt++) {
		try {
			return await fn();
		} catch (error) {
			lastError = error as Error;

			const errorMessage = error instanceof Error ? error.message : String(error);
			if (!isRetriableSignError(errorMessage) || attempt === maxRetries) {
				throw error;
			}

			console.log(`Signing attempt ${attempt}/${maxRetries} failed with a transient error, retrying...`);
			console.log(`Error: ${errorMessage}`);

			// Timestamp flakes often clear after a short pause; back off more aggressively than keychain retries.
			const delay = 2000 * Math.pow(2, attempt - 1);
			console.log(`Waiting ${Math.round(delay)}ms before retry...`);
			await new Promise(resolve => setTimeout(resolve, delay));
		}
	}

	throw lastError;
}

function resolveArch(): string {
	const arch = process.env['VSCODE_ARCH'];
	if (arch) {
		return arch;
	}

	switch (process.arch) {
		case 'arm64':
			return 'arm64';
		case 'x64':
			return 'x64';
		default:
			throw new Error(`Unsupported architecture: ${process.arch}`);
	}
}

async function setPlistString(plistPath: string, key: string, value: string): Promise<void> {
	try {
		await spawn('plutil', ['-replace', key, '-string', value, plistPath]);
	} catch {
		await spawn('plutil', ['-insert', key, '-string', value, plistPath]);
	}
}

async function main(buildDir?: string): Promise<void> {
	const tempDir = process.env['AGENT_TEMPDIRECTORY'];
	const arch = resolveArch();
	const identity = process.env['CODESIGN_IDENTITY'] ?? process.env['APPLE_SIGNING_IDENTITY'];

	if (!buildDir) {
		throw new Error('Build directory argument is required');
	}

	if (!identity) {
		throw new Error('$CODESIGN_IDENTITY or $APPLE_SIGNING_IDENTITY not set');
	}

	const appRoot = path.join(buildDir, `VSCode-darwin-${arch}`);
	const appName = product.nameLong + '.app';
	const infoPlistPath = path.resolve(appRoot, appName, 'Contents', 'Info.plist');
	const keychain = getKeychainPath(tempDir);

	const appOpts: SignOptions = {
		app: path.join(appRoot, appName),
		platform: 'darwin',
		optionsForFile: (filePath) => ({
			entitlements: getEntitlementsForFile(filePath),
			hardenedRuntime: true,
		}),
		preAutoEntitlements: false,
		preEmbedProvisioningProfile: false,
		version: getElectronVersion(root).electronVersion,
		identity,
		...(keychain ? { keychain } : {}),
	};

	// Only overwrite plist entries for x64 and arm64 builds,
	// universal will get its copy from the x64 build.
	if (arch !== 'universal') {
		await setPlistString(infoPlistPath, 'NSAppleEventsUsageDescription', 'An application in Visual Studio Code wants to use AppleScript.');
		await setPlistString(infoPlistPath, 'NSMicrophoneUsageDescription', 'An application in Visual Studio Code wants to use the Microphone.');
		await setPlistString(infoPlistPath, 'NSCameraUsageDescription', 'An application in Visual Studio Code wants to use the Camera.');
		await setPlistString(infoPlistPath, 'NSAudioCaptureUsageDescription', 'An application in Visual Studio Code wants to use Audio Capture.');
		await setPlistString(infoPlistPath, 'NSLocalNetworkUsageDescription', 'The app uses your local network for DNS resolution and to connect to locally running services.');
	}

	await retrySignOnTransientError(() => sign(appOpts));
}

if (import.meta.main) {
	main(process.argv[2]).catch(async err => {
		console.error(err);
		const keychain = getKeychainPath(process.env['AGENT_TEMPDIRECTORY']);
		if (keychain) {
			const identities = await spawn('security', ['find-identity', '-p', 'codesigning', '-v', keychain]);
			console.error(`Available identities:\n${identities}`);
			const dump = await spawn('security', ['dump-keychain', keychain]);
			console.error(`Keychain dump:\n${dump}`);
		}
		process.exit(1);
	});
}
