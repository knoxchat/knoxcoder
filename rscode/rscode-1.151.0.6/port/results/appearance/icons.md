# Icons against the reference (VS Code 1.147.0)

ui-pair on the Studio, steps in port/fixtures/ui-pair/icons and port/fixtures/extensions.

| Pair | Run | Result |
| --- | --- | --- |
| Views welcome (`icons/scm-welcome.json`) | default folder | github codicon in Publish to GitHub matches; Publish button 0.5pt from the reference (was 2.5pt before fractional line heights); "To learn more about how to use Git" stays on one line as in the reference (the space after "Git" hangs past the wrap width, cargo test -p app trailing_space_past) |
| Tree view message (`extensions/ui-tree-message.json`, `ARGS=--extensionDevelopmentPath=<repo>/port/fixtures/extensions/tree-message`) | markdown message with `$(info)`, lone links | inline `$(info)`, per-word wrap, primary and secondary buttons with the github codicon match |
| Seti file icons (`icons/seti.json`, `FOLDER=port/fixtures/seti-files`) | 27 file types, six pinned tabs | every Explorer row icon and every tab icon matches, in rows and columns (run cmph6; the tab icons were 1 dp low while their baseline was laid out in px, and `b.tsx` 0.5 dp left while glyphs painted at the snapped box x; cargo test -p app a_glyph_s_baseline); tab icons and close actions at the reference's device px (was 1pt right from the second tab on while measured text rounded up to whole device px, and +1.5pt to +4pt while it rounded to whole points; cargo test -p app tab_labels_keep) |
| Product icon theme (`icons/product-icons.json`) | Open VSX `miguelsolorio.fluent-icons` 0.0.19 as `--extensionDevelopmentPath`, `workbench.productIconTheme: fluent-icons` | activity bar, title bar layout controls, status bar and the github codicon in the SCM button match |
| Remote status bar (`icons/remote.json`) | default | the port drops the `remote` entry with workbench/contrib/remote (removed by decision, port/notes.md) |
| Unverified breakpoints (`debug/unverified-breakpoints.json`, `FOLDER=port/fixtures/debug-node FILE=math.test.js`) | F9 in math.test.js and at app.js:5, F5 | js-debug leaves both breakpoints unbound; the Breakpoints header shows its `$(warning)` in both apps |
| Activity bar context menu (`icons/activity-bar-menu.json`, `FOLDER=port/fixtures/seti-files`) | right click on the activity bar, uncheck Explorer, right click again | same items, checks, keybindings and separators; Accounts unchecked by default in both; unchecked Explorer leaves the bar in both. Left: checking Accounts shows no icon in the port (sign-in removed by decision, port/notes.md) |
