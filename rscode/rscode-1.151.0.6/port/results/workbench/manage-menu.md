# Manage menu and Customize Layout

Verified against VS Code 1.147.0 with `port/fixtures/ui-pair/m11/manage-menu.json` in dark mode (FILE=notes.txt): the Manage menu, the Customize Layout quick pick opened from the Command Palette, Panel shown from the pick (Enter on the third row below Activity Bar), Quick Input Position Center (Enter nine rows below), and the Command Palette afterwards at the center snap line.

- Manage menu: Command Palette, then Profiles, Settings, Extensions, Keyboard Shortcuts, Snippets, Tasks, Themes and Layout Density in that order, with the same keybinding labels (Shift+Cmd+P, Cmd+, , Shift+Cmd+X, Cmd+K Cmd+S). The same as the reference.
- Customize Layout: the title with Restore Defaults and Close, the Visibility, Primary Side Bar Position, Panel Alignment and Quick Input Position sections with their codicons, checks and key caps, the focused row outlined. The same as the reference.
- Panel from the pick: the panel shows, the Panel row gets its eye button and stays focused, and the picker keeps the focus. The same as the reference.
- Quick Input Position Center: the widget moves to the center snap line, Top loses its check and Center gets it. The next Command Palette opens there. The same as the reference.

Fixed during the pairing: a quick pick with its input hidden drew the 2px progress bar and a 2px taller title, so its rows sat 5pt low; its focused row had no `list.focusOutline`; focused and hovered rows drew the key caps without the 30% current-color border; the terminal a shown panel creates took the focus from the picker.

Differences left, outside these rows: the panel's Ports tab (removed by decision); the Command Palette lists no Accounts commands (sign-in removed by decision).

Not in the pair: the update items (`7_update`) and the Manage badge show only with an `updateUrl`, which neither the reference dev build nor the port's product.json has; they are covered by `cargo test -p app manage_menu`.

## User tasks

`USER_TASKS=port/fixtures/user-tasks/tasks.json FILE=notes.txt port/tools/ui/ui-pair … port/fixtures/ui-pair/m11/user-tasks.json dark`: the Command Palette's "Tasks: Run Task" (fourth row in both), the Run Task picker, filtered by "hello", Enter.

- Run Task picker: "hello from the profile" with the User description under "configured" with its pin and gear buttons, then the contributed types. The same as the reference (the pin button was missing before quickPickPin.ts was ported).
- The task runs in a task terminal named "hello from the profile - Task" and prints `user task in workspace` (`${workspaceFolderBasename}` of the first folder), as the reference.
- The terminal tab has the `tools` icon and the success check, the command decoration and the blank line after "Executing task", and no cursor after the task ends. The same as the reference.

`USER_TASKS=port/fixtures/user-tasks/tasks.json FILE=notes.txt port/tools/ui/ui-pair … port/fixtures/ui-pair/m11/user-tasks-rerun.json dark`: the same run, then "Tasks: Rerun Last Task". The task runs again in the same terminal, below the first run, with "Terminal will be reused by tasks, press any key to close it." after each. The same as the reference.

`USER_TASKS=port/fixtures/user-tasks/presentation.json FILE=notes.txt port/tools/ui/ui-pair … port/fixtures/ui-pair/m11/task-presentation.json dark`: "quiet pass" and "quiet fail" (`reveal: silent`) and "close when done" (`close: true`) run one after another from the Run Task picker. The shots `quiet-pass-ran`, `close-when-done-ran` and `quiet-fail-ran` match the reference (AE 0.13%, 0.13%, 0.12%).

The terminal grid now sits at the top, below `padding-block` 8px (modernUI padding.css `.xterm { top: 0 }`, grid.rs `grid_origin`), with the columns counted from the rendered cell (`dimensions.css.cell`). The panel toolbar's `+`, chevron, split, trash and "..." sit at x 841, 860, 880, 906 and 932, as the reference DOM (cargo test -p app the_title_toolbar_sits_where_the_reference_lays_it_out). The "..." opens the hidden ViewTitle items, right-aligned. ui-pairs m11/user-tasks-rerun.json (AE 0.17% at most) and m12/folder-terminal.json (0.15%) match.

After picking Center, the Customize Layout list now scrolls as the reference (row revealed above the list's 7px bottom padding, measured with `port/tools/reference/ref-dom`: scrollTop 16 for the thirteenth row).

`cargo test -p app` filtered: `the_manage_menu_lists_the_global_activity_items`, `open_user_tasks_writes_a_template_then_opens_the_file`, `customize_layout_shows_the_layout_live_and_restores_the_defaults` and `toggling_the_activity_bar_restores_its_location`.
