I want VS Code rebuilt as a native Rust app: the same behavior, the same extensions and the same look pixel for pixel, with the Electron workbench replaced by an interface drawn entirely by GPUI, no telemetry anywhere in it, and the speed and memory use of Wu (`github.com/dstrml/wu`, a Zed fork built on GPUI).

Work in a local clone of `microsoft/vscode` at tag `1.147.0`, in `~/Developer/vscode-gpui`. The tag is pinned because upstream moves daily and you need a fixed target to compare against. Keep a second, untouched checkout of the same tag as the reference.

`src/` at that tag is about 11,900 TypeScript files (182 MB), so this is many sessions of work, and this prompt starts every one of them. If `port/ledger.md` exists you are continuing: read it, `port/notes.md` and the recent git log before anything else.

## Decisions already made

**Extensions run on Bun.** Extensions are JavaScript, so the extension host stays as a separate process, but it runs on Bun instead of Node. Of the 96 folders in `extensions/`, 34 carry code and run in it; the rest are declarative (grammars, themes, snippets, language configuration) and the native side reads them directly. You rewrite everything on the other side of the host's RPC: the Electron main process, the workbench, the editor (Monaco) and the platform services. The Rust app starts the host and implements the 89 `MainThread*Shape` interfaces in `src/vs/workbench/api/common/extHost.protocol.ts`. That boundary is what keeps existing extensions, language servers, debuggers and themes working, so it is where compatibility matters most.

The host and most extensions were written for Node, so compatibility on Bun has to be shown, not assumed. One break is already known: the host hands each extension its `vscode` module by overriding `Module._load` and calling `module.registerHooks` (`src/vs/workbench/api/node/extHostExtensionService.ts`), and in Bun 1.4.5 the first is a no-op and the second is missing, so that part needs `Bun.plugin` or another route. Check the rest the same way against Bun's `docs/runtime/nodejs-compat.mdx`: the `@vscode/native-watchdog` addon the host loads at startup, native addons in extensions, language servers forked from `process.execPath`, and extension debugging over the inspector. Pin the Bun version, keep the host changes small, and keep the host able to run on Node as a control: a failure that shows up on Bun and not on Node, against the same Rust side, is a Bun problem. An extension that works on upstream and fails here is a bug in the port.

**GPUI draws the whole interface.** A browser engine appears only where VS Code itself hosts web content (extension webviews, notebook output), created on demand. A native window wrapped around the old web workbench is not the port.

**The result stays MIT.** Zed and Wu are GPL with some Apache-2.0 crates. You may depend on the Apache ones: the `gpui*` family (from crates.io, Zed or Wu's fork, whichever measures best), `sum_tree`, `scheduler`, `collections`, `util`. Their `editor`, `rope`, `text`, `multi_buffer`, `language`, `terminal`, `workspace`, `project` and most other crates are GPL. Run Wu and read it to learn why it is fast, but depend on none of those crates and copy or translate no code from them; the editor core is ported from VS Code's own source. Each crate carries its own LICENSE file, so check before adding one.

**macOS only for now**, because it is the one platform you can run and check.

## Telemetry

Telemetry means any code whose purpose is to report usage, diagnostics, crashes or experiment assignment to a remote service: `ITelemetryService` and its appenders, the 1DS packages, `tas-client`, the crash reporter, and the `@vscode/extension-telemetry` reporters in ten built-in extensions. It has to be gone, not switched off.

Most of it lives in code you are replacing, so spend no time deleting it there: it goes when the TypeScript workbench goes, and the Rust side never gets any. Delete it from what ships: the extension host, the built-in extensions, and anything else you keep.

One part stays as an inert surface: the telemetry API that third-party extensions call (`vscode.env.isTelemetryEnabled`, `onDidChangeTelemetryEnabled`, `createTelemetryLogger`). Removing it would break those extensions, so keep the API, report telemetry as disabled and drop whatever is logged.

It is done when a search of what ships finds no telemetry code or dependency, and a network capture of a real session shows only requests a user action asked for, none carrying a machine or session identifier. Upstream's `product.json` has no telemetry key because Microsoft adds it at build time, so a quiet network on the open-source build proves nothing by itself. Keep that open-source configuration and add no Microsoft endpoints or branding; it configures no extension gallery, so use Open VSX when the extensions view needs one. VSCodium's `patches/` directory is a good checklist of the surfaces.

## Correctness: upstream is the spec

- `extensions/vscode-api-tests` exercises the extension API end to end and is the gate for the RPC boundary. `scripts/test-integration.sh` launches it through `$INTEGRATION_TEST_ELECTRON_PATH` with `--extensionDevelopmentPath` and `--extensionTestsPath`, so if your binary accepts the same flags the script can drive it unmodified.
- A fixed set of widely used third-party extensions, chosen in the first milestone and listed in the notes (language servers, a debugger, a formatter, one with a native addon), each exercised on the reference and on the port. `vscode-api-tests` proves the API, not that real extension code runs on Bun; this set does.
- Unit tests under `src/vs/**/test`: when you port a module, port its tests with it.
- The reference build, running next to yours on the same workspace: the same input has to produce the same behavior, keyboard handling included. How it looks has its own section below.

The failure I most want to avoid is an app that looks like VS Code in a screenshot and isn't one: services stubbed behind a finished-looking window, and a ledger that says done. When a test cannot pass for a reason that is not a bug in the port (it asserts something Electron-specific, say), record that against the row instead of editing the test.

Known traps:

- Positions crossing the RPC are UTF-16 line and column; Rust strings are UTF-8.
- Themes target TextMate scopes, so tokenization has to produce the scopes upstream produces. Grammars use Oniguruma regexes and find uses JavaScript regex semantics; the `regex` crate matches neither.
- GPUI's API changes quickly and what you remember of it is probably out of date. Pin a version and read its source and examples before writing against it.
- Webviews need a real browser engine embedded in a GPUI window; `longbridge/gpui-component` ships a webview crate worth reading before you write your own.

## Appearance: pixel for pixel

The port looks like VS Code 1:1. For every view, in each of its states, capture the reference and the port the same way at the same window size, scale factor, theme, fonts and settings, and diff the two screenshots. Every box edge, text baseline and glyph origin lands on the same device pixel, and every flat color is the same RGB.

The two apps rasterize with different engines (Chromium's Skia, GPUI's renderer), so the anti-aliased pixels on glyph and curve edges will not be bit-identical. That is the only difference allowed: the diff ignores anti-aliased pixels (the way `pixelmatch` detects them) and has to report zero for the rest. Diff in the default dark, light and high-contrast themes, and freeze whatever moves (cursor blink, animations, clocks) so the result is repeatable.

Take every dimension, font, color, duration and easing from upstream's CSS and layout constants rather than from measuring screenshots, and let the diff confirm it. Where upstream uses a native macOS control (menu bar, context menus, dialogs, traffic lights), use the same control. Text is the hard part: matching it means matching Chromium's fractional glyph advances, line heights and font smoothing, so start there. Web content inside a webview is drawn by another browser engine and is outside this rule; the frame around it is not.

## Performance: Wu is the bar

On the same machine, with release builds, the same scenarios and the same method, the port is within 10% of Wu (commit `a3ced28`) or better on:

- memory, measured the way Wu's `script/memory-benchmark` does it (fresh profile, settle, `footprint` summed over the whole process tree, median of three runs), across the stages in its `docs/memory-benchmark.md`;
- cold start to a usable window;
- keypress-to-paint latency and scroll frame time in a large file;
- opening and searching the 200,000-line log from that benchmark, and searching a repository.

Wu's published numbers come from a software-rendered Linux VM, so they are not targets for this machine: build Wu and measure it here, from outside the process and the same way for every app. Keep one script in the repo that runs every scenario against Wu, the reference VS Code build and the port.

Performance is decided by structure: how text is stored, how much is laid out per frame, what runs on the main thread, how many processes exist. It has to be designed in from the first milestone and measured as each row lands; it cannot be tuned in at the end. A row that misses the bar is not verified: record the gap and what it is made of.

The extension host is the main obstacle, because Wu's benchmark counts the whole process tree and a JavaScript extension host is a cost Wu does not pay. So the app has to be complete for editing with no extension host running, and has to meet the bar in that state. The host starts when extension code first has to run; from then on it is the only overhead allowed above Wu, and every measurement reports it as its own line, next to the reference build's Node host: if the Bun host is not lighter and quicker to start, tell me. Upstream starts it at launch because six built-in extensions activate eagerly (`git`, `git-base`, `github`, `merge-conflict`, `debug-auto-launch`, `copilot-chat`). For each, decide whether its always-on work moves into Rust or its activation can wait, and record the decision.

## Order of work

The first milestone retires the risks before any volume work:

1. Build the reference from source, run it, and get `vscode-api-tests` passing against it, so you know the oracle works before you trust it against your own code.
2. Prove the seam: a GPUI window that starts the extension host on Bun, completes the handshake and round-trips one call in each direction. Then activate the 34 built-in extensions that carry code against that window, once with the host on Bun and once on Node: any difference is a Bun problem to fix or report. The host can connect to its parent over a named pipe (`VSCODE_EXTHOST_IPC_HOOK` in `src/vs/workbench/services/extensions/common/extensionHostEnv.ts`; the wire format is `rpcProtocol.ts` beside it), so a Rust parent needs none of Electron's message ports.
3. Build Wu, write the benchmark script, and record the first table: Wu, the reference build, and your GPUI window alone, with the host on Bun, and with the host on Node.
4. Build the screenshot diff and aim it at the hardest case first: a screen of editor text and interface labels drawn by GPUI against the same screen in the reference. Record how close glyph positions and weight get.
5. Write `port/ledger.md`: one row per upstream unit, listed from the tree rather than from memory (each `MainThread*Shape`, each folder under `src/vs/workbench/contrib`, each workbench part and platform service, each extension contribution point, each API test file, each smoke area in `test/smoke`, each place telemetry has to be removed), with a status and the evidence for it.

Then stop and report, because that is where I check whether the plan holds. The architecture you choose here is inherited by everything after it, so read the upstream code for the seam, the text buffer and the view model before deciding how the Rust side is shaped.

After that, take rows in the order that makes the app usable for real work soonest: text model and editor view; the workbench shell (layout, tabs, explorer, quick open, command palette, keybindings, settings, themes); language features; search; source control; terminal; debugging; tasks; the extensions view; then webviews, notebooks, chat, remote and settings sync. Change the order when you have a reason, and write the reason in the notes. Delete the TypeScript a row replaces once nothing you keep imports it.

## Keeping state

A ledger row is `todo`, `stub`, `ported` or `verified`, and `verified` names the command that passed, the benchmark numbers for anything on a hot path, and the clean screenshot diff for anything visible. A stub is fine as scaffolding as long as the ledger calls it a stub. Keep rows small enough to finish and verify in one session, and split the ones that are not. `port/notes.md` holds what the next session needs and cannot get from the code: decisions and their reasons, traps you hit, where to start.

Commit as you go on a `gpui` branch in the clone (this is me asking for it). Push nothing and create nothing on GitHub.

Two of my usual rules change for this job. Upstream VS Code is the mock for every view, so skip the A/B/C mock round and build to the reference. And leave the `migrate-to-rust` skill out: it is built around seed-parity runs, PGO stages and an infographic, none of which fit a GUI port.

Work through the ledger without checking in. Stop and ask only when one of the decisions above looks wrong, when something needs access or an install I have to approve, or when a row cannot reach parity and the ways out differ in what the product becomes. End each session with the rows that changed status and their evidence, the current benchmark table, and what is still a stub.

The job is finished when every row is verified, both telemetry checks pass, the performance bar holds, and `src/` holds only the extension host and what it imports.
