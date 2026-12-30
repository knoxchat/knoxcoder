# Source control extensions

## VS Code 1.151.0

On 2026-12-15, `port/tools/extensions/extension-tests git` and `port/tools/extensions/extension-tests github` used the compiled extensions from b0a88f1ae0e. The port ran Git with the release build and GitHub with the combined debug build at ee22b3d5426. The same suites ran on the reference with `APP=reference`.

| suite | port passing | port pending | port failing | reference passing | reference pending | reference failing |
|-------|--------------|--------------|--------------|-------------------|-------------------|-------------------|
| git | 172 | 4 | 0 | 172 | 4 | 0 |
| github | 11 | 0 | 0 | 11 | 0 | 0 |

Git's `modelConfiguration.test.ts` checks that only a Git setting change reopens the repositories. GitHub's `github.test.ts` checks File > Share, editor links, notebook cells and untitled resources. Three cases failed during cleanup before the port registered `workbench.action.revertAndCloseActiveEditor` from `editorActions.ts` (`RevertAndCloseEditorAction`).

The GitHub runner exports the test runner as its default. In the disposable extension copy, an adapter exposes its `run` function to both hosts. The workspace file preserves the folder URI's trailing slash so the template test can slice the directory prefix from each path.

## Earlier runs

Extension integration tests run against the port and the reference on the Mac Studio. Port: `port/scratch`-style
runner (rscode with `--extensionDevelopmentPath` and `--extensionTestsPath` on the reference checkout's compiled
extension, Bun host). Reference: `SHELL=/bin/bash ./scripts/test-integration.sh --suite <name>` in `~/Developer/vscode-ref`.

| suite | port passing | port pending | port failing | reference passing | reference pending | reference failing |
|-------|--------------|--------------|--------------|-------------------|-------------------|-------------------|
| git | 91 | 2 | 0 | 91 | 2 | 0 |
| git-base | 14 | 0 | 0 | 14 | 0 | 0 |

git-base reference: the same runner on the reference build (`scripts/test-integration.sh --suite git-base` needs pnpm, which the Studio lacks).

Fixed on the way: sinon fake timers in git's `git ignore decorations` suite held the socket extension host's writes
(ipc.net.ts `ProtocolWriter` scheduled with the faked `setTimeout`), and the SCM input box's text model was released
with the host models, which panicked on the next commit (`stages correctly` was the last test before the fix).

## SCM pixel-check window

`port/tools/ui/ui-pair` on `port/fixtures/workspace` copied into a git repository with `notes.txt` changed: Ctrl+Shift+G,
the SCM view lists `notes.txt` (M), a click opens `notes.txt (Working Tree)`, the inline diff with the added line 10.

## merge-conflict

ui-pair with `FILE=conflict.txt` (a `<<<<<<< HEAD` / `=======` / `>>>>>>> feature` block): current and incoming
decorations, the lens line `Accept Current Change | Accept Incoming Change | Accept Both Changes | Compare Changes`
in the UI font, and the previous/next conflict actions in the editor title, as in the reference shot.
