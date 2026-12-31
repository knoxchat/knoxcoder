# Port tools

Run commands from the checkout root. Open a script for its arguments and environment. For example, `port/tools/infra/studio 'port/tools/checks/cargo-test -p app notebook::tests::'` runs one Rust test group. Use `port/tools/infra/studio --lane 'port/tools/ui/pixel-check'` for a window comparison. See [Testing](../../docs/testing.md) for local runs and [Packaging](../../docs/packaging.md) for release steps.

## Build and test

| Task | Tools |
| --- | --- |
| Prepare the build | [Extension host](build/build-exthost), [built-in extensions](build/fetch-builtin-extensions), [Ghostty Zig packages](build/fetch-ghostty-zig-packages) |
| Build for another OS | [Linux container](build/linux-build), [run directly on the Studio](linux/run), [Windows cross-build](build/windows-build) |
| Manage the Studio | [Run a command](infra/studio), [clean mirrors](infra/studio-clean), [create a VM](infra/gui-vm), [allocate a desktop](infra/gui-lane), [limit concurrent builds](infra/build-slot) |
| Test the app | [Rust tests](checks/cargo-test), [window startup](checks/run-app-check), [packaged app](checks/app-smoke), [Linux and Windows smoke test](linux/smoke) |
| Check system integration | [Shell](checks/shell-check), [relaunch and GUI](checks/shell-gui-check), [settings](checks/settings-check), [user data](checks/user-data-fs-check) |
| Check extensions | [Upstream API suites](extensions/api-tests), [built-in suites](extensions/extension-tests), [VSIX install and removal](extensions/extensions-check), [webviews](extensions/webview-check), [EditContext](extensions/edit-context-check) |
| Audit privacy | [Runtime behavior](privacy/privacy-check), [network capture](privacy/network-capture), [telemetry in shipped code](privacy/telemetry-source-check) |
| Measure performance | [Benchmark](perf/bench), [large tree](perf/large-tree) to open in it, [check budgets](perf/bench-check.ts), [Zed](perf/bench-zed), [Winc](perf/bench-winc) and [Wu](perf/bench-wu) launchers, [memory soak](perf/memory-soak) |

## Compare with VS Code

| Task | Tools |
| --- | --- |
| Compare both apps | [Still frames](ui/pixel-check), [replay input](ui/ui-pair), [accessibility](ui/a11y-check), [custom documents](ui/custom-document-pair), [product icons](ui/product-icons-pair), [rounded corners](ui/corner-lab) |
| Inspect VS Code alone | [Screenshot](reference/ref-screenshot), [DOM](reference/ref-dom), [hover](reference/ref-hover), [context menu](reference/ref-contextmenu), [menu bar](reference/ref-menubar), [commands](reference/ref-commands) |
| Generate port data | [Keybindings](generate/default-keybindings), [settings](generate/dump-settings), [icon registry](generate/gen-icon-registry.ts), [proxy IDs](generate/gen-proxy-ids.ts) |
| Review language coverage | [Inventory and README](translation/readme-translation.ts), [review rules by area](translation/) |

## Maintain the repository

| Task | Tools |
| --- | --- |
| Track the port | [Check the ledger](ledger/ledger-check.ts), [compare GitHub issues](ledger/ledger-issues.ts), [generate units](ledger/gen-ledger.ts), [update coverage](ledger/readme-coverage.ts), [compare upstream tags](ledger/uplift-diff.ts) |
| Check a change | [Documentation links and symbols](ci/docs-check.ts), [licenses](ci/check-licenses), [CI job selection](ci/ci-changes) |
| Reuse shared code | [Upstream paths and charts](lib/), [package contents](package/app-files.ts), [shipped dependencies](package/shipped-files.ts), [TypeScript server](tsrs/) |

## Package and release

| Task | Tools |
| --- | --- |
| macOS | [Set up a Mac](macos/setup.sh), [test](macos/test.sh), [debug](macos/debug.sh), [build, sign and pack](../../build_dmg.sh), [app bundle](macos/package-app), [disk image layout](macos/dmg.py), [signing](macos/macos-sign), [rotate signing secrets](macos/macos-signing-secrets) |
| Linux | [Package](linux/package-linux), [AppImage](linux/appimage), [AppImage launcher](linux/AppRun), [Debian](linux/deb), [RPM](linux/rpm), [Flatpak and Snap](linux/store-packages) |
| Windows | [Package](windows/package-windows), [user setup](windows/user-setup), [sign](windows/sign.ps1), [release](windows/release.ts), [Store build](windows/store.ps1), [Store submission](windows/store_submit.py) |
| Publish and verify | [Collect and check a release](release/prepare-release.ts), [local update feed](release/update-feed), [end-to-end update check](release/update-check) |

Keep tests and private helpers beside the tool they serve. Put shared workspaces and input steps in [fixtures](../fixtures/) and check reports in [results](../results/). Add new commands to the relevant task above.

Run `bun test port/tools extensions/builtin` for the Bun suite. Run `python3 port/tools/package/test_install.py` and `python3 port/tools/windows/store_test.py` for the installer and Store tests.
