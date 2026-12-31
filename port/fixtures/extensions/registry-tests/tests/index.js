const assert = require('node:assert/strict');
const vscode = require('vscode');

exports.run = async () => {
    const phase = process.env.REGISTRY_PHASE;
    assert.equal(Boolean(process.versions.bun), process.env.REGISTRY_RUNTIME === 'bun');
    if (phase === 'offline' || phase === 'builtin') {
        const themes = vscode.extensions.all.filter(extension => extension.id === 'rscode.theme');
        assert.equal(themes.length, 1);
        assert.ok(!themes[0].isActive);
        for (const language of ['javascript', 'typescript', 'rust']) {
            assert.ok(!vscode.extensions.getExtension('example.example-' + language));
        }
        const settings = vscode.workspace.getConfiguration('workbench');
        if (phase === 'offline') {
            await settings.update('colorTheme', 'RSCode Graphite', vscode.ConfigurationTarget.Global);
        } else {
            assert.equal(settings.get('colorTheme'), 'RSCode Graphite');
        }
        console.log('ok registry ' + phase);
        return;
    }
    const inactive = phase === 'disabled' || phase === 'removed';
    for (const language of ['javascript', 'typescript', 'rust']) {
        const command = 'example.' + language + '.answer';
        if (inactive) {
            assert.ok(!(await vscode.commands.getCommands()).includes(command), command);
            await assert.rejects(Promise.resolve(vscode.commands.executeCommand(command)));
        } else {
            const extension = vscode.extensions.getExtension('example.example-' + language);
            assert.equal(extension.packageJSON.version, phase === 'updated' ? '2.0.0' : '1.0.0');
            assert.equal(await vscode.commands.executeCommand(command), 42);
        }
    }
    const theme = vscode.extensions.getExtension('rscode.theme');
    assert.ok(theme && !theme.isActive);
    const settings = vscode.workspace.getConfiguration('workbench');
    if (phase === 'installed') {
        await settings.update('colorTheme', 'RSCode Graphite', vscode.ConfigurationTarget.Global);
    } else {
        assert.equal(settings.get('colorTheme'), 'RSCode Graphite');
    }
    console.log('ok registry ' + phase);
};
