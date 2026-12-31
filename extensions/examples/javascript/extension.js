const vscode = require('vscode');

exports.activate = function (context) {
    context.subscriptions.push(vscode.commands.registerCommand('example.javascript.answer', () => 42));
};
