// A main makes the host map tests/ to this extension, whose enabledApiProposals the checks use.
const { writeFileSync } = require('fs');
const vscode = require('vscode');

// Without extension tests, update-check has this install a pre-release from the gallery and answers the publisher
// trust dialog; the tests then find it installed.
exports.activate = async () => {
	if (!process.env.INSIDER_GALLERY_DONE) {
		return;
	}
	let result = 'installed';
	try {
		await vscode.commands.executeCommand('workbench.extensions.installExtension', 'rust-lang.rust-analyzer', { installPreReleaseVersion: true });
	} catch (error) {
		result = `failed: ${error.message}`;
	}
	writeFileSync(process.env.INSIDER_GALLERY_DONE, result);
};
