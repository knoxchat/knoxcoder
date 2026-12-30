# Terminal

The integrated terminal is a shell behind a pty, a VT screen that parses its output, the shell integration read from that output, and the view that draws the screen. This file goes one level under [ARCHITECTURE.md](../ARCHITECTURE.md), "Terminal, webviews, updates". The code is `app/src/terminal.rs`, the folder `app/src/terminal`, the crate `ghostty_vt`, and the `terminal_*.rs` files of `app/src/workbench`. Upstream is `src/vs/workbench/contrib/terminal`, `src/vs/workbench/contrib/terminalContrib` and `src/vs/platform/terminal`.

## What is where

- `app/src/terminal.rs::TerminalInstance`: one terminal, upstream's `terminalInstance.ts`. It owns the pty, the screen (`term`), the shell integration state, the finished commands and the titles. It does not import the workbench: a test builds one and feeds it bytes.
- `app/src/terminal/pty.rs::Pty`: the shell process, node-pty's `spawn` in Rust. The Windows side is `app/src/terminal/pty/conpty.rs`.
- `ghostty_vt/src/lib.rs::Term`: the screen, in the place of xterm.js. `ghostty_vt/src/selection.rs` is the selection on it.
- `app/src/terminal/shell_integration.rs::ShellIntegration`: the OSC scanner and the command state machine, upstream's `shellIntegrationAddon.ts` and `commandDetectionCapability.ts`. `app/src/terminal/prompt_input.rs` is `promptInputModel.ts`, and `app/src/terminal/injection.rs` decides how a shell loads the scripts.
- The other files of `app/src/terminal` port upstream files or an xterm.js addon, named in their `//!` header (`fixed_dims.rs` has none): keys, mouse reports, links, search, serialize, history, profiles, quick fixes, completions, OSC 99.
- `app/src/workbench/terminal_view.rs::TerminalView`: the terminals of a window, their groups, the tabs. It is a field of the `Workbench`, not a GPUI entity. `app/src/workbench/terminal_view/grid.rs::paint` draws one terminal.
- `app/src/workbench/terminal_host.rs`: the extension API, upstream's `mainThreadTerminalService.ts` and `mainThreadTerminalShellIntegration.ts`.
- `app/src/workbench/terminal_editor.rs`: terminals in the editor area, and the save and revive of terminals across a restart.

## The backend today

The VT parser and screen model is libghostty-vt 1.0.2, through the safe bindings of libghostty-rs. The move from `alacritty_terminal` has landed: no crate of the workspace depends on `alacritty_terminal`. The reasons, the fork, its three `build.rs` changes and the measured throughput are in `port/notes.md`, "Milestone 15: integrated terminal".

`ghostty_vt` forbids `unsafe` and is the only crate that depends on `libghostty-vt`. The rest of the port sees `Term` and its plain types.

- `Term` keeps the shapes the port used with alacritty: `ghostty_vt/src/lib.rs::Line` 0 is the first line of the active area, and a negative line is in the scrollback. `app/src/terminal/shell_integration.rs::BufferPoint` counts from the first scrollback line instead, so a command's lines stay valid while output scrolls. Convert with `history_size`, as `app/src/terminal.rs::buffer_cursor` does.
- Ghostty prunes scrollback by whole pages, so it holds more rows than `terminal.integrated.scrollback` allows. `ghostty_vt/src/lib.rs::history_size` and `hidden_rows` hide the extra rows. Code that reads the scrollback size from the raw terminal sees lines xterm.js would have dropped.
- The parser answers queries through effect callbacks (`ghostty_vt/src/lib.rs::Handler`), and the answers wait in `ghostty_vt/src/lib.rs::Effects` until `take_effects`. The replies to `CSI c`, `CSI > c` and `CSI > q` are set to xterm.js's, the ones VS Code's terminal gives.
- A callback runs inside Zig. A panic there unwinds into foreign code, so a callback that can fail keeps the old value (`on_title_changed`).
- Selection follows alacritty 0.25's rules, which the port's selection tests were written against. Its anchors are tracked grid references, so a selection moves with scrolled output as xterm.js's does.

**Invariant:** keys and mouse reports are encoded by `app/src/terminal/keys.rs` and `app/src/terminal/mouse.rs` with xterm.js's encodings. libghostty-vt's key encoder is not used.

## The pty and its threads

Upstream runs every pty in a separate pty host process (`ptyService.ts`). The port spawns the shell from the app process, so a terminal does not survive the window (see "Restart" below).

`app/src/terminal/pty.rs::spawn` starts three threads per terminal. `pty-read` sends `PtyEvent::Data` in chunks of up to 64 KiB. After the shell exits, `pty-wait` gives the reader 200 ms on Unix or one second on Windows to finish. If backpressure paused the reader during that interval, `app/src/terminal/flow_control.rs::drain` gives it one fresh interval on resume. This lets the reader deliver the tail and limits how long a descendant holding the PTY open can delay exit. The waiter closes the stream to further data before sending `PtyEvent::Exit`.

`app/src/workbench/terminal_view.rs::pump_terminal_events` is the one reader of that channel. It delivers the first packet immediately and `app/src/workbench/terminal_view/pty_turn.rs::ready` takes already queued packets up to 32 events or 64 KiB per turn. UTF-8 decoding, parsing, shell integration and extension-host calls all run on the foreground thread, so the iterator also checks a 2 ms budget between packets. A single packet can take longer. If more output is ready, `yield_once` requeues the task so pending input and drawing get a turn. An idle terminal waits on its channel, not a timer.

- `app/src/terminal/flow_control.rs::write` queues input for `pty-write` in arrival order. The worker wakes on the first key. Waiting for the child to read a paste or a parser reply on the foreground thread would prevent the pump from acknowledging the output that the child must finish writing first. Automatic replies, including OSC 52 and OSC 99 responses, share a budget of 4 MiB per session including the write in progress and counting at least 64 bytes per packet. A reply that would exceed it is dropped whole. Resize remains a direct call.
- Both readers use `app/src/terminal/flow_control.rs::FlowControl` to bound the queue. Above 100,000 outstanding bytes the reader waits until fewer than 5,000 remain. `app/src/workbench/terminal_view.rs::terminal_events` acknowledges each parsed packet. The pump checks that its session still owns the terminal ID after reuse or reload. Dropping either `app/src/terminal.rs::PtyReceiver` or the PTY wakes a paused reader. Closing the session cancellation pipe also wakes idle or blocked Unix I/O workers even if the child ignores SIGHUP.
- A chunk can end inside a UTF-8 character. `app/src/terminal.rs::decode` keeps the cut bytes for the next chunk. Feed the pty's bytes through `process`, never straight to `Term::advance`.
- Dropping a Unix PTY sends SIGHUP to the shell. `app/src/terminal/pty.rs::kill` shares a lock with the waiter, which disables signals before reaping the child. Never hold that lock across a blocking wait.
- The foreground process name and the cwd are polled every 200 ms for all terminals (`app/src/workbench/terminal_view.rs::start_title_poll`, `app/src/terminal.rs::refresh_process`). On macOS they are three syscalls per terminal on the main thread (`tcgetpgrp` and two `proc_pidinfo`), on Linux `tcgetpgrp` and two reads of `/proc`. Keep anything slower out of that poll.

**Trap:** `pump_terminal_events` returns at once under `cfg!(test)`, because the `pty-read` thread would wake the task off the test scheduler's thread and abort the run. In a workbench test no shell output arrives by itself: the test calls `app/src/workbench/terminal_view.rs::terminal_data` with the bytes. The tests of `app/src/terminal/tests.rs` read the receiver themselves and acknowledge each parsed chunk.

## From bytes to a frame

`app/src/workbench/terminal_view.rs::apply_terminal_data` handles each packet, from `terminal_events` for a pty or `terminal_data` for an extension pseudoterminal. It calls `app/src/terminal.rs::process`, then acts on what the chunk raised: the clipboard (OSC 52), auto replies, task output, history, the events for the extension host, quick fixes, OSC 99 notifications. The pty path shares the theme colors, auto-reply settings and redraw notification across a turn, not the packet-specific side effects.

`process` returns `app/src/terminal.rs::Processed`: the chunk's text and its shell integration events in stream order. Output fed to `process` without `apply_terminal_data` still updates the instance's commands, but is invisible to tasks, to `onDidWriteTerminalData`, to the command history and to the extension host's shell integration events.

`app/src/terminal.rs::feed` sets the theme's colors and the cell size on the `Term` before each parse. The parser answers OSC 4, 10, 11 and 12 and `CSI 14 t` while it parses, so the values must be there first.

There is no cell buffer between the screen and the frame. `app/src/workbench/terminal_view/grid.rs::paint` reads the visible rows with `ghostty_vt/src/lib.rs::viewport_rows` each frame and paints each cell's background, find match, selection, underline and strikethrough, then each row's text, the link underlines and the cursor. A focused block cursor is its cell's background.

**Invariant:** `app/src/workbench/terminal_view/grid.rs::paint` reads the screen through one `viewport_rows` call, which reads each row's raw cells in one call. `ghostty_vt/src/lib.rs::row` and `cell` resolve a grid reference per cell and are for the code outside `paint`: links, search, serialize, the command line, the sticky scroll overlay. The numbers are in `port/notes.md`.

The budget: one echoed key and the draw, over a full scrollback, under 16 ms at p95 (`app/src/workbench/scroll_frame_time.rs::terminal_typing_frame_time`).

## Shell integration

`app/src/workbench/terminal_host.rs::prepare_terminal_launch` gives each launch a nonce and changes its arguments and environment so that bash, zsh, fish or pwsh loads upstream's own scripts from `src/vs/workbench/contrib/terminal/common/scripts` under the workbench's `app_root` (`app/src/terminal/injection.rs::injection`, upstream's `terminalEnvironment.ts`). For zsh the four zsh scripts are copied as dotfiles into a `ZDOTDIR` under the temp folder. A task terminal (`is_feature_terminal`) and a disabled `terminal.integrated.shellIntegration.enabled` get no injection.

The sequences are read before the parser, not by it. `app/src/terminal/shell_integration.rs::scan` finds every OSC sequence in a chunk, and `process` feeds the screen up to the end of each one before it handles it. So the cursor is where the shell printed the mark, and the text between C and D is the command's output.

- The whole chunk still goes to the screen, sequences included. OSC 633, 133, 1337, 7, 99 and 52 are acted on from the scanner's result, never from a libghostty-vt callback.
- A sequence can be cut by the end of a chunk. The scanner keeps its state between chunks, so one `ShellIntegration` belongs to one instance for its whole life.
- A command line is trusted only when its E sequence carries the launch's nonce (`is_trusted`). Any program can print OSC 633. Rerun Command asks before it runs an untrusted line. Keep that check when a new feature runs a recorded command.
- Without an E sequence the command line is read from the screen between B and the cursor, with low or medium confidence, as `extractCommandLine` does.

## The extension host side

The `exthost` crate holds no terminal logic, only the proxy ids of the terminal actors and the activation events of the `terminal` and `terminalQuickFixes` contributions (`exthost/src/activation_events.rs`). The calls of `MainThreadTerminalService` and `MainThreadTerminalShellIntegration` are forwarded to the main thread ([extension-host.md](extension-host.md), "Host calls the port answers") and answered by `app/src/workbench/terminal_host.rs::handle_terminal_request`.

- State goes to the host as a diff. `app/src/workbench/terminal_host.rs::Reported` holds what the host last heard of each terminal, and `sync_terminals_to_host` sends only what changed. Call it after a change to a title, a size, a selection or the active terminal instead of sending the event yourself.
- An extension `Pseudoterminal` is an instance with `extension_pty` and no `Pty`. Its output arrives as `$sendProcessData` and enters `terminal_data` like a shell's. Its input leaves through the `process_input` callback that `connect_terminal_to_host` sets. Code that writes to `pty` directly skips these terminals: write through `app/src/terminal.rs::input` or `send_text`.
- The instance id is the id the host knows. A detached terminal (`app/src/workbench/terminal_view.rs::create_detached`, used by the test results output) counts down from `u32::MAX`, is in no group and is never reported to the host.
- `$acceptTerminalClosed` sends a missing exit code as `undefined`, not `null`: the API tests compare with `undefined` (`exthost/src/rpc.rs::undefined`).

## Restart

On quit and on a window reload the buffers of the persistent terminals are written as escape sequences that redraw them (`app/src/terminal/serialize.rs`, the serialize addon's format) and the layout of the groups beside them. On start `app/src/workbench/terminal_editor.rs::revive_terminals` starts new shells and replays the stored text onto each terminal's screen. The processes are new: only the screen content comes back, where upstream's pty host can reconnect to a live process after a window reload.

## Check a change

- The screen: `port/tools/checks/cargo-test -p ghostty_vt the_viewport_rows_match_the_rows_read_one_cell_at_a_time`, or the whole crate with `port/tools/checks/cargo-test -p ghostty_vt`.
- The instance, the pty and the models: `port/tools/checks/cargo-test terminal::`. One test of the pty: `port/tools/checks/cargo-test a_shell_runs_in_a_pty_and_its_output_reaches_the_screen`.
- Shell integration: `port/tools/checks/cargo-test shell_integration::`, `port/tools/checks/cargo-test prompt_input::`, `port/tools/checks/cargo-test injection::`.
- The view and the editor terminals: `port/tools/checks/cargo-test terminal_view::`, `port/tools/checks/cargo-test terminal_editor::`.
- The extension API has no Rust test of its events. Run upstream's suites: `MOCHA_GREP='vscode API - terminal' port/tools/extensions/api-tests` and `MOCHA_GREP='vscode API - Terminal.shellIntegration' port/tools/extensions/api-tests`.
- The typing budget: `cargo gc test --release -p app -- --ignored terminal_typing_frame_time --nocapture`, on a quiet machine ([performance.md](performance.md)).
- After a change to `app/src/terminal/pty.rs` or `app/src/terminal/pty/conpty.rs`: `cargo gc clippy --workspace --all-targets --locked -- -D warnings` and the inventory row in [memory-safety.md](memory-safety.md).
