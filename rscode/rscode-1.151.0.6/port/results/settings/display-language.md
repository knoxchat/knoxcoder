# Display language verification for rscode#764

## Integration with VS Code 1.151.0

After merging the uplift, the application suite passed 4,420 tests and ignored 32. The extension host passed 147 tests. Tooling and extension tests passed 90 and skipped 16. The six bundled pack tests also passed without an upstream checkout. Workspace Clippy, ledger and documentation checks passed. The release build, GUI checks and frame measurements below predate the uplift.

## VS Code 1.150.0 verification

The release build passed. The application suite passed 4,316 tests and ignored 31. The extension host passed 146 tests. Inventory, tooling and bundled pack tests passed 83 and skipped 12. Ledger and documentation checks passed.

## Display language

The GUI fixture in `port/fixtures/extensions/ui-localized-workbench.json` exercised Explorer, Search, Problems and the Command Palette in Polish and Norwegian Bokmål and restarted in English. The Polish 1.148.0 pack supplies “Close Window” in English. Its extension translations require the full unpacked pack. The bundled packs cover the core UI only.

The README records the inventory results. The milestone remains open while the unmatched strings and possible missing lookups are under review. Extension-provided labels and messages specific to RSCode need separate review.

## Frame times

Run `cargo gc test --release -p app -- --ignored scroll_frame_time --nocapture --test-threads=1` from `native/`. The baseline used `be8f27767` and the final run included the application changes through `cd7f686f5a9`. Times are milliseconds. The limit is 8 ms for scrolling and 16 ms for terminal typing.

| Scenario | Median before | Median after | p95 before | p95 after |
|---|---:|---:|---:|---:|
| Decorated editor, 20000 lines | 5.08 | 5.04 | 8.96 | 8.93 |
| Editor, the Explorer's file focused | 3.69 | 3.65 | 7.62 | 7.56 |
| Editor, 20000 lines | 3.71 | 3.62 | 7.61 | 7.53 |
| Explorer beside Source Control, 801 files | 0.76 | 0.75 | 0.89 | 0.89 |
| Explorer, 801 files | 0.66 | 0.67 | 0.78 | 0.86 |
| Extensions @builtin | 0.05 | 0.05 | 0.45 | 0.45 |
| Notebook, 200 cells | 4.31 | 4.34 | 6.21 | 6.34 |
| Problems, 3000 markers | 3.25 | 3.20 | 3.70 | 3.84 |
| Source Control, 750 changes | 1.63 | 1.64 | 1.90 | 1.94 |
| Settings, whole tree | 1.99 | 1.89 | 2.66 | 2.49 |
| Terminal typing | 0.48 | 0.48 | 0.57 | 0.56 |
| Editor, 20000 lines, tree-sitter | 3.70 | 4.82 | 4.18 | 6.91 |

Both runs passed 11 of 12 scenarios. The decorated editor exceeded the limit in both. The baseline overlapped another build. An earlier integration run also exceeded the limit for the plain editor (8.01 ms) and the editor with its file focused in Explorer (8.07 ms). Both passed in the final run. The largest p95 increase in the final run was in the tree-sitter editor. These samples do not isolate the effect of translation lookups from changes in load.
