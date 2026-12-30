//! The add tab (`+`) button at the end of the editor tab bar (editorAddTabControl.ts, newTabButton.ts) and the
//! entries of its menu, `MenuId.EditorTabsBarAddTab` (newTabButtonActions.ts).

use std::cell::OnceCell;

use gpui::{Bounds, ClickEvent, Context, Div, MouseButton, MouseDownEvent, Pixels, Stateful, Window, canvas, prelude::*, px};
use serde_json::{Value, json};

use super::Workbench;
use super::hover::{HoverContent, HoverOptions};
use crate::commands::Outcome;
use crate::contextkey::KeyContext;
use crate::menus::{MenuAction, MenuId, menu_actions};

#[cfg(test)]
mod tests;

/// `editor.addTabMenu.recentEntry.<menuId>`, profile storage.
const RECENT_ENTRY_KEY: &str = "editor.addTabMenu.recentEntry.EditorTabsBarAddTab";
const UNTITLED_FILE_COMMAND: &str = "workbench.action.files.newUntitledFileFromNewTabButton";
const MARKDOWN_DOCUMENT_COMMAND: &str = "workbench.action.files.newMarkdownDocumentFromNewTabButton";
/// newTabButtonActions.ts `MARKDOWN_EDITOR_ID`.
const MARKDOWN_EDITOR_ID: &str = "vscode.markdown.editor";

/// Where the `+` sits: after the last tab, `gap` (the last wrapped tab's gutter) after it, in the pinned tabs' own
/// bar, or alone on the last row of wrapped tabs, its start `inset` from the row's (multiEditorTabsControl.ts
/// `updateWrappedAddTabAlignment`).
#[derive(Clone, Copy)]
pub(super) enum AddTabPlace {
    AfterLastTab { gap: f32 },
    UpperBar,
    OwnRow { inset: f32 },
}

impl Workbench {
    pub(super) fn register_add_tab_commands(&mut self) {
        self.commands.register(UNTITLED_FILE_COMMAND, |workbench, args, window, cx| {
            workbench.open_new_tab(&args, None, window, cx);
            Outcome::done()
        });
        self.commands.register(MARKDOWN_DOCUMENT_COMMAND, |workbench, args, window, cx| {
            workbench.open_new_tab(&args, Some("markdown"), window, cx);
            let Some(editor) = workbench.editors.active() else { return Outcome::done() };
            let (scheme, path) = (editor.document().scheme.clone(), editor.document().path.clone());
            // Its Markdown language matches it with the editors of `*.md` files.
            if workbench.resource_editors(&scheme, &path, false).iter().any(|(id, ..)| id == MARKDOWN_EDITOR_ID) {
                return workbench.reopen_active_editor_with(Some(MARKDOWN_EDITOR_ID.into()), window, cx);
            }
            Outcome::done()
        });
    }

    /// `NewTabButtonEntryAction.run`: the button's group (`IEditorCommandsContext.groupId`), else the active one, gets
    /// a pinned untitled editor after its last tab.
    fn open_new_tab(&mut self, args: &[Value], language: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(group) = args.iter().find_map(|arg| arg["groupId"].as_u64()) {
            self.activate_group(group as u32);
        }
        self.open_untitled(language.map(str::to_string), window, cx);
        let index = self.editors.active_index().expect("the untitled editor just opened");
        self.editors.move_editor(index, self.editors.editors.len() - 1);
        self.editors_changed(cx);
    }

    /// The `+` after the last tab, while `MenuId.EditorTabsBarAddTab` has entries (`workbench.editor.newTabButton`).
    /// `context`: the drawn group's key context, built once for its title (`text_editor_part`).
    pub(super) fn add_tab_button(&self, group: u32, place: AddTabPlace, bar: super::editor_groups::TabBar, context: &OnceCell<KeyContext>, window: &Window, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if menu_actions(&self.menus, MenuId::EditorTabsBarAddTab, context.get_or_init(|| self.key_context(window))).is_empty() {
            return None;
        }
        let bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::default()));
        let measured = bounds.clone();
        let foreground = self.color("icon.foreground");
        let open = self.context_menu.as_ref().is_some_and(|menu| menu.add_tab_button.is_some() && menu.args.first().is_some_and(|arg| arg["groupId"] == json!(group)));
        // multieditortabscontrol.css `.tabs-bar-add-tab .action-label`: 4px on each side; connectedEditorTabs.css: 2px,
        // the start pulled over the last tab's shoulder (minus the shoulder radius) outside the upper bar. On a row of
        // its own the start takes the inset and the end gives it back (tabs.css `.controls-only-row`).
        let shoulder = super::editor_view::tab_scroll::CONNECTED_TAB_RADIUS;
        let (margin_left, margin_right) = match (self.connected_editor_tabs(), place) {
            (true, AddTabPlace::AfterLastTab { .. }) => (2. - shoulder, 2.),
            (true, AddTabPlace::UpperBar) => (2., 2.),
            (true, AddTabPlace::OwnRow { inset }) => (inset, 4. - shoulder - inset),
            (false, AddTabPlace::OwnRow { inset }) => (inset, 8. - inset),
            (false, _) => (4., 4.),
        };
        let button = self
            .icon("add", 22., 16., foreground)
            .id(("add-tab", group as usize))
            .debug_selector(|| "add-tab".into())
            .rounded(px(4.))
            .hover(|button| button.bg(self.color("toolbar.hoverBackground")))
            .when(open, |button| button.bg(self.color("toolbar.activeBackground")))
            // A press shows the menu (`BaseDropdown`); one while it shows picks its first entry, the block takes it.
            .on_mouse_down(MouseButton::Left, cx.listener(move |workbench, _: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                workbench.show_add_tab_menu(group, bounds.get(), margin_left, window, cx);
            }))
            .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
            .child(canvas(move |element_bounds, _, _| measured.set(element_bounds), |_, _, _, _| {}).absolute().size_full())
            .child(self.hover_target(("add-tab-hover", group as usize), HoverContent::Text(crate::nls::localize_key(Some("vs/workbench/browser/parts/editor/editorAddTabControl#addTab"), "Add Tab").into_owned()), HoverOptions::mouse()));
        // The wrapped layout reads its width with the margins, as `--last-tab-add-tab-width` holds them.
        let wrap_width = self.tab_wrap(group).add_tab_width;
        let measure = canvas(move |bounds, _, _| wrap_width.set(f32::from(bounds.size.width) + margin_left + margin_right), |_, _, _, _| {}).absolute().size_full();
        // multieditortabscontrol.css `.tab.drop-target-left::after`: a tab dragged over the button marks the last tab's
        // end, drawn over the button (tabs.css gives the last tab z-index 10 above the sticky button's 9).
        let drop_group = gpui::SharedString::from(format!("add-tab-drop-{group}"));
        let border = self.theme.color("tab.dragAndDropBorder").unwrap_or(self.foreground_or("tab.activeForeground"));
        let gap = match place {
            AddTabPlace::AfterLastTab { gap } => gap,
            _ => 0.,
        };
        let indicator = gpui::div().absolute().top_0().h_full().w(px(2.)).left(px(-margin_left - gap)).bg(border).opacity(0.).group_drag_over::<super::editor_groups::DraggedTab>(drop_group.clone(), |style| style.opacity(1.));
        Some(
            gpui::div()
                .id(("add-tab-container", group as usize))
                .group(drop_group)
                .relative()
                .flex_none()
                .h_full()
                .flex()
                .items_center()
                .cursor_pointer()
                .ml(px(margin_left + gap))
                .mr(px(margin_right))
                .child(button)
                .child(measure)
                .child(indicator)
                .on_drop(cx.listener(move |workbench, dragged: &super::editor_groups::DraggedTab, window, cx| workbench.drop_tab_at_end(dragged, group, bar, window, cx))),
        )
    }

    /// editorAddTabControl.ts `getActions` with `recentFirst` (the workbench's part): the entry picked last comes first,
    /// described as "recently used", and the first entry shows focused while the pointer is on the button.
    /// The menu anchors to the dropdown, which starts `margin_left` before the button's label.
    fn show_add_tab_menu(&mut self, group: u32, button: Bounds<Pixels>, margin_left: f32, window: &mut Window, cx: &mut Context<Self>) {
        let context = self.key_context(window);
        let mut actions = menu_actions(&self.menus, MenuId::EditorTabsBarAddTab, &context);
        let recent = self.profile_storage.lock().unwrap().get(RECENT_ENTRY_KEY).map(str::to_string);
        let recent_index = recent.and_then(|recent| actions.iter().position(|action| matches!(action, MenuAction::Command { id, .. } if *id == recent)));
        if let Some(index) = recent_index {
            let action = actions.remove(index);
            actions.insert(0, action);
        }
        let description = recent_index.map(|_| "recently used");
        let anchor = Bounds { origin: gpui::point(button.left() - px(margin_left), button.top()), size: button.size };
        self.show_add_tab_context_menu(actions, description, button, anchor, vec![json!({ "groupId": group })], window, cx);
    }

    /// `toolbar.actionRunner.onWillRun` with `recentFirst`: the picked entry comes first next time.
    pub(super) fn remember_add_tab_entry(&self, id: &str) {
        self.profile_storage.lock().unwrap().set(RECENT_ENTRY_KEY, id.to_string());
    }
}
