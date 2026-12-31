import { expect, test } from 'bun:test';
import { parseVariables, signing } from './signing.ts';

const FILE = `# Signing
APPLE_SIGNING_IDENTITY="Developer ID Application: Example (TEAM000000)"
APPLE_ID=somebody@example.com # the account
export APPLE_PASSWORD='fake "pass$word'
APPLE_TEAM_ID=TEAM000000

BUNDLE_ID="com.example.app"
NOTARIZE=true
`;

test('a file of 2.x signs and notarizes', () => {
	const { secrets, ...rest } = signing({}, FILE);
	expect(rest).toEqual({
		identity: 'Developer ID Application: Example (TEAM000000)',
		notarize: true,
		notaryLogin: '--apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" --team-id "$APPLE_TEAM_ID"',
		bundleId: 'com.example.app',
	});
	expect(secrets).toEqual({ APPLE_ID: 'somebody@example.com', APPLE_PASSWORD: 'fake "pass$word', APPLE_TEAM_ID: 'TEAM000000' });
	expect(rest.notaryLogin).not.toContain('fake');
});

test('the environment goes before the file', () => {
	const profile = { notaryLogin: "--keychain-profile 'knoxcoder-notary'", secrets: {}, bundleId: undefined };
	expect(signing({ IDENTITY: '-' }, FILE)).toEqual({ identity: '-', notarize: false, ...profile });
	expect(signing({ IDENTITY: 'Mine', NOTARIZE: '1' }, FILE)).toEqual({ identity: 'Mine', notarize: true, ...profile });
	expect(signing({}, undefined)).toEqual({ identity: '-', notarize: false, ...profile });
	expect(signing({ NOTARIZE: '0' }, FILE)).toMatchObject({ notarize: false, secrets: {} });
	const kept = signing({ APPLE_NOTARY_KEYCHAIN_PROFILE: "it's" }, FILE);
	expect([kept.notaryLogin, kept.secrets]).toEqual(["--keychain-profile 'it'\\''s'", {}]);
});

test('nothing in the file is run, and an error does not show it', () => {
	expect(parseVariables('A="$(touch /tmp/x)"\nB="a\\"b"\nC=\n')).toEqual({ A: '$(touch /tmp/x)', B: 'a"b', C: '' });
	expect(() => parseVariables('fake-password')).toThrow('.env.signing has a line that is no NAME=value');
});
