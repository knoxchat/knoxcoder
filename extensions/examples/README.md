# Example extensions

The three starters under `extensions/examples` contribute commands that return the number 42. Each targets this editor with `"engines": { "rscode": ">=1.151.0.1", "vscode": "^1.151.0" }`. The VS Code field is for VSIX tooling. `engines.rscode` keeps the name that RSCode gave it, and so do `rscodeWasm` and the SDK.

Choose one route in `package.json`.

- Themes and other declarative packages omit executable entry points. They contribute data without activating code.
- JavaScript and compiled TypeScript use `"main": "./extension.js"`. The existing extension host activates on the contributed command. Keep the disposable returned by `vscode.commands.registerCommand` in `context.subscriptions` so host shutdown removes the handler. See upstream `src/vs/workbench/api/common/extHostCommands.ts` (`registerCommand`).
- Rust components use `"rscodeWasm": { "main": "extension.wasm", "apiVersion": "1.0.0", "capabilities": ["commands"] }`. Use a relative package path and omit top-level `main` and `browser`. A component failure ends the invocation. There is no fallback runtime.

## Build and package

The JavaScript example ships as written. From the repository root, build the TypeScript and Rust examples with Bun and the Rust toolchain selected by the native workspace.

```sh
(cd extensions/examples/typescript && bun run build)
(cd native && rustup target add wasm32-wasip2 && cargo gc build --locked --release --target wasm32-wasip2 --manifest-path ../extensions/examples/rust/Cargo.toml --target-dir target/rscode-fixtures)
cp native/target/rscode-fixtures/wasm32-wasip2/release/example_rust.wasm extensions/examples/rust/extension.wasm
```

For each VSIX, stage that example's `package.json`, built `extension.js` or `extension.wasm`, README and license at the extension root. Exclude source, build directories and lockfiles from the payload. Keep `vscode` external when bundling. The host supplies it. The Rust SDK is a build dependency only.

## Component lifecycle

The interface in `extensions/sdk/wit/commands.wit` is `rscode:extension/commands@1.0.0`. Implement `rscode_sdk::Commands` and export it with `rscode_sdk::export!`. The workbench registers each entry of `contributes.commands` and passes its zero-based position to `invoke`. Keep the manifest order and match arms in sync. Version 1 accepts no command arguments and returns a single unsigned 32-bit number. A new interface needs explicit host support and a matching manifest version.

A trusted workspace and the commands capability are required. The first call loads the component on its own worker. Each extension has one private store and a queue of up to 16 waiting calls. The linker provides no imports, including WASI, filesystem, network, environment or process APIs. The component size limit is 8 MiB. Guest memory is limited to one 32 MiB memory and two tables of up to 4096 elements each. Instantiation and each call have separate two-second budgets checked at 500 ms intervals. Compilation runs outside the guest budget. A trap discards the instance and the next call starts fresh. Removing or replacing the extension disposes its registrations, cancels pending calls and interrupts running guest code on an epoch tick.

## Debug and test

Inspect the extension host log for activation errors. Use the editor's `--node` switch to compare with Bun. For Rust, check the exported interface version, command index and component imports when a call fails. The workbench reports the guest error as a rejected command.

Run the fixture checks from the repository root with the upstream host dependencies installed. The host test builds local VSIX archives with the installer test helper. These fixtures exercise local installation without registry signing or publication.

```sh
port/tools/build/build-exthost
(cd extensions/examples/typescript && bun run build)
port/tools/checks/cargo-test -p zed_extensions rscode:: --include-ignored
port/tools/checks/cargo-test -p app rscode_wasm_commands
```
