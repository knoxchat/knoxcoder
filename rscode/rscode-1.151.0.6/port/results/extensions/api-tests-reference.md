# vscode-api-tests on the reference build (1.151.0, untouched)

Command, on the Mac Studio in `~/Developer/vscode-ref-1.151.0` (`release/1.151` at b0a88f1ae0e, before the 1.151.0 tag; milestone 33; 1.150.0 gave 362/46/1 in `~/Developer/vscode-ref-1.150.0`, 1.148.0 362/46/0, 1.147.0 356/46/0): `SHELL=/bin/bash ./scripts/test-integration.sh --suite api-folder` and `--suite api-workspace` (Electron 43.8.13 dev build from `npm run electron`), run from the checkout's real path (`cd "$(pwd -P)"`): `~/Developer` is a link to another volume, and from the linked path the workspace tests that compare `vscode.workspace` paths with `__dirname` fail (api-folder 3, api-workspace 4).

| suite | passing | pending | failing |
|-------|---------|---------|---------|
| api-folder | 366 | 47 | 0 |
| api-workspace | 4 | 0 | 0 |

`SHELL=/bin/bash` is required on the Studio: under its fish login shell, tests fail on the environment, not the product (the terminal tests capture fish's prompt or time out). Run of 2026-12-15. 1.151.0 adds `vscode API - ExtensionContext.withLock` (3 tests, ported: Decisions "withLock" in port/ledger.md), a second CDP test and one pending test; 1.150.0's flaky `vscode API - window` "active editor not always correct... #49125" passed.

The port is held to 322/28/0 (folder): the suites and tests of features removed by decision (port/notes.md) leave the target. Counted from the bash run's log, top-level suites:

| suite | passing | pending |
|-------|---------|---------|
| chat | 5 | 3 |
| chat - browser tools | 11 | 1 |
| chat - run_in_terminal | 3 | 12 |
| lm | 5 | 0 |
| vscode API - browser (integrated browser, removed) | 17 | 3 |
| vscode API - browser CDP (integrated browser, removed) | 2 | 0 |
| vscode API - env: `env.remoteName` (asserts the removed `vscode.github-authentication` sign-in extension is installed) | 1 | 0 |
| total | 44 | 19 |
