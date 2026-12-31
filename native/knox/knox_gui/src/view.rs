// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A view of Knox: the chat, or one page in a tab of its own.

use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Context, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Render, Styled, Subscription, Task, Window, div, px,
};
use knox_view::controller::Controller;
use knox_view::state::Route;

use crate::checkpoints::Checkpoints;
use crate::code::CodeBlocks;
use crate::composer::Composer;
use crate::department::Department;
use crate::field;
use crate::look::Look;
use crate::markdown::{KnownCodes, MarkdownCache};
use crate::memory::Memory;
use crate::pages::Pages;
use crate::rich_text::Selection;
use crate::shell::Shell;
use crate::transcript::Transcript;
use crate::ui::{KeptBusy, Ui};

pub struct KnoxView {
    controller: Arc<Controller>,
    look: Rc<Look>,
    shell: Rc<dyn Shell>,
    pub(crate) selection: Selection,
    codes: CodeBlocks,
    markdown: MarkdownCache,
    known: KnownCodes,
    busy: KeptBusy,
    pub(crate) focus: FocusHandle,
    pub(crate) transcript: Transcript,
    pub(crate) composer: Composer,
    pub(crate) pages: Pages,
    pub(crate) memory: Memory,
    pub(crate) checkpoints: Checkpoints,
    pub(crate) department: Department,
    /// What a test draws in the place of the page.
    #[cfg(any(test, feature = "test-support"))]
    pub stand_in: Option<StandIn>,
    _kept: Subscription,
    _changes: Task<()>,
}

#[cfg(any(test, feature = "test-support"))]
pub type StandIn = Rc<dyn Fn(&Ui, &mut Window, &mut Context<KnoxView>) -> AnyElement>;

impl KnoxView {
    /// The app closes `controller` when the view goes.
    pub fn new(controller: Arc<Controller>, look: Look, shell: Rc<dyn Shell>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut changes = controller.store.changes();
        let watch = cx.spawn(async move |view, cx| {
            while changes.changed().await.is_ok() {
                if view.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        let focus = cx.focus_handle();
        let kept = cx.on_focus_out(&focus, window, |view, event, window, cx| {
            // What had the keyboard is gone, and nothing else has it. The keys of the view still work.
            if window.is_window_active() && window.focused(cx).is_none_or(|focused| event.blurred.upgrade() == Some(focused)) {
                window.focus(&view.focus, cx);
            }
        });
        Self {
            controller,
            look: Rc::new(look),
            shell,
            selection: Selection::default(),
            codes: CodeBlocks::default(),
            markdown: MarkdownCache::default(),
            known: KnownCodes::default(),
            busy: KeptBusy::default(),
            focus,
            transcript: Transcript::default(),
            composer: Composer::default(),
            pages: Pages::default(),
            memory: Memory::default(),
            checkpoints: Checkpoints::default(),
            department: Department::default(),
            #[cfg(any(test, feature = "test-support"))]
            stand_in: None,
            _kept: kept,
            _changes: watch,
        }
    }

    pub fn controller(&self) -> &Arc<Controller> {
        &self.controller
    }

    /// The shell colours code in its theme, so it comes anew with one, before [`Self::set_look`].
    pub fn set_shell(&mut self, shell: Rc<dyn Shell>) {
        self.shell = shell;
    }

    /// The theme, a font or the language changed. The app calls it, because all of them are its own.
    pub fn set_look(&mut self, look: Look, cx: &mut Context<Self>) {
        self.look = Rc::new(look);
        self.codes.clear();
        self.markdown.clear();
        self.transcript.forget_look();
        self.checkpoints.forget_look();
        cx.notify();
    }

    pub(crate) fn ui(&self, cx: &Context<Self>) -> Ui {
        let state = self.controller.store.snapshot();
        // The user can choose another language for Knox than the editor's.
        let look = if self.look.language == state.language { self.look.clone() } else { Rc::new(Look { language: state.language, ..(*self.look).clone() }) };
        Ui {
            state,
            controller: self.controller.clone(),
            look,
            shell: self.shell.clone(),
            selection: self.selection.clone(),
            codes: self.codes.clone(),
            markdown: self.markdown.clone(),
            known: self.known.clone(),
            busy: self.busy.clone(),
            view: cx.weak_entity(),
            focus: self.focus.clone(),
        }
    }

    /// Runs a command of the editor for texts, such as `editor.action.clipboardCopyAction`, in the field that has the focus, else on what is
    /// selected in the view. `false`: it is not for this view.
    pub fn run_command(&mut self, command: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(field) = field::focused(window, cx) {
            return field.update(cx, |field, cx| field.run_command(command, window, cx));
        }
        match command {
            "editor.action.clipboardCopyAction" => return self.copy_selection(cx),
            "editor.action.selectAll" if self.selects_memories() => self.controller.select_all_memories(),
            "editor.action.selectAll" => self.select_all(cx),
            _ => return false,
        }
        true
    }
}

impl KnoxView {
    fn page(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(draw) = self.stand_in.clone() {
            return draw(ui, window, cx);
        }
        match ui.state.route {
            Route::Chat => {
                let transcript = self.transcript.draw(ui, &mut self.composer, window, cx);
                let composer = self.composer.draw(ui, &self.transcript, window, cx);
                let over = self.transcript.draw_over(ui);
                let room = if self.composer.floats() { 24. } else { 0. };
                let transcript = div().flex().flex_col().flex_1().min_h_0().w_full().pb(px(room)).child(transcript);
                div().relative().flex().flex_col().size_full().child(transcript).child(composer).children(over).into_any_element()
            }
            Route::History => self.composer.draw_history(ui, window, cx),
            Route::Memory => self.memory.draw(ui, window, cx),
            Route::CheckpointGraph => self.checkpoints.draw(ui, window, cx),
            Route::Department => self.department.draw(ui, window, cx),
            Route::Config => self.composer.overlays.draw_settings(ui, &mut self.pages, &mut self.department, window, cx),
            route @ (Route::Stats | Route::ConfigError | Route::AddModel | Route::AddModelProvider | Route::BatchDiff) => {
                self.pages.draw(ui, route, window, cx)
            }
        }
    }
}

impl Focusable for KnoxView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for KnoxView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = self.ui(cx);
        self.selection.begin_frame(ui.first(&["editor.selectionBackground"], 0x264f78));
        let background = if ui.state.is_dedicated() { "editor.background" } else { "sideBar.background" };
        let page = self.page(&ui, window, cx);
        let view = div()
            .id("knox")
            .relative()
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .bg(ui.color(background))
            .text_color(ui.foreground())
            .font_family(ui.font.clone())
            .text_size(px(ui.size()))
            .child(self.selection.listener());
        self.frame(view, &ui, page, window, cx)
    }
}
