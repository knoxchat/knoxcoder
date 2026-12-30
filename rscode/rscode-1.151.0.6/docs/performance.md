# Performance

"Fast" is a property the project checks, not a hope. This file has the budgets the port holds today, the rules that keep hot paths fast, how to measure, and the gates that fail on a regression. [ARCHITECTURE.md](../ARCHITECTURE.md) has the map of the code.

The goal: the fastest code editor there is, with every feature of VS Code 1.151.0. Fastest means ahead on every benchmark we can run (startup, input latency, frame time, scroll, open a large file, search, terminal throughput, quit) and the lowest memory (RSS, peak footprint, footprint at idle), against Zed and against every smaller native editor we can measure. A feature is never cut to win a number: the port stays 1:1, and the work goes into making the feature cheap.

The release benchmark compares RSCode with VS Code, Zed, Winc and Wu. VS Code 1.148.0 is the floor: the port must not be worse on a budget, and one budget is ([idle CPU](#whole-app-measured-from-outside)). Zed is the bar for a native editor: the port must be ahead of it, and level is a gap. RSS at 90 s may be up to 1.2 times Zed's, for the extension host process Zed does not have ([Zed](#zed)).

## Budgets

### Whole app, measured from outside

`port/tools/perf/bench` starts the packaged release app on the VS Code checkout (21,627 files) and measures from outside the process. The budgets are the medians of `port/results/project/benchmark.md`, kept in `port/budgets.json` with a noise margin per metric.

| Metric | Budget | Margin | VS Code 1.150.0 |
|---|---|---|---|
| Window with the folder (`window_s`) | 0.66 s | 30% | 1.10 s |
| Ready, CPU settled (`ready_s`) | 2.89 s | 30% | 12.57 s |
| CPU time until ready (`cpu_s`) | 2.42 s | 25% | 9.99 s |
| Idle CPU, 60 to 90 s after launch (`idle_pct`) | 0.5% of a core | 50% | 0.3% |
| Quit (`quit_s`) | 0.13 s | 50% | 0.98 s |
| Peak footprint, all processes (`peak_footprint_mib`) | 228 MiB | 10% | 1153 MiB |
| Peak RSS, all processes (`peak_rss_mib`) | 343 MiB | 10% | 1956 MiB |
| Sum of each process's peak footprint (`process_peaks_footprint_mib`) | 370 MiB | 10% | 1506 MiB |
| Sum of each process's peak RSS (`process_peaks_rss_mib`) | 701 MiB | 10% | 2501 MiB |
| Footprint at 90 s (`footprint_mib`) | 207 MiB | 10% | 747 MiB |
| RSS at 90 s (`rss_mib`) | 326 MiB | 10% | 1375 MiB |
| Of that, the extension host (`exthost_mib`) | 78 MiB | 10% | 113 MiB |

The margins come from the spread of the samples in `port/results/project/benchmark.md`. Times vary with the load of the machine, memory does not. The time budgets come from the run against VS Code 1.148.0 (7f83fce8753, a load of 22 to 62, in the git history of `port/results/project/benchmark.md`), so a quiet machine has room under them; its times stay, as the later runs at a load of 7 to 24 gave no lower result. The memory budgets are the highest median of the four runs of the same code on 2026-12-11 (`port/results/project/benchmark.md` and `port/notes.md` "Zed gate, peak memory"): the medians moved between runs by more than the 10% margin (peak footprint 199 to 228 MiB, footprint at 90 s 176 to 207, RSS at 90 s 270 to 326, bimodal by about 130 MiB within a run), so the lowest median as the budget would fail the others. `cpu_s` now also counts the processes that exited before ready (rscode#1661), and its budget comes from runs that did not, so it is stricter than it reads until rscode#1663 measures it again.

### Frame times, measured inside tests

| Budget | Gate | Check |
|---|---|---|
| Typing in a 50,000-line TypeScript file | Under 16 ms per edit at p95 | `app/src/syntax.rs::typing_latency_on_a_large_file` |
| Comment and trim whitespace on that file | Under 16 ms | the same test |
| The same with VS Code's tree-sitter grammar | Under 16 ms of main thread per edit at p95; the background's parse and chunks reported apart | `app/src/syntax.rs::typing_latency_on_a_large_file_with_tree_sitter` |
| Scroll frame: Explorer (flat and with 80 expanded folders of 150 files each), editor (plain, with extension decorations on every line, and tokenized by tree-sitter), Extensions, Settings (whole tree and search results for `editor`), Source Control (750 changes), the focused Explorer beside Source Control, Problems (3000 markers), the editor with its file focused in an expanded Explorer, a notebook of 200 cells, the editor beside 8 notebook tabs | Under 8 ms at the median, p95, and p99 | `app/src/workbench/scroll_frame_time.rs` |
| A change inside one part draws only that part | Render counts | `app/src/workbench/part_view/tests.rs` |

16 ms is one frame at 60 Hz. 8 ms is one frame at 120 Hz. The gate values are constants in the tests, so the test is the one place to change them.

The scroll gate measures 600 wheel events and draws per case, checks that the viewport moved, and reports the median, p95, p99, and maximum.

### No budget yet

Terminal throughput, time to open a large file and search time have no number and no gate. A budget for one of them starts with a measurement in `port/notes.md`.

### Zed

Zed is installed on the Studio (`/Applications/Zed.app`), and `port/tools/perf/bench` runs it with its own arguments through `port/tools/perf/bench-zed`. The first run, with the numbers, the definitions for Zed and the command, is in `port/notes.md` ("Benchmarks", Zed comparison). The latest run (`port/notes.md`, "Zed gate, peak memory") is ahead of Zed or within the margin on every metric but RSS at 90 s (326 against 271 MiB): the extension host is a second process (bun, about 135 MiB RSS) that Zed does not have. Artur, 2026-12-11: `against.zed.rss_mib` is 1.2 for that process, so RSS at 90 s may be up to 1.2 times Zed's. The run of 2026-12-11 with Zed 1.32.0 (`port/results/project/benchmark.md`) is ahead on every metric but RSS at 90 s (270 against 143 MiB at the medians), which is bimodal in both apps (RSCode 128 to 320, Zed 141 to 270), so its medians fall on either side.

`bun port/tools/perf/bench-check.ts <run.tsv> rscode zed` fails where the port is behind Zed in one run. It subtracts the two apps round by round, because the apps of one round share the machine's load, and takes the exact 95% interval of the median difference: `AHEAD` or `BEHIND` when the whole interval is on one side of 0, `UNCLEAR` when the run cannot tell. `UNCLEAR` is no win: run more rounds before a claim. The interval needs 6 rounds of each app. The `against` object of `port/budgets.json` holds a ratio per reference and metric for a difference that is a decision. Frame times need a second method, because the headless tests of the port do not run Zed: the same scroll input in both windows and a sample of the main thread of each.

### Run the release comparison

On the macOS benchmark machine, install the five packaged apps in `/Applications` and run the following command from the repository root. To measure a build elsewhere, set `RSCODE`, `VSCODE`, `ZED`, `WINC` or `WU` to its window-owning executable inside the app bundle. The native editor releases are available from [Zed](https://github.com/zed-industries/zed/releases), [Winc](https://github.com/DEEIX-AI/Winc/releases) and [Wu](https://github.com/dstrml/wu/releases).

```sh
FOLDER="$(cd upstream && pwd)" port/tools/perf/bench > run.tsv
```

The runner opens the same folder in each editor, warms up each profile once, then runs 20 measured rounds, each with the five editors in a random order. Record the app versions with the samples. In the release table, use a dash for the extension host footprint in Zed, Winc and Wu. The sampler identifies only the VS Code and RSCode extension hosts. `extension_s` is launch to the first answer the test extension `port/fixtures/extensions/bench-first-call` gets from the main thread, in a second launch of each round, so the extension does not count in the other metrics. Its row has no samples for Zed, Winc and Wu.

### Run it on Linux

A change to file watching or to startup on Linux runs `port/tools/perf/bench` on a large folder, before and after, with VS Code in the same run. The command makes the folder with `port/tools/perf/large-tree` and gets both apps inside the container, because each `port/tools/build/linux-build` starts a new one. `--read-only` keeps the downloaded apps from writing to the checkout and the build volumes, which later builds and packages use. To measure a build of a branch, name the binary of its unpacked `port/tools/linux/package-linux` archive in `APPS` instead of the release's.

```sh
port/tools/build/linux-build --read-only '
set -euo pipefail
apt-get update -qq && apt-get install -y -qq --no-install-recommends libnss3 >&2
curl -fsSL https://update.code.visualstudio.com/1.151.0/linux-arm64/stable | tar xz -C /tmp
curl -fsSL https://github.com/rokartur/rscode/releases/download/v1.151.0.5/RSCode-1.151.0.5-linux-arm64.tar.gz | tar xz -C /tmp
port/tools/perf/large-tree /tmp/tree 84201 800000
export FOLDER=/tmp/tree SETTINGS="{\"chat.disableAIFeatures\":true}"
export APPS="rscode=/tmp/RSCode-linux-arm64/rscode;vscode=/tmp/VSCode-linux-arm64/code --no-sandbox --disable-dev-shm-usage --disable-extension GitHub.copilot-chat"
port/tools/perf/bench' > run.tsv
```

- VS Code needs `libnss3`, which the image does not have, and the two Chromium flags, because the container runs as root with 64 MiB of `/dev/shm`.
- `watches` is the inotify watches the app holds at the end of a run and `max_user_watches` the kernel's limit. Every process of one user shares the limit, those of other containers too. With fewer watches than folders an app hit the limit or was still adding them: raise `IDLE_FROM` or wait for a quieter machine before you compare.
- Without counts, `port/tools/perf/large-tree` makes the tree of rscode#848: 225,157 folders and 2.2 million files. It needs a limit above twice its folders (`fs.inotify.max_user_watches`), which a container cannot raise.
- The budgets above are macOS's and Linux has none. `bun port/tools/perf/bench-check.ts run.tsv rscode vscode` compares the two apps of a Linux run by their paired rounds.

## Rules for hot paths

A hot path is code that runs for each frame, each key or each scroll event: `render` functions, `app/src/workbench/keyboard.rs::key_context`, list rows, the editor's lines in view, tokenization.

1. No I/O on the main thread in a hot path. No file read, no `stat`, no process start, no lock that another thread holds across I/O. Do the work on the background executor or a thread, and bring the result back with `cx.spawn`.
2. Work in proportion to what is in view, not to what exists. A list lays out the rows in view. The editor shapes the lines in view. The minimap and the overview ruler read their own viewport.
3. Compute once where the state changes, not each time it is read. A regex is compiled once. A value derived from settings is kept until the settings change. A folder listing is kept until its modification time changes (`app/src/explorer.rs::FileTree`).
4. Notify the smallest view. `cx.notify()` on the `Workbench` draws every part. A scroll, a cursor blink or a late answer for one editor notifies its part view (`app/src/workbench/part_view.rs::notify_editor_view`). An extension's TextEditor call (setSelections, setDecorations, applyEdits, insertSnippet, setOptions) notifies the parts that show the editor, as a key does (`app/src/workbench/part_view.rs::notify_active_editor_parts`). Notify only after a real change. A view also draws again when something it read while drawing changes: a scroll offset read in a render ties the view to every scroll of that list, so `key_context` leaves the focused list's `listScrollAtBoundary` to `app/src/workbench/keyboard.rs::keybinding_context`. A view drawn with `window.defer_draw` (a webview's surface) does not widen a redraw: the vendored GPUI copies a deferred draw beside the views it builds again unless a view the draw holds is dirty (`native/vendor/gpui-fast/crates/gpui/src/fast/splice.rs::deferred_beside_gaps_changed`).
5. No allocation storm per frame. Do not build a `Vec` or a `String` per row or per token for data that did not change. Keep it with the state.
6. Tokenize and parse in slices. Long work on a document yields, runs in the background, or uses the cheap path upstream uses.
7. Measure before and after. A change to a hot path comes with the numbers of its gate from before and after the change, from the same machine in the same hour.

Each rule has a regression behind it. `port/notes.md` ("Benchmarks", "Scheduling differences") has the cases: 14 regexes compiled per row made a settings scroll frame take 37 ms. A folder read on each `key_context` call made an Explorer frame take 36 ms where 13 ms was possible. A notify of the `Workbench` for an inlay hint answer drew every part on 78 of 87 scroll frames.

## Tokenization

Tokenization is the hot path a large file makes heavy. TextMate tokenizes the lines in view on the frame and the rest in 1 ms slices between frames (`Tokenization::tokenize_in_background`). Tree-sitter parses and tokenizes on the background executor, one step at a time, the chunk in view first ([tree-sitter.md](tree-sitter.md), "In the app"); the main thread only takes each result into the offset store and reads changed lines into the per-line view in the same 1 ms slices. A frame pairs brackets over the lines in view and at most `BRACKET_TOKENIZE_LINES` more.

### Tokenization benchmark

`cd native && cargo gc bench -p treesitter --bench tokenization -- '<group>'` (`native/crates/treesitter/benches/tokenization.rs`, Criterion with gpui-fast's `bench_metrics`) drives both engines through the crates as the app does, on the 52,193-line TypeScript file of the typing gate with VS Code's TextMate and tree-sitter grammars and Dark Modern. `TOKENIZATION_MEMORY=textmate` or `=tree-sitter` prints the memory after the whole file instead. Studio, release (median):

| | TextMate | Tree-sitter |
|---|---|---|
| First 50 lines colored, grammar loaded (`first colored lines`) | 1.65 ms, 4.58 M cycles | 1.73 ms |
| Loading the grammar (TextMate: with the first lines) | 18.5 ms, 51.1 M cycles | 63.3 ms |
| Whole file tokenized (`whole file`) | 3.33 s, 9.45 G cycles | 0.70 s |
| A keystroke at line 25,000 tokenized again (`keystroke at line 25000`) | 3.69 µs, 11.0 K cycles, 1 line | 19.0 ms, 2 chunks |
| Resident memory after the whole file | +45,552 KiB | +98,864 KiB |
| Rust heap held | +23,915 KiB | +22,721 KiB |

The tree-sitter work is off the main thread; TextMate's is on it, in slices. Tree-sitter's grammar load is mostly the highlights query, which the module cache does not keep.

## How to measure

Measure a release build. The debug profile builds the port's crates without optimization (`native/Cargo.toml`), so a debug build is much slower and points at the wrong places. The release profile links with fat LTO in one codegen unit: after an edit to `app`, a release build takes about 11 minutes on the Studio and the release test binary of the gates 16 to 21 (`port/notes.md`, "Build speed").

- The whole app: `port/tools/perf/bench`. Its header has the method. `port/results/project/benchmark.md` has the full command and how to read the numbers.
- The whole app on Linux, for a change to file watching or startup: [Run it on Linux](#run-it-on-linux).
- Frame times without a window: the ignored tests of [Budgets](#frame-times-measured-inside-tests), with `cargo gc test --release -p app -- --ignored <name> --nocapture`. They draw a real workbench without a GPU.
- A benchmark of one GPUI path with Criterion: the skill in `.agents/skills/gpui-bench` has the rules. The main one: no `test-support` feature in a benchmark, or it measures test code.
- Where the time goes: `sample <pid>` or Instruments (Time Profiler, `xctrace record --template 'Time Profiler'`) on the release app. For "who caused this draw", add `#[track_caller]` logging to `notify` for the run.
- Startup phases: `Developer: Startup Performance` in the app shows the `code/...` marks of `app/src/perf.rs`. To collect them over many starts, `--prof-duration-markers <from>-<to> --prof-duration-markers-file <file>` appends one line per start and quits (`app/src/workbench/startup_timings.rs`). VS Code takes the same flags, so one script compares both apps on the same marks.

The machine is shared, and its load changes a time by about 30%. `port/tools/perf/bench` waits up to 10 minutes before each start for a 1-minute load under 10, runs the apps of a round in random order and starts each app 20 times, the first 6 of them for the 90 s of idle and memory. Check the load yourself before any other timing run. `port/tools/perf/bench-check.ts` prints a note when the load of the run was over 10: a time over its budget is then no result, and the run must be done again. A memory number is a result at any load.

## The gates

| Gate | Command | Fails when |
|---|---|---|
| Whole-app budgets | `port/tools/perf/bench > run.tsv`, then `bun port/tools/perf/bench-check.ts run.tsv` | A median is over its budget by more than its margin |
| Typing | `cargo gc test --release -p app -- --ignored typing_latency_on_a_large_file --nocapture` (also runs the tree-sitter variant) | p95 per edit is 16 ms or more, on the main thread for tree-sitter |
| Scroll frames | `cargo gc test --release -p app -- --ignored scroll_frame_time --nocapture --test-threads=1` | A median, p95, or p99 is 8 ms or more. The same filter runs `app/src/workbench/scroll_frame_time.rs::terminal_typing_frame_time`, which fails at p95 of 16 ms or more |
| Render counts | `port/tools/checks/cargo-test part_view` | A part draws that did not change |
| Quick Open | `cargo gc test --release -p app -- --ignored quick_open_keystroke_time --nocapture` | Scoring 100,000 files takes 50 ms or more per keystroke |
| Command Palette | `cargo gc test --release -p app -- --ignored command_palette_keystroke_time --nocapture` | Filtering the palette menu's commands while typing "toggle word wrap" takes 16 ms or more per keystroke |
| Branch switch | `cargo gc test --release -p app -- --ignored a_branch_switch_with_many_tabs --nocapture` | 30,000 changed files with 50 tabs open take 16 ms or more at the median |
| Memory over a session | `port/tools/infra/studio --lane 'port/tools/perf/memory-soak'` with `MODE` browse, typing or all, after `port/tools/macos/package-app` | The window process's footprint over the last 5 rounds is over 1.3 times that of rounds 3 to 7 (`port/notes.md`, issue 116) |

`port/tools/perf/bench-check.ts` reads the output of `port/tools/perf/bench` and `port/budgets.json`. It prints each metric with its limit and exits 1 on a failure. `port/tools/perf/bench-check.test.ts` shows it red on a planted regression.

Where the gates run:

- On the Studio, by hand, before a release and after a change to a hot path. The timing gates need a release build and a quiet machine.
- In a CI run only the render counts can run, with the other tests. They count draws, so they do not depend on the speed of the runner.
- Timing gates do not run on GitHub runners. A shared runner varies by more than the margins. A gate that fails at random gets ignored.

A budget changes only with a measurement. To lower one after an improvement, run the bench, put the new medians in `port/budgets.json` and in `port/results/project/benchmark.md`, in one commit. To raise one, the commit says what was bought with the cost.
