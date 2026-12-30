# Zed extension fixtures

Zed extensions of the port's own (Apache-2.0, as the repository) for the tests of the wasm host (`native/crates/zed_extensions`, `app/src/workbench/zed_code.rs`):

- `api-0.0.1`: `zed_extension_api` 0.0.1, a server `first-ls` that reads its config record (server and language name), downloads the fake release to its output file name `first-server` and finds `fixture-tool`.
- `api-0.0.4`: `zed_extension_api` 0.0.4, a server `fourth-ls` with the config record, a download to a path, the installation statuses `checking-for-update` and `none`, and initialization options as text.
- `api-0.0.6`: `zed_extension_api` 0.0.6, a server `sixth-ls` by its id, reading its settings, downloading and making the download executable, finding `fixture-tool`, with workspace configuration and completion labels.
- `api-0.1`: `zed_extension_api` 0.1.0, a server `early-ls` whose command names a release found by its tag and the worktree's root.
- `api-0.5`: `zed_extension_api` 0.5.0 (the bindings of 0.2 to 0.5), a server `fifth-ls` that reads its settings and `binary.env`, runs `fixture-tool` through `process`, and adds to another server's workspace configuration.
- `api-0.7`: `zed_extension_api` 0.7.0. Its language server `fixture-ls` tells servers the language id `fixture-toml` for TOML (`language_ids`), reads its settings and the language's, installs a server from the latest GitHub release of `fixture/server` (a local fake in the tests), reads `fixture.txt` of the worktree, finds `fixture-tool` on the shell's `PATH`, runs `echo`, and answers initialization options, workspace configuration, additional options for `other-ls`, completion labels and the `fixture-debug` adapter. Its settings `fail`, `trap`, `spin` and `sleep` make it fail (its additional options too), panic, loop and run `sleep 30`; a debug configuration without `request` but with `processId` is an attach.
- `api-0.8`: API 0.8.0, which no `zed_extension_api` release on crates.io has: bound with `wit-bindgen` to the WIT of the wasm host (`native/crates/zed_extensions/wit/since_v0.8.0`) and its `zed:api-version` section written by hand. A server `eighth-ls` reading its settings through `get-settings`, the schemas of its options, and the `eighth-debug` adapter on an IPv6 loopback port.

`port/tools/build/build-zed-fixtures` builds them for `wasm32-wasip2` into packages under `native/target/zed-fixtures/<name>` (`extension.toml` and `extension.wasm`); the tests run it once per process (`zed_extensions/src/test_support.rs::fixture`). The built wasm is never committed.
