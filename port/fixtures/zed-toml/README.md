# Zed TOML grammar

The TOML grammar as Zed ships it, for the tests of the `treesitter` crate and of Zed packages in `app` and `exthost`.

| File | Source | License |
|---|---|---|
| `toml.wasm` | [tree-sitter/tree-sitter-toml](https://github.com/tree-sitter/tree-sitter-toml) at commit `342d9be207c2dba869b9967124c679b5e6fd0ebe` (the revision the extension's `extension.toml` names), compiled by Zed's extension builder with wasi-sdk's clang 19.1.5 (`clang -fPIC -shared -Os`) | MIT, `LICENSE-tree-sitter-toml` |
| `config.toml`, `highlights.scm`, `injections.scm`, `outline.scm` | `languages/toml/` of [zed-extensions/toml](https://github.com/zed-extensions/toml) at commit `8e18e5045841f0f265f9c8b89f138c7f7dd09e2e` (version 1.1.0) | Apache-2.0, `LICENSE-zed-extensions-toml` |

Beside the grammar's own code, `toml.wasm` holds a piece of [wasi-libc](https://github.com/WebAssembly/wasi-libc) that wasi-sdk links into every module: the reactor entry point `_initialize` of `crt1-reactor.c`, which runs the module's constructors once. wasi-libc is licensed under Apache-2.0 WITH LLVM-exception, Apache-2.0 or MIT, at the user's choice; this fixture takes it under MIT, `LICENSE-wasi-libc`.
