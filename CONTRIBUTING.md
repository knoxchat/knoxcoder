# Contributing to KnoxCoder

KnoxCoder 3 is a port of VS Code 1.151.0 to Rust and [GPUI](https://www.gpui.rs), based on [RSCode](https://github.com/rokartur/rscode), with the coding agent Knox built in. The editor is 1:1: the same keyboard, mouse, settings, extension API and tests. Knox lives in `native/knox`, and [its own guide](native/knox/PORTING.md) comes before a change there. KnoxCoder 2.x, the Electron edition, is in `knoxcoder/` with its own [guide](knoxcoder/AGENTS.md). The editor lives in `native/` (Rust) and `port/` (tools, ledger, notes, patches). Upstream VS Code is a plain checkout in `upstream/` and is never edited: the few changes the extension host needs are `port/patches/*.patch`, applied to a build copy, and the port's product settings are `port/product.json`.

## Setup

For a source build, run the steps below from a checkout of this repository; `cargo install` alone does not install the extension host or built-in extensions.

You need Rust (stable) with [cargo-gc](https://cargo-gc.leostera.dev) 0.2.0 (`cargo install cargo-gc --version 0.2.0 --locked`), [Bun](https://bun.sh) 1.4.5, Node.js 24 (for VS Code's own install and compile) and [Zig](https://ziglang.org) 0.17.1 to build libghostty-vt. Run `zig version` in the shell that runs Cargo, or check the executable named by `ZIG` if set. Every cargo command runs as `cargo gc <cmd>`: it removes the build artifacts no recent build used, so `native/target` stays bounded.

Building Wasmtime also requires [CMake](https://cmake.org/download/) on your `PATH` (`brew install cmake` on macOS with Homebrew). Check with `cmake --version`.

On macOS, check two more prerequisites before building.

- Install the full [Xcode](https://developer.apple.com/xcode/) app (26 or later) and open it once to finish setup. The build uses Xcode's Icon Composer to render Dock icons. If `xcode-select -p` points to `/Library/Developer/CommandLineTools`, select Xcode with `sudo xcode-select --switch /Applications/Xcode.app`.
- GPUI uses the [Metal Toolchain](https://developer.apple.com/documentation/xcode/downloading-and-installing-additional-xcode-components) to compile shaders. If `xcrun metal --version` reports a missing toolchain, run `xcodebuild -downloadComponent metalToolchain` and check again.

On a Mac, `port/tools/macos/setup.sh` checks these tools and does the steps below; `port/tools/macos/debug.sh` then builds and starts the app, and `port/tools/macos/test.sh` runs the tests.

```sh
git clone --branch 1.151.0 --depth 1 https://github.com/microsoft/vscode upstream
(cd upstream && npx -y pnpm@12.26.0 install && npx -y pnpm@12.26.0 run compile)
bun port/tools/build/build-exthost
(cd native && cargo gc build --release -p app)
native/target/release/knoxcoder
```

`build_dmg.sh` (macOS) and `port/tools/linux/package-linux` make the release app; their headers list the options. Run `port/tools/build/build-exthost` again after a change to `port/patches/` or `port/product.json`.

`./clean.sh` frees the disk space of all builds (`target`) and installed packages (`node_modules`), those of `upstream` too; finished packages such as the DMG stay. `./clean.sh target` keeps the installed packages, so that the next build needs no new setup, and `--dry-run` only lists the folders.

### Recover from a Ghostty package hash mismatch on macOS

Older builds can leave AppleDouble entries in Zig's cached Ghostty archives. If Zig reports a hash mismatch for these packages, run the following once from the repository root, then retry the build. The second column of the fetch script's package list is the cache key for each of the five archives.

```sh
cache=${ZIG_GLOBAL_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/zig}
awk '/^done <</ {packages=1; next} packages && NF == 2 {print $2}' port/tools/build/fetch-ghostty-zig-packages |
  while read -r hash; do rm -f -- "$cache/p/$hash.tar.gz"; done
port/tools/build/fetch-ghostty-zig-packages
```

## How the code is built

- [ARCHITECTURE.md](ARCHITECTURE.md) is the map: the crates, the processes, the path of a key and of a frame, and the invariants. Read it first.
- [docs/](docs/README.md) goes one level deeper per area: the [workbench](docs/workbench.md), the [editor](docs/editor.md), the [extension host](docs/extension-host.md) and [testing](docs/testing.md). Its index lists the areas that have no document yet.
- [docs/memory-safety.md](docs/memory-safety.md) has the rules for `unsafe` code and the inventory of every file that has it.
- [docs/performance.md](docs/performance.md) has the budgets, the rules for hot paths and the gates.

## How work is tracked

- `port/ledger.md` and `port/ledger/` are the one source of truth. The Work table holds decisions and milestones with their "done when" checks: the open rows in `port/ledger.md`, the closed ones in `port/ledger/done.md`. The Units table, one file per area in `port/ledger/units`, has one row per upstream folder, with its status, open gaps and the narrowest check that proves it. Search it, it is large: `rg -n '^\| workbench/contrib/scm ' port/ledger/units`.
- `port/notes.md` holds decisions, traps and findings per milestone, reached from the ledger rows.
- A gap leaves its cell, and a row turns `verified`, in the commit that closes it. `bun port/tools/ledger/ledger-check.ts` checks that the tables agree.

## The bar for a change

- Match upstream 1.151.0: its behavior, look and tests. Cite the upstream file the change follows. A deliberate difference is a decision in `port/notes.md`.
- A fix comes with a test that fails without it (`port/tools/checks/cargo-test <name>`).
- A UI change comes with a side-by-side check against VS Code: `port/tools/ui/pixel-check` for still windows, `port/tools/ui/ui-pair` for states reached by clicks and keys.
- An `unsafe` block has a `// SAFETY:` comment and its file a row in the inventory of [docs/memory-safety.md](docs/memory-safety.md). `cargo gc clippy --workspace --all-targets --locked -- -D warnings` fails without the comment, `bun port/tools/ci/docs-check.ts` without the row.
- A change to a hot path comes with the numbers of its gate from before and after ([docs/performance.md](docs/performance.md)).
- The subject of a commit is one sentence that says what changes for the user or the code: `Close All Editors closes Settings and Keyboard Shortcuts, too.` The body says why, if the subject does not.
- Markdown: one paragraph per source line, no hard wrapping. UI labels use title-style capitalization, as upstream's.

## License

KnoxCoder is licensed under the [GNU GPL-3.0](LICENSE.txt). The parts that come from RSCode stay available under the [Apache License 2.0](port/rscode/LICENSE.txt).
