// What signs the app and the disk image on a Mac: the environment, or `.env.signing` in the root of the repository, which
// KnoxCoder 2.x's build_dmg.sh reads too. Git ignores that file. Its values are never printed and never written to another file.
import { existsSync, readFileSync, statSync } from 'node:fs';

export interface Signing {
	/** The name of a Developer ID Application identity, or `-` for an ad-hoc signature. */
	identity: string;
	notarize: boolean;
	/** What `notarytool submit` signs in with, for a command line of bash: a password is only the name of a variable of [`secrets`]. */
	notaryLogin: string;
	/** For the environment of the notary commands. */
	secrets: Record<string, string>;
	bundleId?: string;
}

type Variables = Record<string, string | undefined>;

export const shellQuote = (value: string) => `'${value.replaceAll("'", `'\\''`)}'`;

/** The assignments of a shell file without expansions: nothing in it is run. */
export function parseVariables(text: string): Record<string, string> {
	const variables: Record<string, string> = {};
	for (const line of text.split(/\r?\n/)) {
		const found = /^\s*(?:export\s+)?([A-Za-z_]\w*)=(?:"((?:[^"\\]|\\.)*)"|'([^']*)'|([^\s#"']*))\s*(?:#.*)?$/.exec(line);
		if (found) {
			const [, name, double, single, plain] = found;
			variables[name] = double?.replace(/\\(["\\$`])/g, '$1') ?? single ?? plain;
		} else if (/^\s*[^\s#]/.test(line)) {
			// Without the line, which may hold a secret.
			throw new Error('.env.signing has a line that is no NAME=value');
		}
	}
	return variables;
}

/** `file` is the text of `.env.signing`. The environment goes first; `IDENTITY=-` signs ad-hoc whatever the file says. */
export function signing(env: Variables, file?: string): Signing {
	const own = env.IDENTITY === undefined && file !== undefined ? parseVariables(file) : {};
	const identity = env.IDENTITY ?? (own.APPLE_SIGNING_IDENTITY || '-');
	const notarize = identity !== '-' && (env.NOTARIZE === undefined ? own.NOTARIZE === 'true' || own.NOTARIZE === '1' : env.NOTARIZE === '1');
	const profile = env.APPLE_NOTARY_KEYCHAIN_PROFILE || own.APPLE_NOTARY_KEYCHAIN_PROFILE;
	const { APPLE_ID, APPLE_PASSWORD, APPLE_TEAM_ID } = own;
	const hasAccount = !profile && APPLE_ID && APPLE_PASSWORD && APPLE_TEAM_ID;
	return {
		identity,
		notarize,
		notaryLogin: hasAccount ? '--apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" --team-id "$APPLE_TEAM_ID"' : `--keychain-profile ${shellQuote(profile || 'knoxcoder-notary')}`,
		secrets: hasAccount && notarize ? { APPLE_ID, APPLE_PASSWORD, APPLE_TEAM_ID } : {},
		bundleId: own.BUNDLE_ID || undefined,
	};
}

/** The text of the file, which nobody else on the computer should be able to read. */
export function readSigningFile(path: string): string | undefined {
	if (!existsSync(path)) {
		return undefined;
	}
	if (statSync(path).mode & 0o077) {
		console.warn(`${path} can be read by other users of this computer: chmod 600 it`);
	}
	return readFileSync(path, 'utf8');
}
