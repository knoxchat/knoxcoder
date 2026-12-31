use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::OnceLock;

use gpui::{ClickEvent, Context, Div, Window, div, prelude::*, px};

use super::Workbench;
use crate::contextkey::KeyContext;

type Entry = (&'static str, &'static str, &'static str, &'static str);

/// editorGroupWatermark.ts of KnoxCoder: (label, command id, codicon, localization key).
const SHOW_COMMANDS: Entry = ("Show All Commands", "workbench.action.showCommands", "list-selection", "vs/workbench/browser/parts/editor/editorGroupWatermark#watermark.showCommands");
const GO_TO_FILE: Entry = ("Go to File", "workbench.action.quickOpen", "go-to-file", "vs/workbench/browser/parts/editor/editorGroupWatermark#watermark.quickAccess");
const START_DEBUGGING: Entry = ("Start Debugging", "workbench.action.debug.start", "run", "vs/workbench/browser/parts/editor/editorGroupWatermark#watermark.startDebugging");
const OPEN_RECENT: Entry = ("Open Recent", "workbench.action.openRecent", "history", "vs/workbench/browser/parts/editor/editorGroupWatermark#watermark.openRecent");
/// The last one shows on macOS only, which opens files and folders in one dialog.
const EMPTY_WINDOW_ENTRIES: &[Entry] = if cfg!(target_os = "macos") {
    &[
        SHOW_COMMANDS,
        OPEN_RECENT,
        ("Open File or Folder", "workbench.action.files.openFileFolder", "folder-opened", "vs/workbench/browser/parts/editor/editorGroupWatermark#watermark.openFileFolder"),
        ("New Untitled Text File", "workbench.action.files.newUntitledFile", "new-file", "vs/workbench/browser/parts/editor/editorGroupWatermark#watermark.newUntitledFile"),
    ]
} else {
    &[
        SHOW_COMMANDS,
        OPEN_RECENT,
        ("Open File", "workbench.action.files.openFile", "go-to-file", "vs/workbench/browser/parts/editor/editorGroupWatermark#watermark.openFile"),
        ("Open Folder", "workbench.action.files.openFolder", "folder-opened", "vs/workbench/browser/parts/editor/editorGroupWatermark#watermark.openFolder"),
    ]
};
const WORKSPACE_ENTRIES: &[Entry] = &[SHOW_COMMANDS, GO_TO_FILE, START_DEBUGGING];
const OTHER_ENTRIES: &[Entry] = &[
    GO_TO_FILE,
    ("Find in Files", "workbench.action.findInFiles", "search", "vs/workbench/browser/parts/editor/editorGroupWatermark#watermark.findInFiles"),
    START_DEBUGGING,
    ("Toggle Terminal", "workbench.action.terminal.toggleTerminal", "terminal", "vs/workbench/browser/parts/editor/editorGroupWatermark#watermark.toggleTerminal"),
];
const MINIMUM_ENTRIES: usize = 3;

impl Workbench {
    /// The `.shortcuts` under the main part's lone empty group's letterpress, None when `workbench.tips.enabled` is off.
    pub(super) fn watermark_shortcuts(&self, group: u32, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        if self.setting("workbench.tips.enabled") == serde_json::json!(false) {
            return None;
        }
        let context = self.key_context(window);
        let foreground = self.color("foreground");
        let description = self.color("descriptionForeground");
        let hover = self.color("toolbar.hoverBackground");
        let mut shortcuts = div().w_full().flex().flex_col();
        for (label, command, icon, key) in self.watermark_entries(group, &context) {
            let Some(keybinding) = self.keybindings.resolver.lookup_primary_keybinding(command, &context) else { continue };
            let mut caps = div().flex().items_center().mx(px(-2.)).text_color(foreground);
            for chord in &keybinding.keybinding {
                caps = caps.children(chord.key_caps().iter().map(|cap| self.key_cap(cap, false)));
            }
            shortcuts = shortcuts.child(
                div()
                    .id(command)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(28.))
                    .px(px(8.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|entry| entry.bg(hover))
                    .child(self.icon(icon, 16., 16., description))
                    .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().text_color(foreground).child(crate::nls::localize_key(Some(key), label).into_owned()))
                    .child(caps)
                    .on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| drop(workbench.execute_command(command, vec![], window, cx)))),
            );
        }
        Some(shortcuts)
    }

    /// `filterEntries`: the entries whose command is there and has a key. A shuffle of the others, fixed per group,
    /// fills them up to three.
    pub(super) fn watermark_entries(&self, group: u32, context: &KeyContext) -> Vec<Entry> {
        let shown = |entry: &&Entry| self.commands.get(entry.1).is_some() && self.keybindings.resolver.lookup_primary_keybinding(entry.1, context).is_some();
        let has_folder = self.folder.as_ref().is_some_and(|tree| !tree.workspace.folders.is_empty());
        let candidates = if has_folder { WORKSPACE_ENTRIES } else { EMPTY_WINDOW_ENTRIES };
        let mut entries: Vec<Entry> = candidates.iter().filter(shown).copied().collect();
        if entries.len() < MINIMUM_ENTRIES {
            let mut others: Vec<Entry> = OTHER_ENTRIES.iter().filter(shown).filter(|entry| !entries.contains(entry)).copied().collect();
            others.sort_by_key(|entry| shuffle_key(group, entry.1));
            others.truncate(MINIMUM_ENTRIES - entries.len());
            entries.extend(others);
        }
        entries
    }
}

/// A per-process random order, the same for one group on every frame.
fn shuffle_key(group: u32, command: &str) -> u64 {
    static SEED: OnceLock<RandomState> = OnceLock::new();
    SEED.get_or_init(RandomState::new).hash_one((group, command))
}
