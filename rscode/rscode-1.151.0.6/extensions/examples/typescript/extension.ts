import { commands, type ExtensionContext } from 'vscode';

export function activate(context: ExtensionContext): void {
    context.subscriptions.push(commands.registerCommand('example.typescript.answer', (): number => 42));
}
