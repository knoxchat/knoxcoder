# RSCode Rust Example

Build the WebAssembly component using the instructions in the repository runtime guide. The command needs a trusted workspace.

Run **Rust: Return the Answer** in the Command Palette. The command returns the number 42 to its caller without opening a notification. To check the result from another extension, call `await vscode.commands.executeCommand("example.rust.answer")`.
