const fs = require('node:fs');
const vscode = require('vscode');

// A normal development window persists notification state across launches.
// The extension test runner uses in-memory storage.
exports.activate = async () => {
    const { REGISTRY_MARKER: marker, REGISTRY_PHASE: phase } = process.env;
    if (!marker) return;
    await new Promise(resolve => setTimeout(resolve, 6500));
    try {
        if (phase === 'dismiss') {
            await vscode.commands.executeCommand('notifications.clearAll');
        }
        for (const language of ['javascript', 'typescript', 'rust']) {
            if (vscode.extensions.getExtension('example.example-' + language)) {
                throw new Error('Unexpected installation of ' + language);
            }
        }
        fs.writeFileSync(marker, phase);
    } finally {
        await vscode.commands.executeCommand('workbench.action.quit');
    }
};
