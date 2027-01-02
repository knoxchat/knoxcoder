// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox's views in the window: the chat in the secondary side bar and the pages in editor tabs. What they need to draw
//! comes from the workbench: colours, fonts, icons, keys and the colouring of code.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{AnyElement, App, AppContext, Context, Entity, Focusable, FontFeatures, FontStyle, HighlightStyle, IntoElement, Keystroke, Rgba, SharedString, WeakEntity, Window, div};
use knox_gui::field;
use knox_gui::look::{Kind, Look};
use knox_gui::shell::{Highlighter, Shell};
use knox_gui::view::KnoxView;
use knox_util::i18n::Language;
use knox_view::controller::Controller;
use knox_view::state::Route;

use super::Page;
use super::views::WindowHost;
use crate::commands::Outcome;
use crate::languages::Languages;
use crate::syntax::Tokenization;
use crate::theme::{Theme, ThemeKind};
use crate::workbench::Workbench;
use crate::workbench::opener::{OpenOptions, Target};

/// How long a closing window waits for the state of its views.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const END_TIMEOUT: Duration = Duration::from_secs(3);

impl Page {
    pub(super) fn route(self) -> Route {
        match self {
            Page::Memory => Route::Memory,
            Page::CheckpointGraph => Route::CheckpointGraph,
            Page::History => Route::History,
            Page::Settings => Route::Config,
            Page::Department => Route::Department,
        }
    }
}

/// The views that are drawn, the chat with `None`.
#[derive(Default)]
pub(super) struct Drawn(Vec<(Option<Page>, Entity<KnoxView>)>);

impl Drawn {
    pub fn get(&self, page: Option<Page>) -> Option<&Entity<KnoxView>> {
        self.0.iter().find(|(open, _)| *open == page).map(|(_, view)| view)
    }

    fn with_focus(&self, window: &Window, cx: &App) -> Option<Entity<KnoxView>> {
        self.0.iter().map(|(_, view)| view).find(|view| view.focus_handle(cx).contains_focused(window, cx)).cloned()
    }
}

struct WindowShell {
    workbench: WeakEntity<Workbench>,
    theme: Rc<Theme>,
}

impl Shell for WindowShell {
    fn codicon(&self, name: &str, size: f32, color: Rgba, cx: &App) -> AnyElement {
        let Some(workbench) = self.workbench.upgrade() else { return div().into_any_element() };
        workbench.read(cx).icon(name, size, size, color).into_any_element()
    }

    fn file_icon(&self, path: &str, size: f32, cx: &App) -> Option<AnyElement> {
        let workbench = self.workbench.upgrade()?;
        let (workbench, path) = (workbench.read(cx), Path::new(path));
        let language = workbench.languages.language_of(path, "");
        path.file_name()?;
        let icon = workbench.file_icons.as_ref()?.icon_in_square(path, None, language, self.theme.kind, size, workbench.color("foreground"))?;
        Some(icon.into_any_element())
    }

    fn folder_icon(&self, path: &str, is_open: bool, size: f32, cx: &App) -> Option<AnyElement> {
        let workbench = self.workbench.upgrade()?;
        let workbench = workbench.read(cx);
        let icon = workbench.file_icons.as_ref()?.icon_in_square(Path::new(path), Some(is_open), "", self.theme.kind, size, workbench.color("foreground"))?;
        Some(icon.into_any_element())
    }

    fn highlighter(&self, language: &str, path: Option<&str>, cx: &App) -> Option<Box<dyn Highlighter>> {
        let workbench = self.workbench.upgrade()?;
        let languages = &workbench.read(cx).languages;
        let grammar = languages.grammars.grammar(&language_id(languages, language, path)?)?;
        Some(Box::new(Tokens::new(self.theme.clone(), grammar)))
    }

    fn keys_of(&self, command: &str, cx: &App) -> Option<SharedString> {
        let workbench = self.workbench.upgrade()?;
        let workbench = workbench.read(cx);
        let item = workbench.keybindings.resolver.lookup_primary_keybinding(command, &workbench.context_keys)?;
        Some(crate::keybindings::label(&item.keybinding).into())
    }

    fn open_link(&self, link: &str, window: &mut Window, cx: &mut App) {
        let _ = self.workbench.update(cx, |workbench, cx| drop(workbench.open_link(Target::Text(link.to_owned()), OpenOptions::default(), window, cx)));
    }
}

/// What stands behind the fence of a code block: an id, a name of the language or the ending of its files.
pub(super) fn language_id(languages: &Languages, language: &str, path: Option<&str>) -> Option<String> {
    let has_colours = |id: &str| languages.grammars.scope_name(id).is_some();
    let named = [Some(language.to_lowercase()), languages.id_by_name(language).map(str::to_owned)].into_iter().flatten().find(|id| has_colours(id));
    let by_ending = || languages.guess_language(&PathBuf::from(format!("code.{language}")), "").filter(|id| !language.is_empty() && has_colours(id));
    let of_path = || languages.guess_language(Path::new(path?), "").filter(|id| has_colours(id));
    named.or_else(|| by_ending().or_else(of_path).map(str::to_owned))
}

pub(super) struct Tokens {
    theme: Rc<Theme>,
    tokens: Tokenization,
    /// How many there were at the last change.
    lines: usize,
}

impl Tokens {
    pub fn new(theme: Rc<Theme>, grammar: Rc<textmate::Grammar>) -> Self {
        Self { theme, tokens: Tokenization::new(Some(grammar)), lines: 0 }
    }
}

impl Highlighter for Tokens {
    fn changed(&mut self, lines: &[String], first: usize) {
        let before = std::mem::replace(&mut self.lines, lines.len());
        if before == 0 || lines.is_empty() {
            return;
        }
        // Lines that are only added begin after the last one, which counts as changed too.
        let start = first.min(before - 1).min(lines.len() - 1);
        let ends = |count: usize| "\n".repeat(count - 1 - start);
        self.tokens.accept_edit(lines, start, 0, &ends(before), &ends(lines.len()));
    }

    fn styles(&mut self, lines: &[String], line: usize) -> Vec<(Range<usize>, HighlightStyle)> {
        // A tab counts as one, so the ranges are those of the text itself.
        self.tokens.token_styles(&self.theme, lines, line, 1)
    }
}

impl Workbench {
    fn knox_look(&self, theme: Rc<Theme>, window: &Window) -> Look {
        let font = self.global_editor_font(window);
        let kind = match theme.kind {
            ThemeKind::Dark => Kind::Dark,
            ThemeKind::Light => Kind::Light,
            ThemeKind::HighContrastDark => Kind::HighContrastDark,
            ThemeKind::HighContrastLight => Kind::HighContrastLight,
        };
        let color = move |key: &str| match key {
            // As in the other views of the side bar.
            "sideBar.background" => theme.modern_side_bar_background().or_else(|| theme.color(key)),
            _ => theme.color(key),
        };
        Look {
            kind,
            theme: Rc::new(color),
            font: ".SystemUIFont".into(),
            code_font: gpui::Font { family: font.family.into(), features: FontFeatures::default(), fallbacks: font.fallbacks.cloned(), weight: font.weight, style: FontStyle::Normal },
            code_size: font.size,
            language: Language::from_code(self.knox_language()).unwrap_or_default(),
            reduces_motion: self.is_motion_reduced(),
        }
    }

    /// Opens the views of what there is to draw, and closes those whose tab is gone.
    pub(super) fn sync_knox_views(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(knox) = self.knox.window.clone() else { return };
        let mut open: Vec<Option<Page>> = vec![None];
        open.extend(self.open_knox_pages().into_iter().map(Some));
        let (kept, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.knox.drawn.0).into_iter().partition(|(page, _)| open.contains(page));
        self.knox.drawn.0 = kept;
        for (_, view) in gone {
            let controller = view.read(cx).controller().clone();
            self.knox.views.remove(&controller);
            knox_host::runtime().spawn(async move { controller.close().await });
        }
        let missing: Vec<_> = open.into_iter().filter(|page| self.knox.drawn.get(*page).is_none()).collect();
        if missing.is_empty() {
            return;
        }
        let Some(jobs) = self.knox.jobs.clone() else { return };
        let theme = Rc::new(self.theme.clone());
        let look = self.knox_look(theme.clone(), window);
        look.set_for_tooltips(cx);
        for page in missing {
            let route = page.map(Page::route);
            let host = Arc::new(WindowHost { window: knox.clone(), stores: self.knox_stores(), views: self.knox.views.clone(), jobs: jobs.clone() });
            let controller = Controller::start(route, host, knox.messenger.clone(), knox_host::runtime().handle().clone());
            self.knox.views.add(route, controller.clone());
            let shell = Rc::new(WindowShell { workbench: cx.weak_entity(), theme: theme.clone() });
            let look = look.clone();
            let view = cx.new(|cx| KnoxView::new(controller, look, shell, window, cx));
            if page.is_none() {
                cx.observe(&view, |workbench, chat, cx| {
                    let count = chat.read(cx).controller().store.read(|state| state.org.board.as_ref().map_or(0, |board| board.inbox_count()));
                    if std::mem::replace(&mut workbench.knox.inbox, count) != count {
                        cx.notify();
                    }
                })
                .detach();
            }
            self.knox.drawn.0.push((page, view));
        }
        cx.notify();
    }

    /// The pages with a tab in any group.
    fn open_knox_pages(&self) -> Vec<Page> {
        let mut pages: Vec<Page> = Vec::new();
        for page in self.editors.all_editors().filter_map(Page::of) {
            if !pages.contains(&page) {
                pages.push(page);
            }
        }
        pages
    }

    /// `setEditorVisible`: a page whose tab comes to the front again loads what others changed meanwhile. A new one loads by itself.
    pub(super) fn knox_pages_shown(&mut self) {
        let tabs = self.editors.column_ids().into_iter().filter_map(|group| {
            let (tabs, active) = self.editors.group_tabs(group);
            Page::of(tabs.get(active?)?)
        });
        let shown: Vec<Page> = tabs.collect();
        for page in shown.iter().filter(|page| !self.knox.shown.contains(page)) {
            if let Some(view) = self.knox.views.get(Some(page.route())) {
                view.shown_again();
            }
        }
        self.knox.shown = shown;
    }

    /// Whether [`Self::sync_knox_views`] has something to do.
    pub(super) fn knox_pages_changed(&self) -> bool {
        let pages = self.open_knox_pages();
        // The chat is one of those drawn.
        self.knox.window.is_some() && (self.knox.drawn.0.len() != pages.len() + 1 || pages.iter().any(|page| self.knox.drawn.get(Some(*page)).is_none()))
    }

    /// The theme, a font, the language or the wish for less motion changed.
    pub(in crate::workbench) fn knox_look_changed(&self) {
        if self.knox.drawn.0.is_empty() {
            return;
        }
        self.knox.do_later(|workbench, window, cx| {
            let theme = Rc::new(workbench.theme.clone());
            let look = workbench.knox_look(theme.clone(), window);
            look.set_for_tooltips(cx);
            for (_, view) in &workbench.knox.drawn.0 {
                let shell = Rc::new(WindowShell { workbench: cx.weak_entity(), theme: theme.clone() });
                view.update(cx, |view, cx| {
                    view.set_shell(shell);
                    view.set_look(look.clone(), cx);
                });
            }
        });
    }

    /// The window closes: the views store what the user would lose, for which it waits a moment, and the agent stops.
    pub(in crate::workbench) fn end_knox_views(&mut self) -> impl Future<Output = ()> + use<> {
        self.knox.drawn.0.clear();
        let views = self.knox.views.take();
        let ended = self.knox.window.clone().map(|window| {
            knox_host::runtime().spawn(async move {
                let close = futures::future::join_all(views.iter().map(|view| view.close()));
                if tokio::time::timeout(CLOSE_TIMEOUT, close).await.is_err() {
                    knox_util::log::Logger("Knox").warn("The views did not store their state in time");
                }
                // Its turns, tools and processes end, and what the last turns taught is stored.
                if tokio::time::timeout(END_TIMEOUT, window.end()).await.is_err() {
                    knox_util::log::Logger("Knox").warn("The agent did not end in time");
                }
            })
        });
        async move {
            if let Some(ended) = ended {
                drop(ended.await);
            }
        }
    }

    /// The commands for texts in the view of Knox that has the focus.
    pub(in crate::workbench) fn knox_text_command(&mut self, command: &str, window: &mut Window, cx: &mut Context<Self>) -> Option<Outcome> {
        let view = self.knox.drawn.with_focus(window, cx)?;
        view.update(cx, |view, cx| view.run_command(command, window, cx)).then(Outcome::done)
    }

    /// The view of Knox that has the focus takes this key itself, as any element does before the shortcuts of the window.
    pub(in crate::workbench) fn knox_takes_key(&self, keystroke: &Keystroke, window: &Window, cx: &App) -> bool {
        self.knox.drawn.with_focus(window, cx).is_some_and(|view| view.read(cx).takes_key(keystroke, window, cx))
    }

    /// An input method composes in a field of Knox.
    pub(in crate::workbench) fn knox_composing(&self, window: &Window, cx: &App) -> bool {
        field::focused(window, cx).is_some_and(|field| field.read(cx).is_composing())
    }
}
