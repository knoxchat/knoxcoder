# Memory safety

RSCode is Rust, so memory safety is the default. It stops being the default in two places: `unsafe` blocks in the port's own code, and code the port links but does not own (GPUI, the OS frameworks, Oniguruma, SQLite, libghostty-vt through libghostty-rs, tree-sitter's C runtime and wasmtime through the `tree-sitter` crate). This file sets the rules for the first place, lists every file that has `unsafe` code, and names the checks that fail on a violation. [ARCHITECTURE.md](../ARCHITECTURE.md) has the map of the code.

## The rules

1. `unsafe` code is allowed for one purpose: a call across a boundary that Rust cannot check. That is FFI to the OS (libc, AppKit and WebKit through `objc2`, Win32 and COM through `windows`, GTK), and the process calls that Rust marks unsafe (`pre_exec`, `set_var`).
2. `unsafe` code is not allowed for speed, for a borrow the compiler rejects, or to silence the compiler: no unchecked indexing, no `transmute` between Rust types, no `static mut`, no `unsafe impl Send` or `Sync` for a port type.
3. `unsafe` code sits in the platform glue of `app` and `exthost`: the file named after the OS beside the portable module (ARCHITECTURE.md, "Platform glue per OS"), or one small function with `cfg` in the module that needs it. Of Knox's crates (`native/knox`) only `knox_util` has any, to ask Windows for a process and to let Ctrl-C through. The crates `config`, `diff`, `files`, `ghostty_vt`, `pixeldiff`, `search`, `storage`, `textmate` and `treesitter` have none.
4. Each `unsafe` block and each `unsafe impl` has a `// SAFETY:` comment on the line before it. The comment states the fact that makes the block sound: why each pointer is valid, who owns and frees the object, which thread runs the call, how long a buffer lives. It does not repeat what the call does.
5. The function around the block is safe to call. Its signature and its body make the `SAFETY` fact true for every caller. If that is not possible, the function is an `unsafe fn` and each caller states the fact.

## Add an unsafe block

1. Look for a safe API first: `std`, a safe method of `objc2` or `windows`, a helper that is already in the port.
2. Put the code in the OS file of the feature. If the feature has no OS file, add one beside the portable module.
3. Keep the block small: one call, or one group of calls that share one fact.
4. Write the `// SAFETY:` comment. If the fact needs more than two lines, the block does too much.
5. Check each value that comes from outside the process before the call: a pid, a length, a string from a file or from a terminal.
6. If the file is new to `unsafe` code, add a row to the [inventory](#inventory).
7. Add a test that runs the path on its OS.
8. Run the checks of [The checks](#the-checks).

## What a reviewer checks

- The `SAFETY` comment is true, and the code near the block shows it. A fact that depends on a distant caller is a defect.
- Ownership: an object from a Create or Copy function has exactly one release. A leak on purpose (`Box::into_raw` for a callback that lives as long as the app) says so.
- Threads: an API that needs the main thread takes a `MainThreadMarker` or runs in a GPUI main thread callback.
- Lifetimes across the call: a buffer, a block or an `OVERLAPPED` that the OS uses after the call returns must outlive that use.
- Input: a value from outside the process cannot select a wider effect. `kill` with pid 0 or -1 signals many processes.
- The diff adds no file to the inventory without a reason in the review.

## Inventory

Every file of `native/crates` and `native/knox` that has `unsafe` code, with what it calls and the facts its blocks rely on. The per-block fact is the `SAFETY` comment in the file. If this table and the code disagree on the set of files, `bun port/tools/ci/docs-check.ts` fails.

| File | Calls | Relies on |
|---|---|---|
| `app/src/accessibility_signals.rs` | MCI `mciSendStringW` | A NUL-terminated command alive for the call, no return buffer. |
| `app/src/app_icon.rs` | AppKit: the Dock icon | Main thread. |
| `app/src/cli.rs` | Win32 console: attach, handles, screen buffer | NUL-terminated strings and local structs that live for the call. |
| `app/src/clipboard.rs` | AppKit pasteboard name constants | The constants are set before `main`. |
| `app/src/diagnostics.rs` | libc `getloadavg`, `getifaddrs`; `GlobalMemoryStatusEx`, `GetAdaptersAddresses` | Fixed-size buffers. The interface list is read before `freeifaddrs`; the adapter list lies in a buffer of the size the first call asked for, read while it lives. |
| `app/src/dialog.rs` | The `NSView` behind a GPUI window handle | The view lives as long as the window. |
| `app/src/dialog/linux.rs` | GTK dialog destroy, an X display query | The dialog and the display are the port's own and are not used after. |
| `app/src/dialog/windows.rs` | `TaskDialogIndirect` | Strings and the button array outlive the modal call. |
| `app/src/file_dialog/macos.rs` | An Objective-C class for the format popup | The class declares NSObject as its superclass. |
| `app/src/file_dialog/windows.rs` | COM file dialogs | Main thread, where GPUI initialized COM. Shell strings are freed once. |
| `app/src/keyboard_layout/macos.rs` | Text Input Sources, `UCKeyTranslate` | The input source is released once. Layout data lives while its source does. |
| `app/src/keyboard_layout/windows.rs` | `GetKeyboardLayout`, `GetKeyboardLayoutNameW`, `MapVirtualKeyW`, `ToUnicode`, `VkKeyScanW` | Buffers of the length each call writes; the key state array lives for the call. |
| `app/src/launch.rs` | `AllowSetForegroundWindow` | A process id, no pointers. |
| `app/src/nls.rs` | `GetUserPreferredUILanguages` | The buffer has the length the first call asked for. |
| `app/src/main.rs` | `std::env::set_var` and `remove_var` at startup | No other thread reads the environment yet: `remove_var` runs before any thread starts, and at `set_var` only the `launch` thread exists, and it reads none. See [Known weak points](#known-weak-points). |
| `app/src/metered_connection.rs` | Network.framework path monitor; `INetworkCostManager` through COM | The monitor is never released. It copies the handler block. The cost manager and its event sink live on their own STA thread, which runs their message loop. |
| `app/src/policy/macos.rs` | CFPreferences, FSEvents | CF objects are released once. The callback box is leaked for the life of the app. |
| `app/src/policy/windows.rs` | `RegNotifyChangeKeyValue` on the policy keys | The keys and events stay open for the watcher thread, which lives as long as the app. |
| `app/src/power/macos.rs` | IOKit power, notifications, `notify_register_dispatch` | Copy-rule objects go into owning wrappers. Blocks are copied by the centers. |
| `app/src/power/windows.rs` | Power requests, idle and battery queries, the input desktop, `SystemParametersInfoW`, a hidden window for power and session events | The request and desktop handles are closed once. Each query writes a struct with its size set or one BOOL. The window and its thread live as long as the app. |
| `app/src/ps.rs` | Toolhelp process snapshot, `OpenProcess`, `NtQueryInformationProcess`, memory and CPU times | Each handle is closed once. Entry structs have their size set. The command line is read from a buffer of the length the first call asked for. |
| `app/src/recently_opened.rs` | AppKit: clear the recent documents | Main thread. A nil sender, which the action ignores. |
| `app/src/shell_env.rs` | `pre_exec` with `setsid` | Only async-signal-safe calls between fork and exec. |
| `app/src/portable.rs` | `std::env::set_var` / `remove_var` in `configure` | Called from main before `launch::listen` starts the launch thread: no other thread exists yet. |
| `app/src/system_wide_keybindings/macos.rs` | Carbon hot keys | The sender box is leaked for the life of the app. A hot key is unregistered once. |
| `app/src/system_wide_keybindings/windows.rs` | `RegisterHotKey` on a message-only window | The app makes one `HotKeys` for all its workbench windows, a message-only window on the main thread; dropping a `HotKeys` unregisters its hot keys and destroys its window once. A hot key is unregistered once. |
| `app/src/terminal/profiles.rs` | `getpwuid_r` | The buffer belongs to the caller, so the call is safe on any thread. |
| `app/src/terminal/pty.rs` | `openpty`, termios, `ioctl`, `poll`, `waitid`, `kill`, `proc_pidinfo`, `pre_exec` | The nonblocking master and cancellation pipe stay open in each worker while it polls. The waiter uses `WNOWAIT` and disables signals under the same lock as `kill` before reaping the child. Kernel structs are valid when zeroed. Only async-signal-safe calls between fork and exec. |
| `app/src/terminal/pty/conpty.rs` | ConPTY, pipes, `CreateProcessW` | Each handle is closed once. The attribute list outlives the process start. Disposal transfers the console to a guard even if a worker fails to start. |
| `app/src/touch_bar.rs` | `-[NSObject removeObserver:forKeyPath:]` and `removeObserver:forKeyPath:context:` replaced at run time, Objective-C exceptions caught | The replacements have the signatures of the originals, which are stored before the replacements are installed, and call them with the caller's arguments. Only an `NSRangeException` of a `_NSTouchBarFinderObservation` observer is caught; every other exception is thrown again. |
| `app/src/update.rs` | `NSProcessInfo` activity token | The token is the one `beginActivity` returned. |
| `app/src/update/install.rs` | libc `access`, `kill` with signal 0 | A NUL-terminated path. Signal 0 only tests for the process. |
| `app/src/webview/linux.rs` | WebKitGTK and GTK through `ffi`, synthesized GDK events, Xlib on GDK's display, XCB on GPUI's connection | GTK calls on the GTK thread. Boxed callback data is taken back once. Xlib errors are trapped by GDK. GPUI's XCB connection is borrowed, not closed. |
| `app/src/webview/linux/pump.rs` | GLib's poll fds (`g_main_context_prepare`/`query`/`check`), an eventfd and `poll(2)` on the pump's doorbell thread | GLib's prepare, query and check with the default context acquired; the check keeps GDK's Wayland source from holding its announced display read past the call. The doorbell's thread only polls descriptor numbers and never closes them; a descriptor closed meanwhile reads as ready (`POLLNVAL`), which rings once. |
| `app/src/webview/macos.rs` | WKWebView, its scheme and message handlers, three Objective-C classes, a method swizzle, a WKWebView attached as a GPUI `NativeView` | Main thread. WebKit retains the handlers. A scheme task is answered only before WebKit stops it. The swizzled method keeps the original signature. An attached view is in no other hierarchy, and GPUI alone sets its frame, hidden state and superview. |
| `app/src/webview/windows.rs` | WebView2 through COM, child windows | The controller and its window are used on their thread while the webview lives. |
| `app/src/win32.rs` | Window style and z-order of an `HWND` | The window is alive. |
| `app/src/windows_identity.rs` | `SetCurrentProcessExplicitAppUserModelID`, `CreateMutexW` | NUL-terminated strings that live for the call. The mutex stays open until the process ends. |
| `app/src/workbench/accessibility.rs` | Two `NSApplication` accessibility methods replaced at run time | The replacements have the signatures of the originals and call them for other attributes. |
| `app/src/workbench/dialogs.rs` | libc `uname` | The call writes only into the zeroed struct it is given; the strings are read from it without `unsafe`. |
| `app/src/workbench/external_terminal/windows.rs` | `CreateProcessW`, process wait and exit query in the Windows test | The writable command line and terminated UTF-16 buffers live through creation. Each returned handle has one owner. The test holds its process handle through both calls. |
| `app/src/workbench/menubar.rs` | `NSMenuItem` with a selector | The selectors are ones AppKit answers. Main thread. |
| `app/src/workbench/process_explorer.rs` | libc `kill`, `sysconf` | The pid is a row of the process list. |
| `app/src/workbench/terminal_quick_fix.rs` | libc `kill` | The pid is a field of digits from `lsof`, never 0 or negative (`capture_pid`). |
| `exthost/src/job.rs` | Windows job creation, limits and process assignment. Tests query the console and wait for a process. | Each unnamed job has a single non-inheritable owned handle. The limit buffer and both handles stay live through their calls. |
| `exthost/src/lib.rs` | libc `kill`: SIGTERM to a host process past its grace time | The reaper holds the child mutex from the live-status check through the signal, excluding concurrent waits and PID reuse. |
| `exthost/src/main_thread_secret_state/windows.rs` | Credential Manager, `CryptUnprotectData` | Credentials that the system allocates are freed once with `CredFree`, the decrypted buffer once with `LocalFree`. |
| `exthost/src/pipe.rs` | Named pipes with overlapped I/O | A buffer and its `OVERLAPPED` outlive the operation: the function returns only after the operation ends. |
| `exthost/src/request/gssapi.rs` | MIT Kerberos's GSS-API through `dlopen` | The library is never unloaded. The signatures are those of gssapi.h. The name, the context and the token are released once. |
| `exthost/src/request/macos.rs` | NSURLSession, CFNetwork proxies and PAC, GSS | Copy-rule objects are released once. The PAC callback writes into a slot that outlives its run loop. |
| `exthost/src/request/windows.rs` | WinHTTP proxy settings, SSPI | Strings that WinHTTP allocates are freed once, and so are the credential, the context and the token of SSPI. |
| `exthost/src/exit_tests.rs` | libc `kill`: whether a test's process is alive, and ending its own `sleep` | Signal 0 only checks that a pid exists; the test signals only the processes it started. |
| `knox_util/src/console.rs` | `SetConsoleCtrlHandler` without a handler | It takes no pointer and only clears a flag of the process. |
| `knox_util/src/lock.rs` | Win32: whether a process is alive | The handle is checked before use and closed once. |

## The checks

Each check fails on a violation. "Shown red" names the planted violation that proved it.

| Rule | Check | Runs | Shown red |
|---|---|---|---|
| No `unsafe` in the nine pure crates | `#![forbid(unsafe_code)]` at each crate root | Every build | An `unsafe` block added to `diff/src/lib.rs` stops the build. |
| An unsafe operation in an `unsafe fn` needs its own block | `unsafe_op_in_unsafe_fn = "deny"` in `native/Cargo.toml` | Every build | A raw pointer read without a block in an `unsafe fn` of `exthost` stops the build. |
| Each block has a `SAFETY` comment | `clippy::undocumented_unsafe_blocks = "deny"` in `native/Cargo.toml` | `cargo clippy --workspace --all-targets --locked -- -D warnings`, in the Clippy job of `.github/workflows/rust-ci.yml` | A block without a comment in `exthost/src/utc.rs` fails clippy. |
| `unsafe` only in the listed files | `bun port/tools/ci/docs-check.ts` | Seconds, anywhere, and in the Repository job of `.github/workflows/rust-ci.yml` | A file with `unsafe` that is not in the inventory fails the check. |
| No known vulnerable dependency | `cargo deny --locked check advisories` with `native/deny.toml` | Seconds, needs the advisory database. In the Repository job of `.github/workflows/rust-ci.yml` | The first run on the lock file failed on four advisories. |

Notes on the checks:

- Clippy sees only the code of the OS it builds for, so the gate is one run per OS. `native/Cargo.toml` turns the other clippy lints off except a few that catch leftovers (`dbg!`, `todo!`, a lock held across `.await`, an `allow` without a reason), and `-D warnings` fails the run on any rustc warning. All three run from a laptop through the Studio:
  - macOS: `port/tools/infra/studio 'cd native && cargo gc clippy --workspace --all-targets --locked -- -D warnings'`
  - Windows: `port/tools/build/windows-build 'cargo xwin clippy --workspace --all-targets --target x86_64-pc-windows-msvc --locked -- -D warnings'`
  - Linux: `port/tools/build/linux-build 'cd native && rustup component add clippy && cargo gc clippy --workspace --all-targets --locked -- -D warnings'`. The image of `port/tools/linux/Dockerfile` has no clippy, so each run adds it.
- An ignored advisory in `native/deny.toml` has a reason. If the reason no longer holds, remove the entry.
- `.github/workflows/rust-ci.yml` runs clippy in a job of its own on Linux x64, so a missing SAFETY comment there fails the run. For the code of macOS and Windows the commands of this list are the gate.

## What the checks do not prove

- A `SAFETY` comment is a claim. The lint proves that the comment exists, not that it is true. The reviewer does that.
- FFI code cannot run under Miri. Miri on the pure crates was tried and dropped: those crates have no `unsafe` code, and one test binary of `diff` did not finish in 17 minutes.
- AddressSanitizer on the test suites of `storage`, `textmate` and `treesitter` (the crates over C libraries) is not set up. It needs a nightly toolchain and a C build with the sanitizer.
- The lints do not reach dependencies. GPUI, `native/vendor` and the C libraries are trusted as they are.
- Grammars run as wasm inside wasmtime's sandbox, so a faulty grammar cannot write outside its store's memory. tree-sitter's C runtime, which drives them and builds the trees, and wasmtime's compiler and C API are trusted as they are.

## Known weak points

- `app/src/main.rs::apply_shell_env` and `use_shared_memory_webview_frames` call `set_var` while the `launch` thread already runs. The thread reads no environment variable, so there is no race today. The fact is fragile: a later change to `app/src/launch.rs::listen` can break it without a compile error.
- `app/src/workbench/accessibility.rs` sends `boolValue` to the value an accessibility client sets. A client that sends an object without that method stops the app with an exception.
- `app/src/touch_bar.rs` catches the `NSRangeException` KVO raises when a Touch Bar finder observation removes an observation the view does not hold. It relies on KVO raising that exception before it changes any observation and after it releases its registration lock, which Apple does not document. Protective libraries for iOS (XXShield, JJException) wrap the same method the same way, and the Touch Bar Macs of rscode#337 ran on after the catch.
