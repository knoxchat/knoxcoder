//! KnoxCoder's updateModal.ts and updateModalState.ts: a window in the middle that says a new version is there, shows
//! its notes, and downloads and installs it. Turned off with `update.showModal`.

use std::collections::HashSet;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    Animation, AnimationExt, AnyElement, AppContext, BoxShadow, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement, Keystroke, MouseButton, ParentElement, Pixels, Rgba, ScrollHandle, Size, Stateful,
    StatefulInteractiveElement, Styled, Window, div, point, px, relative, rgba,
};
use serde_json::Value;

use super::Workbench;
use super::markdown_view::MarkdownStyle;
use super::update_title_bar::{format_bytes, update_of};
use crate::commands::Outcome;
use crate::markdown::{Block, MarkdownString};
use crate::update::{State, github_release};

/// The palette's command, "KnoxCoder: Show Available Update".
pub(crate) const SHOW_UPDATE_MODAL: &str = "update.showUpdateModal";
/// The version the user does not want to hear of again.
const SKIPPED_VERSION_KEY: &str = "update/modal/skippedVersion";

/// The palette's text for `SHOW_UPDATE_MODAL`.
pub(crate) const COMMAND_TITLE: &str = "Show Available Update";

pub(crate) fn command_title() -> String {
    text("showUpdateModal", COMMAND_TITLE)
}

fn text(key: &str, english: &str) -> String {
    text_with(key, english, &[])
}

fn text_with(key: &str, english: &str, arguments: &[&str]) -> String {
    crate::nls::localize_args(&format!("vs/workbench/contrib/update/browser/updateModal#{key}"), english, arguments)
}

/// What the window shows (`UpdateModalKind`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Checking,
    Available,
    Busy,
    Downloaded,
    Ready,
    Error,
    UpToDate,
}

impl Kind {
    /// `getUpdateModalKind`: none for a state the window has nothing to say about.
    fn of(state: &State) -> Option<Kind> {
        match state {
            State::CheckingForUpdates { .. } => Some(Kind::Checking),
            State::AvailableForDownload { .. } => Some(Kind::Available),
            State::Downloading { .. } => Some(Kind::Busy),
            State::Downloaded { .. } => Some(Kind::Downloaded),
            State::Ready { .. } => Some(Kind::Ready),
            State::Idle { error: Some(_), .. } => Some(Kind::Error),
            State::Idle { not_available: true, .. } => Some(Kind::UpToDate),
            _ => None,
        }
    }

    /// Whether the window shows the notes of a new version, not a sentence about the check.
    fn has_notes(self) -> bool {
        matches!(self, Kind::Available | Kind::Busy | Kind::Downloaded | Kind::Ready)
    }

    fn heading(self) -> String {
        match self {
            Kind::Checking => text("updateModal.checkingTitle", "Checking for Updates"),
            Kind::Available => text("updateModal.title", "Update Available"),
            Kind::Busy => text("updateModal.updatingTitle", "Updating KnoxCoder"),
            Kind::Downloaded => text("updateModal.installTitle", "Install Update"),
            Kind::Ready => text("updateModal.restartTitle", "Restart to Update"),
            Kind::Error => text("updateModal.errorTitle", "Update Error"),
            Kind::UpToDate => text("updateModal.upToDateTitle", "You're Up to Date"),
        }
    }

    fn primary_label(self, state: &State) -> String {
        match self {
            Kind::Checking => text("updateModal.checking", "Checking..."),
            Kind::Available => text("updateModal.downloadAndInstall", "Download & Install"),
            Kind::Busy if matches!(state, State::Downloading { .. }) => text("updateModal.downloading", "Downloading..."),
            Kind::Busy => text("updateModal.installing", "Installing..."),
            Kind::Downloaded => text("updateModal.install", "Install"),
            Kind::Ready => text("updateModal.restart", "Restart to Update"),
            Kind::Error => text("updateModal.retry", "Try Again"),
            Kind::UpToDate => text("updateModal.ok", "OK"),
        }
    }
}

/// `getUpdateVersion`: KnoxCoder's version of the update, else its commit.
fn update_version(state: &State) -> Option<&str> {
    update_of(state).map(|update| if update.product_version.is_empty() { update.version.as_str() } else { update.product_version.as_str() })
}

/// `shouldOpenUpdateModal`: a check the user asked for opens the window at once, so that its result has a place. A check
/// in the background opens it only for a version that waits and that the user has not put off.
fn should_open(state: &State, show_modal: bool, skipped: Option<&str>, dismissed: &HashSet<String>) -> bool {
    if !show_modal {
        return false;
    }
    match Kind::of(state) {
        Some(Kind::Checking) => matches!(state, State::CheckingForUpdates { explicit: true }),
        Some(Kind::Available | Kind::Downloaded | Kind::Ready) => update_version(state).is_some_and(|version| !dismissed.contains(version) && skipped != Some(version)),
        _ => false,
    }
}

/// `knoxModalHandlesIdleResult`: the window tells the end of a check, so the message box and the title bar's tooltip do
/// not tell it again.
fn handles_idle_result(show_modal: bool, state: &State) -> bool {
    show_modal && matches!(Kind::of(state), Some(Kind::Error | Kind::UpToDate))
}

/// What the keyboard reaches, in the order of Tab.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Button {
    Close,
    ViewRelease,
    Skip,
    Later,
    Primary,
}

enum Notes {
    Loading,
    Missing,
    Loaded(Vec<Block>),
}

struct UpdateModal {
    kind: Kind,
    /// The update's version, else the running one.
    version: String,
    /// Set by the first button: what follows the download then runs without another question.
    install_requested: bool,
    package_size: Option<u64>,
    /// The notes, and the version they are of.
    notes: Option<(String, Notes)>,
    /// None while nothing can be pressed but the close button.
    focused: Option<Button>,
    scroll: ScrollHandle,
}

#[derive(Default)]
pub struct UpdateModals {
    shown: Option<UpdateModal>,
    /// The versions put off with Later until the next start.
    dismissed: HashSet<String>,
}

impl Workbench {
    pub(super) fn register_update_modal_commands(&mut self) {
        // The palette's command, and the one of the same effect that other parts call.
        for id in [SHOW_UPDATE_MODAL, "_update.showUpdateModal"] {
            self.commands.register(id, |workbench, _, _, cx| {
                workbench.show_update_modal(cx);
                Outcome::done()
            });
        }
    }

    pub(super) fn update_modal_shown(&self) -> bool {
        self.update_modals.shown.is_some()
    }

    fn update_modal_enabled(&self) -> bool {
        self.setting("update.showModal") != false
    }

    /// Whether the window says the end of the check that `update_state` holds.
    pub(super) fn update_modal_handles_idle_result(&self) -> bool {
        handles_idle_result(self.update_modal_enabled(), &self.update_state)
    }

    /// `UpdateModalContribution.show`: also for a version that was skipped or put off.
    fn show_update_modal(&mut self, cx: &mut Context<Self>) {
        if self.update_modal_shown() {
            return;
        }
        match Kind::of(&self.update_state) {
            None | Some(Kind::Checking) => {}
            Some(kind) => self.open_update_modal(kind, cx),
        }
    }

    /// `UpdateModalContribution.onStateChange`, after `update_state` changed.
    pub(super) fn update_modal_state_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let kind = Kind::of(&self.update_state);
        let Some(modal) = &mut self.update_modals.shown else {
            let skipped = self.application_storage.lock().unwrap().get(SKIPPED_VERSION_KEY).map(str::to_owned);
            if let Some(kind) = kind
                && should_open(&self.update_state, self.update_modal_enabled(), skipped.as_deref(), &self.update_modals.dismissed)
            {
                self.open_update_modal(kind, cx);
            }
            return;
        };
        let Some(kind) = kind else {
            // Also for Restarting: when a window refuses to close, Ready comes back and opens the window anew, which
            // then asks again and does not restart by itself.
            self.close_update_modal(cx);
            return;
        };
        if let Some(version) = update_version(&self.update_state) {
            modal.version = version.to_owned();
        }
        // The progress of a download changes only the bar, so it must not take the focus.
        if kind != modal.kind || kind != Kind::Busy {
            modal.focused = first_focus(kind);
        }
        modal.kind = kind;
        let install = modal.install_requested && kind == Kind::Ready;
        self.load_update_modal(cx);
        if install {
            super::update::quit_and_install(window, cx);
        }
        cx.notify();
    }

    fn open_update_modal(&mut self, kind: Kind, cx: &mut Context<Self>) {
        let version = update_version(&self.update_state).map_or_else(crate::product::display_version, str::to_owned);
        self.update_modals.shown = Some(UpdateModal { kind, version, install_requested: false, package_size: None, notes: None, focused: first_focus(kind), scroll: ScrollHandle::new() });
        self.load_update_modal(cx);
        cx.notify();
    }

    fn close_update_modal(&mut self, cx: &mut Context<Self>) {
        self.update_modals.shown = None;
        cx.notify();
    }

    /// `loadReleaseNotes` and `loadPackageSize`, both once for a version.
    fn load_update_modal(&mut self, cx: &mut Context<Self>) {
        let url = update_of(&self.update_state).map(|update| update.url.clone());
        let Some(modal) = &mut self.update_modals.shown else { return };
        if !modal.kind.has_notes() {
            modal.notes = None;
            return;
        }
        let version = modal.version.clone();
        if modal.notes.as_ref().is_some_and(|(of, _)| *of == version) {
            return;
        }
        modal.notes = Some((version.clone(), Notes::Loading));
        let releases = update_url();
        let loaded = cx.background_spawn({
            let version = version.clone();
            async move { github_release::notes(releases, &version) }
        });
        let size = url.map(|url| cx.background_spawn(async move { github_release::package_size(&url) }));
        cx.spawn(async move |workbench, cx| {
            let notes = loaded.await.map_or(Notes::Missing, |notes| {
                // The notes are a text from the network: no commands and no HTML.
                Notes::Loaded(crate::markdown::parse(&MarkdownString { value: &notes, is_trusted: &Value::Null, support_theme_icons: false, support_html: false }))
            });
            let _ = workbench.update(cx, |workbench, cx| {
                if let Some(modal) = workbench.update_modals.shown.as_mut().filter(|modal| modal.version == version) {
                    modal.notes = Some((version, notes));
                    cx.notify();
                }
            });
        })
        .detach();
        let Some(size) = size else { return };
        cx.spawn(async move |workbench, cx| {
            // Without a size the window names none; the download reports it later.
            let Some(size) = size.await else { return };
            let _ = workbench.update(cx, |workbench, cx| {
                if let Some(modal) = &mut workbench.update_modals.shown {
                    modal.package_size = Some(size);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The buttons the window shows, and whether each can be pressed (`renderFooter`).
    fn update_modal_buttons(&self) -> Vec<(Button, bool)> {
        let Some(modal) = &self.update_modals.shown else { return Vec::new() };
        let mut buttons = vec![(Button::Close, true)];
        if modal.kind != Kind::Checking && release_page(&modal.version).is_some() {
            buttons.push((Button::ViewRelease, true));
        }
        if modal.kind == Kind::Available && !modal.install_requested {
            buttons.push((Button::Skip, true));
        }
        if modal.kind != Kind::UpToDate {
            buttons.push((Button::Later, modal.kind != Kind::Busy));
        }
        buttons.push((Button::Primary, !matches!(modal.kind, Kind::Busy | Kind::Checking)));
        buttons
    }

    /// The window's keys. It takes every one, so that nothing below it changes meanwhile.
    pub(super) fn update_modal_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // An editor in a window of its own keeps its keys: the window is in the main one.
        if !self.update_modal_shown() || self.auxiliary_windows.active().is_some() {
            return false;
        }
        let buttons: Vec<Button> = self.update_modal_buttons().into_iter().filter_map(|(button, enabled)| enabled.then_some(button)).collect();
        let focused = self.update_modals.shown.as_ref().and_then(|modal| modal.focused);
        let position = focused.and_then(|focused| buttons.iter().position(|button| *button == focused));
        match keystroke.key.as_str() {
            "escape" => self.press_update_modal(Button::Later, window, cx),
            "enter" | "space" => {
                if let Some(position) = position {
                    self.press_update_modal(buttons[position], window, cx);
                }
            }
            "tab" => {
                let next = match (position, keystroke.modifiers.shift) {
                    (Some(position), false) => (position + 1) % buttons.len(),
                    (Some(position), true) => (position + buttons.len() - 1) % buttons.len(),
                    (None, false) => 0,
                    (None, true) => buttons.len() - 1,
                };
                if let Some(modal) = &mut self.update_modals.shown {
                    modal.focused = Some(buttons[next]);
                }
                cx.notify();
            }
            _ => {}
        }
        true
    }

    fn press_update_modal(&mut self, button: Button, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = &mut self.update_modals.shown else { return };
        let version = modal.version.clone();
        match button {
            Button::Close | Button::Later => {
                self.update_modals.dismissed.insert(version);
                self.close_update_modal(cx);
            }
            Button::Skip => {
                self.application_storage.lock().unwrap().set(SKIPPED_VERSION_KEY, version);
                self.close_update_modal(cx);
            }
            Button::ViewRelease => {
                if let Some(page) = release_page(&version) {
                    self.open_markdown_link(&page, window, cx);
                }
            }
            Button::Primary => {
                let service = crate::update::service(cx);
                match modal.kind {
                    Kind::Error => service.update(cx, |service, cx| service.check_for_updates(true, cx)),
                    Kind::UpToDate => self.close_update_modal(cx),
                    Kind::Available => {
                        modal.install_requested = true;
                        service.update(cx, |service, cx| service.download_update(true, cx));
                    }
                    Kind::Ready => {
                        modal.install_requested = true;
                        super::update::quit_and_install(window, cx);
                    }
                    Kind::Downloaded => modal.install_requested = true,
                    Kind::Checking | Kind::Busy => {}
                }
            }
        }
    }

    /// The window over the workbench (updateModal.css).
    pub(super) fn update_modal_widget(&self, viewport: Size<Pixels>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let modal = self.update_modals.shown.as_ref()?;
        let kind = modal.kind;
        let description = self.color("descriptionForeground");
        let border = self.theme.color("editorWidget.border").or_else(|| self.theme.color("widget.border")).unwrap_or_default();
        let buttons = self.update_modal_buttons();
        let (icon, icon_color) = match kind {
            Kind::Checking | Kind::Busy => ("loading", "button.background"),
            Kind::Error => ("error", "editorError.foreground"),
            Kind::UpToDate => ("check", "button.background"),
            _ => ("cloud-download", "button.background"),
        };
        let icon_color = self.color(icon_color);
        let icon = match icon {
            "loading" if !self.is_motion_reduced() => self.spinning_icon(icon, 18., 18., "update-modal-spin", |icon| icon.text_color(icon_color)),
            _ => self.icon(icon, 18., 18., icon_color),
        };
        let version = if kind.has_notes() { modal.version.clone() } else { crate::product::display_version() };
        let size = match &self.update_state {
            State::Downloading { total_bytes: Some(total), .. } => Some(*total),
            _ => modal.package_size,
        };
        let mut meta = text_with("updateModal.currentVersion", "You're on {0}", &[&crate::product::display_version()]);
        if let Some(size) = size {
            meta = format!("{meta} \u{b7} {}", format_bytes(size as f64));
        }
        let notes_header = (kind != Kind::Checking).then(|| {
            let label = if kind.has_notes() { text("updateModal.whatsNew", "What's New") } else { text("updateModal.githubRelease", "GitHub Release") };
            let foreground = self.color("foreground");
            let link = buttons.iter().any(|(button, _)| *button == Button::ViewRelease).then(|| {
                self.update_modal_button(Button::ViewRelease, text("updateModal.viewRelease", "View Release"), modal, true, cx)
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(4.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .text_color(foreground)
                    .hover(|link| link.bg(self.color("toolbar.hoverBackground")))
                    .child(self.icon("link-external", 16., 16., foreground))
                    .child(text("updateModal.viewRelease", "View Release"))
            });
            div().mt(px(8.)).flex().items_center().justify_between().text_color(description).child(label).children(link)
        });
        let notes = div()
            .id("update-modal-notes")
            .debug_selector(|| "update-modal-notes".into())
            .h(px(220.))
            .flex_shrink_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(&modal.scroll)
            .px(px(16.))
            .py(px(4.))
            .border_1()
            .border_color(border)
            .rounded(px(8.))
            .bg(self.color("editor.background"))
            .line_height(px(19.5))
            .child(self.update_modal_text(modal, description, cx));
        let mut actions = div().mt(px(4.)).flex().items_center().justify_end().gap(px(8.));
        for (button, enabled) in buttons.iter().copied() {
            actions = match button {
                Button::Close | Button::ViewRelease => actions,
                // `margin-right: auto`: alone at the left.
                Button::Skip => actions.child(
                    self.update_modal_button(button, text("updateModal.skipVersion", "Skip Version"), modal, enabled, cx)
                        .mr_auto()
                        .px(px(4.))
                        .py(px(8.))
                        .font_weight(FontWeight::MEDIUM)
                        .hover(|button| button.underline())
                        .child(text("updateModal.skipVersion", "Skip Version")),
                ),
                Button::Later => actions.child(self.update_modal_action(button, text("updateModal.later", "Later"), modal, enabled, border, cx)),
                Button::Primary => actions.child(self.update_modal_action(button, kind.primary_label(&self.update_state), modal, enabled, border, cx)),
            };
        }
        let close = self
            .update_modal_button(Button::Close, text("updateModal.close", "Close"), modal, true, cx)
            .absolute()
            .top(px(14.))
            .right(px(14.))
            .size(px(24.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .hover(|button| button.bg(self.color("toolbar.hoverBackground")))
            .child(self.icon("close", 16., 16., self.color("icon.foreground")));
        let shadow = self.theme.color("widget.shadow").unwrap_or_default();
        let dialog = div()
            .id("update-modal")
            .debug_selector(|| "update-modal".into())
            .role(gpui::Role::Dialog)
            .aria_label(kind.heading())
            .relative()
            .w(px(480_f32.min(f32::from(viewport.width) - 32.)))
            .max_h(viewport.height - px(48.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(24.))
            .py(px(20.))
            .rounded(px(12.))
            .border_1()
            .border_color(border)
            .bg(self.color("editorWidget.background"))
            .shadow(vec![BoxShadow { color: shadow.into(), offset: point(px(0.), px(8.)), blur_radius: px(32.), spread_radius: px(0.), inset: false }])
            .text_color(self.color("foreground"))
            .text_size(px(13.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().flex().items_center().gap(px(8.)).pr(px(32.)).text_size(px(18.)).line_height(px(23.4)).font_weight(FontWeight::SEMIBOLD).child(icon).child(kind.heading()))
            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(format!("{} {version}", crate::product::name_short())))
            .child(div().text_color(description).child(meta))
            .children(notes_header)
            .child(notes)
            .when(kind == Kind::Busy, |dialog| dialog.child(self.update_modal_progress(border, description)))
            .child(actions)
            .child(close);
        Some(
            div()
                .id("update-modal-overlay")
                .absolute()
                .inset_0()
                // Nothing below the window takes the mouse.
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000080))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(dialog)
                .into_any_element(),
        )
    }

    /// `renderNotes`: the notes of the new version, else a sentence about the check.
    fn update_modal_text(&self, modal: &UpdateModal, description: Rgba, cx: &mut Context<Self>) -> Div {
        let sentence = |text: String, color: Rgba| div().my(px(12.)).text_color(color).child(text);
        let foreground = self.color("foreground");
        match modal.kind {
            Kind::Checking => return sentence(text("updateModal.checkingNotes", "Checking GitHub for a newer KnoxCoder release..."), foreground),
            Kind::UpToDate => {
                return sentence(text_with("updateModal.upToDateNotes", "{0} {1} is the latest GitHub release.", &[crate::product::name_short(), &crate::product::display_version()]), foreground);
            }
            Kind::Error => {
                let message = match &self.update_state {
                    State::Idle { error: Some(error), .. } if !error.is_empty() => text_with("updateModal.errorNotes", "KnoxCoder could not check GitHub for updates. {0}", &[error]),
                    _ => text("updateModal.errorNotesGeneric", "KnoxCoder could not check GitHub for updates. Try again later."),
                };
                return sentence(message, self.color("errorForeground"));
            }
            _ => {}
        }
        let blocks = match &modal.notes {
            Some((_, Notes::Loaded(blocks))) => blocks,
            Some((_, Notes::Missing)) => return sentence(text("updateModal.noNotes", "Release notes are not available for this version."), description),
            Some((_, Notes::Loading)) | None => return sentence(text("updateModal.loadingNotes", "Loading release notes..."), description),
        };
        let style = MarkdownStyle {
            font_size: 13.,
            line_height: 19.5,
            foreground,
            link_foreground: self.color("textLink.foreground"),
            action_handler: Some(open_notes_link),
            code_foreground: Some(self.color("textPreformat.foreground")),
            code_background: Some(self.color("textPreformat.background")),
            selectable: false,
            code_font: None,
        };
        // Two margins next to each other are as wide as the larger one, as in the browser.
        let mut column = div().flex().flex_col();
        let mut below: f32 = 0.;
        for (index, block) in blocks.iter().enumerate() {
            let id = format!("update-modal-note-{index}");
            let (above, own_below, element): (f32, f32, Div) = match block {
                Block::Heading(level, inline) if *level <= 3 => {
                    let size = if *level == 1 { 15. } else { 14. };
                    let heading = div().text_size(px(size)).line_height(px(size * 1.5)).font_weight(FontWeight::SEMIBOLD);
                    (12., 6., heading.child(self.markdown_inline(&id, inline, MarkdownStyle { font_size: size, line_height: size * 1.5, ..style }, cx)))
                }
                block => {
                    let margin = if matches!(block, Block::List { .. }) { 6. } else { 8. };
                    (margin, margin, self.markdown_blocks(&id, std::slice::from_ref(block), style, "", cx))
                }
            };
            column = column.child(element.mt(px(above.max(below))));
            below = own_below;
        }
        column.pb(px(below))
    }

    /// `renderProgressBox`: how much of the download is there, a bar that runs to and fro while that is not known.
    fn update_modal_progress(&self, border: Rgba, description: Rgba) -> Div {
        let foreground = self.color("foreground");
        let bar_color = self.color("button.background");
        let mut track = bar_color;
        track.a *= 0.25;
        let (label, size, percent) = match &self.update_state {
            State::Downloading { downloaded_bytes, total_bytes, .. } => {
                let size = total_bytes.map(|total| format!("{} / {}", format_bytes(*downloaded_bytes as f64), format_bytes(total as f64)));
                let percent = total_bytes.filter(|total| *total > 0).map(|total| (*downloaded_bytes as f32 / total as f32).clamp(0., 1.));
                (text("updateModal.progress.downloading", "Downloading..."), size, percent)
            }
            _ => (text("updateModal.progress.installing", "Installing..."), None, None),
        };
        let bar = div().absolute().top_0().h_full().rounded(px(3.)).bg(bar_color);
        let bar = match percent {
            Some(percent) => bar.left_0().w(relative(percent)).into_any_element(),
            None if self.is_motion_reduced() => bar.left_0().w(relative(0.3)).into_any_element(),
            None => bar
                .w(relative(0.3))
                .with_animation("update-modal-bar", Animation::new(Duration::from_millis(2400)).repeat(), |bar, delta| {
                    let there_and_back = 1. - (2. * delta - 1.).abs();
                    bar.left(relative(0.7 * gpui::ease_in_out(there_and_back)))
                })
                .into_any_element(),
        };
        let spinner = match self.is_motion_reduced() {
            true => self.icon("loading", 16., 16., foreground),
            false => self.spinning_icon("loading", 16., 16., "update-modal-progress-spin", |icon| icon.text_color(foreground)),
        };
        div()
            .debug_selector(|| "update-modal-progress".into())
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(16.))
            .py(px(12.))
            .border_1()
            .border_color(border)
            .rounded(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(div().flex().items_center().gap(px(8.)).child(spinner).child(label))
                    .children(size.map(|size| div().text_color(description).child(size))),
            )
            .child(div().relative().h(px(6.)).overflow_hidden().rounded(px(3.)).bg(track).child(bar))
    }

    /// One of the two filled buttons.
    fn update_modal_action(&self, button: Button, label: String, modal: &UpdateModal, enabled: bool, border: Rgba, cx: &mut Context<Self>) -> Stateful<Div> {
        let primary = button == Button::Primary;
        let (background, foreground, hover) = match primary {
            true => ("button.background", "button.foreground", "button.hoverBackground"),
            false => ("button.secondaryBackground", "button.secondaryForeground", "button.secondaryHoverBackground"),
        };
        let hover = self.color(hover);
        self.update_modal_button(button, label.clone(), modal, enabled, cx)
            .px(px(16.))
            .py(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(if primary { gpui::transparent_black().into() } else { border })
            .bg(self.color(background))
            .text_color(self.color(foreground))
            .font_weight(FontWeight::MEDIUM)
            .when(enabled, |button| button.hover(move |button| button.bg(hover)))
            .when(!enabled, |button| button.opacity(0.5))
            .child(label)
    }

    /// What all buttons of the window have in common: their name, the ring of the focus and the click.
    fn update_modal_button(&self, button: Button, label: String, modal: &UpdateModal, enabled: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = match button {
            Button::Close => "update-modal-close",
            Button::ViewRelease => "update-modal-view-release",
            Button::Skip => "update-modal-skip",
            Button::Later => "update-modal-later",
            Button::Primary => "update-modal-primary",
        };
        // `outline-offset: 2px`: the ring has a gap to the button.
        let ring = (modal.focused == Some(button)).then(|| div().absolute().inset(px(-4.)).rounded(px(10.)).border_1().border_color(self.color("focusBorder")));
        div()
            .id(id)
            .debug_selector(move || id.into())
            .role(gpui::Role::Button)
            .aria_label(label)
            .relative()
            .children(ring)
            .when(enabled, |element| element.cursor_pointer().on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| workbench.press_update_modal(button, window, cx))))
    }
}

/// `renderFooter`: the first button has the focus, unless nothing can be done but wait.
fn first_focus(kind: Kind) -> Option<Button> {
    (!matches!(kind, Kind::Busy | Kind::Checking)).then_some(Button::Primary)
}

fn update_url() -> &'static str {
    crate::product::get("updateUrl").as_str().unwrap_or_default()
}

/// Where View Release goes: the version's page, else the one of all releases.
fn release_page(version: &str) -> Option<String> {
    github_release::page_url(update_url(), version).or_else(|| crate::product::get("releaseNotesUrl").as_str().filter(|url| !url.is_empty()).map(str::to_owned))
}

/// A link of the notes. They come from the network, so a link that runs a command does nothing.
fn open_notes_link(workbench: &mut Workbench, target: &str, window: &mut Window, cx: &mut Context<Workbench>) {
    if target.starts_with("https:") || target.starts_with("http:") {
        workbench.open_markdown_link(target, window, cx);
    }
}

#[cfg(test)]
mod tests;
