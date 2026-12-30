//! A workbench part drawn as its own cached view (upstream's parts are DOM subtrees the browser lays out apart):
//! the part's state stays in the Workbench, which the view draws; a notify of the Workbench redraws every part, a
//! notify of the part view (a scroll in it) redraws that part and reuses the other cached parts.

use std::rc::Rc;

use gpui::{AnyElement, AnyView, App, AppContext, Context, EntityId, IntoElement, ParentElement, Render, StyleRefinement, Styled, Subscription, WeakEntity, Window, div, px};

use super::Workbench;
use super::layout::Part;

#[cfg(test)]
mod tests;

/// The parts drawn as their own view: the grid's, the title bar above it and the status bar under it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum CachedPart {
    Grid(Part),
    TitleBar,
    StatusBar,
}

/// What a part other than the editor part and the status bar shows of the main part's active editor, kept per part
/// as it last drew it: the window title, the command center's label and its Go Back and Go Forward (the title bar),
/// the dirty working copies (the Explorer's badge, its Open Editors), and the selection's shape the context keys of
/// the parts' toolbars read (`editorHasSelection`, `editorHasMultipleSelections`).
#[derive(Clone, Default, PartialEq, Debug)]
pub(super) struct EditorChrome {
    title: String,
    command_center: String,
    navigation: [bool; 2],
    dirty: u64,
    selection: [bool; 2],
}

pub(super) struct PartView {
    part: CachedPart,
    workbench: WeakEntity<Workbench>,
    pub(super) renders: usize,
    _workbench_changed: Subscription,
}

impl Render for PartView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let part = self.part;
        let content = self.workbench.update(cx, |workbench, cx| workbench.part_content(part, window, cx)).expect("the workbench draws its parts");
        div().size_full().flex().child(content)
    }
}

/// For a size measured while drawing: `Window::refresh` is dropped during a draw, and a cached part would keep the
/// old layout, so the view drawing it draws again after this frame.
pub(super) fn redraw_after_frame(window: &Window, cx: &mut App) {
    let view = window.current_view();
    cx.defer(move |cx| cx.notify(view));
}

impl Workbench {
    /// The cached view of `part`, made on its first draw.
    pub(super) fn part_view(&mut self, part: CachedPart, cx: &mut Context<Self>) -> AnyElement {
        let style = match part {
            CachedPart::Grid(_) => StyleRefinement::default().flex_1().min_w_0(),
            CachedPart::TitleBar => StyleRefinement::default().w_full().h(px(self.title_bar_height(false))).flex_none(),
            CachedPart::StatusBar => StyleRefinement::default().w_full().h(px(self.status_bar_height())).flex_none(),
        };
        let workbench = cx.entity();
        let view = self.part_views.entry(part).or_insert_with(|| {
            cx.new(|cx| PartView { part, workbench: workbench.downgrade(), renders: 0, _workbench_changed: cx.observe(&workbench, |_, _, cx| cx.notify()) })
        });
        AnyView::from(view.clone()).cached(style).into_any_element()
    }

    fn part_shown(&self, part: CachedPart, window: &Window) -> bool {
        match part {
            CachedPart::Grid(part) => self.is_part_visible(part),
            CachedPart::TitleBar => self.shows_custom_title_bar(window),
            CachedPart::StatusBar => self.is_status_bar_visible(),
        }
    }

    /// The hover targets of every view but the shown part views, which keep theirs while cached; and what the hidden
    /// parts drew, which they draw again when they show.
    pub(super) fn forget_hidden_parts(&mut self, window: &Window) {
        let cached: Vec<EntityId> = self.part_views.iter().filter(|(part, _)| self.part_shown(**part, window)).map(|(_, view)| view.entity_id()).collect();
        self.hovers.forget_painted_targets(|view| !cached.contains(&view));
        let hidden: Vec<CachedPart> = self.parts_drawn.keys().copied().filter(|part| !self.part_shown(*part, window)).collect();
        for part in hidden {
            self.parts_drawn.remove(&part);
        }
    }

    /// A change inside the active editor (a scroll): its part view alone draws again when the main part shows it.
    pub(super) fn notify_editor_view(&self, cx: &mut Context<Self>) {
        match self.part_views.get(&CachedPart::Grid(Part::Editor)).filter(|_| self.part_of_group(self.editors.id) == Some(super::editor_groups::MAIN_PART)) {
            Some(view) => App::notify(cx, view.entity_id()),
            None => cx.notify(),
        }
    }

    /// A change only `parts` draw, as upstream's parts each update their own DOM on the events they listen to
    /// (onDidChangeActiveEditor, onDidChangeCursorPosition, ...): their views draw again and the other parts keep
    /// their last frame. The caller names every part that draws the state it changed; any other change notifies the
    /// Workbench, which draws every part. A part that never drew has no view and draws fresh when it first shows.
    /// The Workbench draws again too (`redraw_root`), so what its render follows (the editor message, the word
    /// highlights, the overlays it places) sees the change.
    pub(super) fn notify_parts(&self, parts: &[CachedPart], cx: &mut Context<Self>) {
        self.redraw_root(cx);
        for part in parts {
            if let Some(view) = self.part_views.get(part) {
                App::notify(cx, view.entity_id());
            }
        }
    }

    /// `Workbench::render` runs again while its part views keep their frame. A notified view draws again inside the
    /// views around it, which gpui-fast draws again from last frame (fast/splice.rs) unless something they read
    /// changed: the Workbench reads `root_ping` first, so notifying it draws the Workbench, and a cached part view
    /// that was not notified keeps its frame. Notifying the Workbench itself would notify every part view, which
    /// observe it.
    pub(super) fn redraw_root(&self, cx: &mut App) {
        self.root_ping.update(cx, |_, cx| cx.notify());
    }

    /// Whether `part` drew again since the Workbench last drew. The render hooks that ask whether a part drew
    /// something last frame (a hover, a view) count a part that did not as still showing its last frame: the
    /// Workbench draws alone too (`redraw_root`), and a part view cached through it keeps what it drew.
    pub(super) fn part_drew(&self, part: CachedPart) -> bool {
        self.parts_rendered_before.contains(&part)
    }

    /// A change of the active editor's text or cursors (textModel.ts `onDidChangeContent`, codeEditorWidget.ts
    /// `onDidChangeCursorPosition`), or a late answer for it: `notify_editor_parts` of its model.
    pub(super) fn notify_active_editor_parts(&mut self, cx: &mut Context<Self>) {
        self.notify_editor_parts(None, cx);
    }

    /// A change the editors of one model draw, the model `model_id` or, with `None`, the active editor's (its
    /// text, its cursors, a provider's late answer for it): the editor part and the status bar (editorStatus.ts)
    /// draw again. Every part draws again when another one could show it: an editor window is open (it draws from
    /// the Workbench), the active group is outside the main part, the model shows in a group outside it or in no
    /// group's tab (a diff's side, a notebook cell), or a part drew other `EditorChrome` than the editor has now (a
    /// dirty mark, the untitled name, Go Back).
    pub(super) fn notify_editor_parts(&mut self, model_id: Option<u32>, cx: &mut Context<Self>) {
        let main = Some(super::editor_groups::MAIN_PART);
        if self.auxiliary_windows.part_ids().next().is_some() || self.part_of_group(self.editors.id) != main {
            return cx.notify();
        }
        let model = match model_id {
            None => self.editors.active().map(|editor| editor.model.clone()),
            Some(id) => self.editors.all_editors().find(|editor| editor.model_id == id).map(|editor| editor.model.clone()),
        };
        let Some(model) = model else { return cx.notify() };
        let groups = std::iter::once((self.editors.id, &self.editors.editors)).chain(self.editors.other_groups.iter().map(|group| (group.id, &group.editors)));
        let showing: Vec<u32> = groups.filter(|(_, editors)| editors.iter().any(|editor| Rc::ptr_eq(&editor.model, &model))).map(|(id, _)| id).collect();
        if showing.is_empty() || showing.iter().any(|group| self.part_of_group(*group) != main) {
            return cx.notify();
        }
        let chrome = self.editor_chrome();
        let editor_parts = [CachedPart::Grid(Part::Editor), CachedPart::StatusBar];
        if self.parts_drawn.iter().any(|(part, drawn)| !editor_parts.contains(part) && *drawn != chrome) {
            return cx.notify();
        }
        self.notify_parts(&editor_parts, cx);
    }

    /// What the parts other than the editor part and the status bar show of the active editor; see `EditorChrome`.
    fn editor_chrome(&self) -> EditorChrome {
        let selection = self.editors.active().map_or([false; 2], |editor| [editor.selections.iter().any(|selection| !selection.is_empty()), editor.selections.len() > 1]);
        EditorChrome {
            title: self.window_title(),
            command_center: self.command_center_label(),
            navigation: [self.can_navigate(true), self.can_navigate(false)],
            dirty: self.dirty_working_copy_count(),
            selection,
        }
    }

    #[cfg(test)]
    pub(super) fn part_view_entity(&self, part: CachedPart) -> Option<&gpui::Entity<PartView>> {
        self.part_views.get(&part)
    }

    fn part_content(&mut self, part: CachedPart, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let view = window.current_view();
        self.hovers.forget_painted_targets(|painted_in| painted_in == view);
        if !matches!(part, CachedPart::Grid(Part::Editor) | CachedPart::StatusBar) {
            let main_group = self.part_active_group(super::editor_groups::MAIN_PART).expect("the main part has a group");
            let chrome = match main_group == self.editors.id {
                true => self.editor_chrome(),
                false => self.with_group(main_group, |workbench| workbench.editor_chrome()),
            };
            self.parts_drawn.insert(part, chrome);
        }
        self.parts_rendered.insert(part);
        let content = match part {
            CachedPart::Grid(Part::SideBar) => {
                self.prepare_moved_view_panes(window, cx);
                self.side_bar(window, cx)
            }
            CachedPart::Grid(Part::Editor) => self.in_part(super::editor_groups::MAIN_PART, |workbench| workbench.editor_groups_part(window, cx)),
            CachedPart::Grid(Part::Panel) => self.panel_part(window, cx),
            CachedPart::Grid(Part::ActivityBar) => self.activity_bar(window, cx),
            CachedPart::Grid(Part::AuxiliaryBar) => self.auxiliary_bar_part(window, cx),
            // The title and the status bar's editor items follow the main part's active editor (windowTitle.ts and
            // editorStatus.ts are scoped to the window's part).
            CachedPart::TitleBar => {
                let main_group = self.part_active_group(super::editor_groups::MAIN_PART).expect("the main part has a group");
                let width = f32::from(window.viewport_size().width);
                // The grid's column stretched the bar; the part view's row does not.
                self.with_group(main_group, |workbench| workbench.title_bar(width, window, None, cx)).w_full()
            }
            CachedPart::StatusBar => {
                let main_group = self.part_active_group(super::editor_groups::MAIN_PART).expect("the main part has a group");
                self.with_group(main_group, |workbench| workbench.status_bar(window, cx)).w_full()
            }
        };
        // The labels drawn above asked for the decorations they lack.
        self.send_decoration_requests(window.current_view(), cx);
        content
    }
}
