import { expect, test } from 'bun:test';
import { openFolders } from './system-files.ts';

test('openFolders adds inode/directory to the first MimeType line', () => {
	const entry = '[Desktop Entry]\nName=RSCode\nMimeType=application/x-rscode-workspace;\n\n[Desktop Action new-empty-window]\nName=New Empty Window\n';
	expect(openFolders(entry)).toBe(entry.replace('MimeType=', 'MimeType=inode/directory;'));
});
