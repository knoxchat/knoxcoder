//! The Extensions view as extensionsViewlet.ts and extensionsList.ts draw it (media/extensionsViewlet.css,
//! extension.css, extensionActions.css, extensionsWidgets.css): the search box with its clear and filter actions,
//! the views with their headers and count badges, and the 72px extension rows with icon, name, install count,
//! rating, description, publisher and action buttons.

use crate::nls::localize_key;
use gpui::{AnyElement, ClickEvent, Context, Div, FontWeight, MouseButton, MouseDownEvent, ScrollStrategy, Stateful, Window, div, img, prelude::*, px, uniform_list};
use serde_json::{Value, json};

use super::Workbench;
use super::input_box_view::{InputId, InputLook};
use super::extensions_view::{Pane, SEARCH_HEADER_HEIGHT};
use super::themes::ThemeType;
use super::view_panes::{PaneContainer, ViewPane};
use crate::extension_enablement::EnablementState;
use crate::extensions_model::{Extension, ExtensionState};
use crate::menus::{MenuAction, MenuId};

#[cfg(test)]
mod tests;

/// `EXTENSION_LIST_ELEMENT_HEIGHT`.
/// extensions.ts: the ExtensionContext groups ManageExtensionAction places among its own actions.
const THEME_ACTIONS_GROUP: &str = "_theme_";
const INSTALL_ACTIONS_GROUP: &str = "0_install";
const UPDATE_ACTIONS_GROUP: &str = "0_update";
const ROW_HEIGHT: f32 = 72.;

/// An action button of a row or of the extension editor.
pub(super) struct ButtonSpec {
    pub label: String,
    pub prominent: bool,
    pub command: &'static str,
    pub args: Vec<Value>,
    /// The dropdown of `ButtonWithDropDownExtensionAction`: its menu items, which run with the button's `args`.
    pub dropdown: Vec<MenuAction>,
}

impl Workbench {
    /// The Extensions view's title: "Extensions", or "Extensions: <view>" while one view shows.
    pub(super) fn extensions_title(&self) -> String {
        let container = crate::nls::localize_in(super::extensions_view::VIEWLET_ID, "Extensions");
        match self.extensions_viewlet.panes.as_slice() {
            [pane] => format!("{container}: {}", pane.descriptor.title),
            _ => container.into_owned(),
        }
    }

    /// The view's title actions: Refresh and the More Actions menu (extensions.contribution.ts `ViewContainerTitle`).
    pub(super) fn extensions_title_actions(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .gap(px(4.))
            .child(self.search_action("refresh", "workbench.extensions.action.refreshExtension", true, cx))
            .child(self.icon("ellipsis", 22., 16., self.foreground_or("icon.foreground")).id("extensions-more").rounded(px(4.)).cursor_pointer().hover(|action| action.bg(self.color("toolbar.hoverBackground"))).on_mouse_down(
                MouseButton::Left,
                cx.listener(|workbench, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let anchor = gpui::Bounds::new(event.position, gpui::size(px(0.), px(0.)));
                    workbench.show_context_menu_actions(workbench.extensions_more_actions(), &Default::default(), anchor, Vec::new(), window, cx);
                }),
            ))
    }

    /// The `ViewContainerTitle` menu of extensions.contribution.ts, groups in their order.
    fn extensions_more_actions(&self) -> Vec<MenuAction> {
        let command = |id: &str, title: &str| MenuAction::Command { id: id.into(), title: title.into(), enabled: true, checked: false, alt: None };
        let auto_update_on = self.auto_update_on();
        vec![
            command("workbench.extensions.action.checkForUpdates", &localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#checkForUpdates"), "Check for Extension Updates")),
            match auto_update_on {
                true => command("workbench.extensions.action.disableAutoUpdate", &localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#disableAutoUpdate"), "Disable Auto Update for Extensions")),
                false => command("workbench.extensions.action.enableAutoUpdate", &localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#enableAutoUpdate"), "Enable Auto Update for Extensions")),
            },
            command("workbench.extensions.action.updateAllExtensions", &localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#updateAll"), "Update All Extensions")),
            MenuAction::Separator,
            command("workbench.extensions.action.enableAll", &localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#enableAll"), "Enable All Extensions")),
            command("workbench.extensions.action.disableAll", &localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#disableAll"), "Disable All Installed Extensions")),
            MenuAction::Command { id: "extension.bisect.start".into(), title: localize_key(Some("vs/workbench/services/extensionManagement/browser/extensionBisect#title.start"), "Start Extension Bisect").into_owned(), enabled: self.extensions_viewlet.bisect.is_none(), checked: false, alt: None },
            MenuAction::Separator,
            command("workbench.extensions.action.installVSIX", &localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#InstallFromVSIX"), "Install from VSIX...")),
            command(super::manage_stores::MANAGE_STORES, "Manage Stores..."),
        ]
    }

    /// The viewlet's body: the search header, then the views as the panes of its `ViewPaneContainer`. A single view
    /// merges with the container (`mergeViewWithContainerWhenSingleView`): no header, always expanded.
    pub(super) fn extensions_view(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let panes = &self.extensions_viewlet.panes;
        let list_focused = self.extensions_viewlet.list_focus.is_focused(window);
        let body = div().id("extensions-panes").debug_selector(|| "extensions-panes".into()).track_focus(&self.extensions_viewlet.list_focus).flex_1().min_h_0().flex().flex_col();
        let body = match panes.as_slice() {
            [] => body,
            [pane] => body.children(self.extensions_pane_body(0, pane, list_focused, cx)),
            _ => {
                let view_panes = panes.iter().enumerate().map(|(index, pane)| ViewPane {
                    id: pane.descriptor.id,
                    title: pane.descriptor.title.to_string(),
                    description: None,
                    actions: self.extensions_pane_actions(pane, cx),
                    draws_more: false,
                    // extensionsViews.ts: `showActions: ViewPaneShowActions.Always`.
                    show_actions: true,
                    body: self.extensions_pane_body(index, pane, list_focused, cx).unwrap_or_else(|| div().into_any_element()),
                });
                let ids = self.panes(PaneContainer::Extensions).view.as_ref().expect("panes are laid out before they draw").ids().to_vec();
                let ordered = self.ordered_panes(&ids, view_panes.collect(), window, cx);
                body.child(self.pane_view_element(PaneContainer::Extensions, ordered, window, cx))
            }
        };
        div().flex_1().min_h_0().flex().flex_col().child(self.extensions_search_header(window, cx)).child(body)
    }

    /// The view's `view/title` navigation actions (extensions.contribution.ts): Update All Extensions while there are
    /// updates (the `.disabled` item is `display: none`), Install and Configure for the workspace recommendations.
    fn extensions_pane_actions(&self, pane: &Pane, cx: &mut Context<Self>) -> Option<AnyElement> {
        match pane.descriptor.id {
            "workbench.views.extensions.searchOutdated" if !pane.extensions.is_empty() => {
                let command = "workbench.extensions.action.updateAllExtensions";
                // actionbar.css `.action-label` of an action without an icon: its title, 11px, 3px padding.
                let label = div().id(command).px(px(3.)).rounded(px(4.)).text_size(px(11.)).cursor_pointer().hover(|label| label.bg(self.color("toolbar.hoverBackground"))).child(localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#updateAll"), "Update All Extensions").into_owned()).on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    drop(workbench.execute_command(command, Vec::new(), window, cx));
                }));
                Some(div().flex().child(label).into_any_element())
            }
            "workbench.views.extensions.workspaceRecommendations" => {
                let install = self.search_action("cloud-download", "workbench.extensions.action.installWorkspaceRecommendedExtensions", true, cx);
                let configure = self.search_action("edit", "workbench.extensions.action.configureWorkspaceFolderRecommendedExtensions", true, cx);
                Some(div().flex().child(install).child(configure).into_any_element())
            }
            _ => None,
        }
    }

    /// The count badge after a view's header title, except Popular's (`hideBadge`).
    pub(super) fn extensions_view_badge(&self, id: &str) -> Option<Div> {
        let pane = self.extensions_viewlet.panes.iter().find(|pane| pane.descriptor.id == id)?;
        (id != "workbench.views.extensions.popular").then(|| self.count_badge(pane.extensions.len()))
    }

    /// extensionsViewlet.css `.header`: 41px, the 28px search box with its clear and filter actions inside.
    fn extensions_search_header(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let viewlet = &self.extensions_viewlet;
        let focused = viewlet.search_focus.is_focused(window);
        let border = if focused { self.color("focusBorder") } else { self.theme.color("input.border").unwrap_or(self.color("input.background")) };
        let placeholder = Some(localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#searchExtensions"), "Search Extensions in Marketplace").into_owned());
        let has_value = !viewlet.search.value.is_empty();
        let clear = self.search_action("clear-all", "workbench.extensions.action.clearExtensionsSearchResults", has_value, cx);
        let filter = self.icon("filter", 22., 16., self.foreground_or("icon.foreground")).id("extensions-filter").rounded(px(4.)).cursor_pointer().hover(|action| action.bg(self.color("toolbar.hoverBackground"))).on_mouse_down(
            MouseButton::Left,
            cx.listener(|workbench, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                let anchor = gpui::Bounds::new(event.position, gpui::size(px(0.), px(0.)));
                let actions = extensions_filter_actions(&workbench.stores);
                workbench.show_context_menu_actions(actions, &Default::default(), anchor, Vec::new(), window, cx);
            }),
        );
        let input = div()
            .relative()
            .h(px(28.))
            .flex()
            .items_center()
            .pl(px(6.))
            .pr(px(2.))
            .border_1()
            .rounded(px(4.))
            .bg(self.color("input.background"))
            .border_color(border)
            .text_color(self.foreground_or("input.foreground"))
            .child(div().flex_1().min_w_0().h_full().flex().child(self.input_text(InputId::ExtensionsSearch, InputLook { password: false, placeholder, focused }, cx)))
            .child(div().flex().gap(px(2.)).child(clear).child(filter));
        // Modern UI padding.css: 4px 8px around the 28px box.
        div().h(px(SEARCH_HEADER_HEIGHT)).flex_none().py(px(4.)).px(px(8.)).child(input)
    }

    /// A view's body: a row per store that failed, then its list, its message or nothing while it loads.
    fn extensions_pane_body(&self, index: usize, pane: &Pane, list_focused: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let content = match () {
            _ if !pane.extensions.is_empty() => Some(self.extensions_list(index, pane, list_focused, cx)),
            _ if pane.loading => None,
            _ => pane.message.as_ref().map(|(_, message)| {
                let manage = pane.no_stores.then(|| self.text_link("manage-stores", "Manage Stores", cx.listener(|workbench, _: &ClickEvent, window, cx| drop(workbench.execute_command(super::manage_stores::MANAGE_STORES, Vec::new(), window, cx)))));
                div().flex_1().child(self.pane_message_line().child(message.clone()).children(manage.map(|link| link.ml(px(4.))))).into_any_element()
            }),
        };
        if !pane.stores.iter().any(|paging| paging.error.is_some()) {
            return content;
        }
        let mut body = div().flex_1().min_h_0().flex().flex_col();
        for paging in pane.stores.iter().filter(|paging| paging.error.is_some()) {
            let store = &paging.store;
            let retry = {
                let store = store.clone();
                self.text_link(gpui::SharedString::from(format!("retry-store-{store}")), "Retry", cx.listener(move |workbench, _: &ClickEvent, _, cx| workbench.retry_store(index, &store, cx)))
            };
            let name = self.stores.get(store).map_or(store.as_str(), |store| store.name.as_str());
            body = body.child(self.pane_message_line().flex_none().child(format!("{name}: couldn't connect.")).child(retry.ml(px(4.))));
        }
        Some(body.children(content).into_any_element())
    }

    /// A line of a view's message (extensionsViews.ts `.message`).
    fn pane_message_line(&self) -> Div {
        div().pt(px(5.)).pr(px(9.)).pb(px(5.)).pl(px(20.)).flex().cursor_default().text_color(self.foreground_or("sideBar.foreground"))
    }

    /// A link of a view's message, in `textLink.foreground`.
    fn text_link(&self, id: impl Into<gpui::ElementId>, label: &str, on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static) -> Stateful<Div> {
        let hover = self.color("textLink.activeForeground");
        div().id(id).cursor_pointer().text_color(self.color("textLink.foreground")).hover(move |link| link.text_color(hover)).child(label.to_owned()).on_click(on_click)
    }

    /// countBadge.ts under Modern UI (padding.css, roundedCorners.css, fontRamp.css): 19px circle, 10px text.
    fn count_badge(&self, count: usize) -> Div {
        div()
            .ml(px(4.))
            .mr(px(6.))
            .min_w(px(19.))
            .h(px(19.))
            .px(px(6.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(10.))
            .bg(self.color("badge.background"))
            .text_color(self.color("badge.foreground"))
            .when_some(self.theme.color("contrastBorder"), |badge, border| badge.border_1().border_color(border))
            .child(count.to_string())
    }

    fn extensions_list(&self, index: usize, pane: &Pane, list_focused: bool, cx: &mut Context<Self>) -> AnyElement {
        let count = pane.extensions.len();
        let list = uniform_list(
            ("extensions-list", index),
            count,
            cx.processor(move |workbench, range: std::ops::Range<usize>, window, cx| {
                let end = range.end;
                let view = window.current_view();
                let rows: Vec<AnyElement> = range.map(|row| workbench.extension_row(index, row, list_focused, view, cx)).collect();
                if end + 5 >= workbench.extensions_viewlet.panes[index].extensions.len() {
                    workbench.load_next_extensions_page(index, cx);
                }
                rows
            }),
        )
        .track_scroll(&pane.scroll)
        .size_full();
        let handle = pane.scroll.0.borrow().base_handle.clone();
        div().relative().flex_1().min_h_0().child(list).child(self.scrollable_layer(pane.descriptor.id, &handle, cx)).into_any_element()
    }

    /// extensionsList.ts `Renderer`: the row of one extension.
    fn extension_row(&mut self, pane_index: usize, row: usize, list_focused: bool, view: gpui::EntityId, cx: &mut Context<Self>) -> AnyElement {
        let extension = self.extensions_viewlet.panes[pane_index].extensions[row].clone();
        let icon_url = extension.gallery.as_ref().and_then(|gallery| gallery.icon.as_ref()).map(|icon| icon.uri.clone());
        if let (None, Some(url)) = (extension_local_icon(&extension), &icon_url) {
            self.request_extension_icon(url, view, cx);
        }
        let key = (pane_index, row);
        let viewlet = &self.extensions_viewlet;
        let is_focused = viewlet.focused == Some(key);
        let is_selected = viewlet.selected == Some(key);
        let (selection, selection_foreground) = match list_focused {
            true => (self.color("list.activeSelectionBackground"), self.theme.color("list.activeSelectionForeground")),
            false => (self.color("list.inactiveSelectionBackground"), self.theme.color("list.inactiveSelectionForeground")),
        };
        // `.context-menu-visible .monaco-list.last-focused`: the list's context menu keeps the focused row outlined.
        let outlined = list_focused || self.context_menu.as_ref().is_some_and(|menu| menu.focus_to_return.as_ref() == Some(&self.extensions_viewlet.list_focus));
        let focus_outline = self.theme.color("list.focusOutline").or(self.theme.color("focusBorder")).filter(|_| outlined && is_focused);
        let disabled = extension.state == ExtensionState::Installed && !extension.enablement.is_enabled();
        let description_color = if is_selected || self.theme.kind.is_high_contrast() { None } else { Some(self.color("descriptionForeground")) };
        let mut header = div().h(px(20.)).flex().items_center().pr(px(10.)).overflow_hidden().child(
            div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().font_weight(FontWeight::SEMIBOLD).child(extension.display_name().to_owned()),
        );
        if extension.state == ExtensionState::Uninstalled {
            header = header.children(self.install_count_small(&extension)).children(self.rating_small(&extension));
        }
        header = header.children(self.activation_time(&extension));
        let description = match extension.gallery.as_ref().filter(|gallery| !gallery.localized_languages.is_empty()) {
            Some(gallery) => gallery.localized_languages.iter().map(|name| capitalize(name)).collect::<Vec<_>>().join(", "),
            None => extension.description().to_owned(),
        };
        // extension.css: the description's `line-height: normal` is 15px at 13px, and the footer's 24px height leaves out its 2px padding (content-box).
        let description = div().pr(px(8.)).line_height(px(15.)).overflow_hidden().whitespace_nowrap().text_ellipsis().when_some(description_color, |text, color| text.text_color(color)).child(description);
        let publisher = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_size(px(11.))
            .font_weight(FontWeight::SEMIBOLD)
            .when(!is_selected, |text| text.text_color(if disabled { self.color("disabledForeground") } else { self.color("descriptionForeground") }))
            .child(row_publisher(&self.stores, &extension));
        let footer = div().h(px(26.)).pt(px(2.)).pr(px(2.)).flex().items_center().justify_end().overflow_hidden().child(publisher).child(self.extension_actions(&extension, false, cx));
        let icon = self.extension_icon(&extension, 36.).mr(px(16.));
        let bookmark = self.pre_release_bookmark(&extension);
        let row_element = div()
            .id(("extension-row", pane_index * 100_000 + row))
            .cursor_pointer()
            .relative()
            .size_full()
            .pl(px(16.))
            .flex()
            .rounded(px(4.))
            .when(disabled && !is_selected, |row| row.text_color(self.color("disabledForeground")))
            .when(!is_focused && !is_selected, |row| row.hover(|row| row.bg(self.color("list.hoverBackground"))))
            .when(is_focused && !is_selected && list_focused, |row| row.when_some(self.theme.color("list.focusBackground"), |row, color| row.bg(color)))
            .when(is_selected, |row| row.bg(selection).when_some(selection_foreground, |row, color| row.text_color(color)))
            .when_some(focus_outline, |row, color| row.child(div().absolute().inset_0().rounded(px(4.)).border_1().border_color(color)))
            .child(div().flex().items_center().child(icon.when(disabled, |icon| icon.opacity(0.5))))
            .child(div().flex_1().min_w_0().flex().flex_col().justify_center().overflow_hidden().child(header).child(description).child(footer))
            .children(bookmark.map(|bookmark| bookmark.absolute().top_0().left_0()))
            .on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| {
                workbench.extensions_viewlet.focused = Some(key);
                workbench.extensions_viewlet.selected = Some(key);
                window.focus(&workbench.extensions_viewlet.list_focus.clone(), cx);
                if let Some(extension) = workbench.extensions_viewlet.panes.get(key.0).and_then(|pane| pane.extensions.get(key.1)).cloned() {
                    workbench.open_extension_editor(extension, true, window, cx);
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                    workbench.extensions_viewlet.focused = Some(key);
                    window.focus(&workbench.extensions_viewlet.list_focus.clone(), cx);
                    let Some(extension) = workbench.extensions_viewlet.panes.get(key.0).and_then(|pane| pane.extensions.get(key.1)).cloned() else { return };
                    workbench.show_manage_extension_menu(extension, false, event.position, window, cx);
                }),
            );
        div().w_full().h(px(ROW_HEIGHT)).px(px(self.pane_row_inset())).flex().child(row_element).into_any_element()
    }

    /// `ExtensionIconWidget`: the installed icon, else the gallery's, else the default codicon.
    pub(super) fn extension_icon(&self, extension: &Extension, size: f32) -> Div {
        let frame = div().size(px(size)).flex_none().flex().items_center().justify_center();
        if let Some(path) = extension_local_icon(extension) {
            return frame.child(img(path).size(px(size)).rounded(px(2.)));
        }
        let url = extension.gallery.as_ref().and_then(|gallery| gallery.icon.as_ref()).map(|icon| icon.uri.as_str());
        if let Some(Some(image)) = url.and_then(|url| self.extensions_viewlet.icons.get(url)) {
            return frame.child(img(image.clone()).size(px(size)).rounded(px(2.)));
        }
        // extensionsWorkbenchService.ts `defaultIconUrl` for themes and languages, else the extensions codicon.
        let manifest = extension.local.as_ref().map(|local| &local.description);
        let default = manifest.and_then(|manifest| {
            let media = self.app_root.join("src/vs/workbench/contrib/extensions/browser/media");
            let contributes = &manifest["contributes"];
            match () {
                _ if !extension.is_builtin() => None,
                _ if contributes["themes"].as_array().is_some_and(|themes| !themes.is_empty()) => Some(media.join("theme-icon.png")),
                _ if contributes["grammars"].as_array().is_some_and(|grammars| !grammars.is_empty()) => Some(media.join("language-icon.svg")),
                _ => None,
            }
        });
        match default {
            Some(path) => frame.child(img(path).size(px(size))),
            None => frame.child(self.icon("extensions", size, size, self.foreground_or("icon.foreground"))),
        }
    }

    /// `PreReleaseBookmarkWidget`: a 16px corner mark with the versions codicon.
    fn pre_release_bookmark(&self, extension: &Extension) -> Option<Div> {
        let shown = match extension.state {
            ExtensionState::Installed => extension.pre_release(),
            _ => extension.gallery.as_ref().is_some_and(|gallery| gallery.has_pre_release_version),
        };
        if !shown {
            return None;
        }
        let high_contrast = self.theme.kind.is_high_contrast();
        let (background, foreground) = match high_contrast {
            true => (self.color("editor.background"), self.color("contrastBorder")),
            false => (self.color("extensionIcon.preReleaseForeground"), gpui::rgb(0xffffff)),
        };
        Some(
            div()
                .size(px(16.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_tl(px(4.))
                .rounded_br(px(4.))
                .bg(background)
                .when(high_contrast, |mark| mark.border_1().border_color(foreground))
                .child(self.icon("versions", 12., 12., foreground)),
        )
    }

    /// `InstallCountWidget` small: the cloud-download codicon and 9.4M, 36K or the count.
    fn install_count_small(&self, extension: &Extension) -> Option<Div> {
        let count = extension.install_count().filter(|count| *count > 0.)?;
        let label = match count {
            count if count > 1_000_000. => format!("{}M", (count / 100_000.).floor() / 10.),
            count if count > 1000. => format!("{}K", (count / 1000.).floor()),
            count => format!("{count}"),
        };
        let foreground = self.foreground_or("sideBar.foreground");
        Some(div().ml_auto().mr(px(6.)).flex().items_center().text_size(px(11.)).child(self.icon("cloud-download", 16., 16., foreground).mr(px(2.))).child(label))
    }

    /// `ExtensionRuntimeStatusWidget`: the history codicon and the activation time of an activated extension.
    fn activation_time(&self, extension: &Extension) -> Option<Div> {
        let activation = crate::perf::activation(&extension.identifier().id)?;
        let foreground = self.foreground_or("sideBar.foreground");
        let time = format!("{}ms", activation.code_loading + activation.activate_call);
        let selector = format!("activation-time {} {time}", extension.identifier().id);
        Some(div().debug_selector(move || selector).ml(px(2.)).flex().items_center().text_size(px(11.)).child(self.icon("history", 16., 16., foreground).mr(px(2.))).child(time))
    }

    /// `RatingsWidget` small: one star and the rating rounded to halves, when someone rated it.
    fn rating_small(&self, extension: &Extension) -> Option<Div> {
        let rating = extension.rating()?;
        if extension.rating_count().unwrap_or(0.) == 0. {
            return None;
        }
        let rating = (rating * 2.).round() / 2.;
        let star = self.color("extensionIcon.starForeground");
        Some(div().flex().items_center().text_size(px(10.4)).child(self.icon("star-full", 16., 16., star).mr(px(2.))).child(format!("{rating}")))
    }

    /// The row's or the editor's action bar: status labels, Update, the install dropdown, Installing, and the
    /// Manage gear (extensionsList.ts `actions`).
    pub(super) fn extension_actions(&self, extension: &Extension, in_editor: bool, cx: &mut Context<Self>) -> Div {
        let mut bar = div().flex().items_center().flex_none();
        for button in self.extension_buttons(extension, in_editor) {
            bar = bar.child(self.extension_button(button, 16., cx).ml(px(6.)));
        }
        if extension.state == ExtensionState::Installed && !in_editor {
            let id = extension.identifier().id;
            let gear = self
                .icon("gear", 20., 16., self.foreground_or("icon.foreground"))
                .id(gpui::SharedString::from(format!("manage-{id}")))
                .ml(px(6.))
                .mt(px(2.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|gear| gear.bg(self.color("toolbar.hoverBackground")))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let Some(extension) = workbench.find_extension(&id) else { return };
                        workbench.show_manage_extension_menu(extension, false, event.position, window, cx);
                    }),
                );
            bar = bar.child(gear);
        }
        bar
    }

    /// The label buttons an extension shows in its current state, primary first.
    pub(super) fn extension_buttons(&self, extension: &Extension, in_editor: bool) -> Vec<ButtonSpec> {
        let id = extension.identifier().id;
        let button = |label: std::borrow::Cow<'static, str>, prominent: bool, command: &'static str, args: Vec<Value>| ButtonSpec { label: label.into(), prominent, command, args, dropdown: Vec::new() };
        let mut buttons = Vec::new();
        match extension.state {
            ExtensionState::Uninstalled => {
                let has_pre_release = extension.gallery.as_ref().is_some_and(|gallery| gallery.has_pre_release_version);
                buttons.push(install_dropdown(id, has_pre_release, extension.store()));
            }
            ExtensionState::Installing => buttons.push(button(localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#installing"), "Installing"), false, "", Vec::new())),
            ExtensionState::Uninstalling => buttons.push(button(localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#Uninstalling"), "Uninstalling"), false, "", Vec::new())),
            ExtensionState::Installed => {
                if extension.restart_required && !extension.is_builtin() {
                    buttons.push(button(localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#restart extensions"), "Restart Extensions"), true, "workbench.action.restartExtensionHost", Vec::new()));
                }
                if super::knox::is_extension(&id) && self.knox_waits_for_reload(extension.enablement.is_enabled()) {
                    buttons.push(button(localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#reload window"), "Reload Window"), true, "workbench.action.reloadWindow", Vec::new()));
                }
                if extension.outdated() && extension.enablement.is_enabled() {
                    let label = if in_editor { crate::nls::localize_args("vs/workbench/contrib/extensions/browser/extensionsActions#update to", "Update to v{0}", &[extension.latest_version()]) } else { localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#update"), "Update").into_owned() };
                    buttons.push(ButtonSpec { label, prominent: true, command: "extensions.update", args: vec![json!(id)], dropdown: Vec::new() });
                }
                if in_editor {
                    buttons.extend(self.enablement_buttons(extension));
                    if !extension.is_builtin() {
                        buttons.push(button(localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#uninstallAction"), "Uninstall"), false, "extensions.uninstall", vec![json!(id)]));
                    }
                }
            }
        }
        buttons
    }

    /// The editor's Enable and Disable dropdown buttons (`EnableDropDownAction`, `DisableDropDownAction`).
    fn enablement_buttons(&self, extension: &Extension) -> Vec<ButtonSpec> {
        let id = json!(extension.identifier().id);
        let has_workspace = self.folder.is_some();
        let command = |command: &str, title: std::borrow::Cow<'static, str>| MenuAction::Command { id: command.into(), title: title.into(), enabled: true, checked: false, alt: None };
        match extension.enablement {
            EnablementState::DisabledGlobally | EnablementState::DisabledWorkspace => {
                let mut dropdown = Vec::new();
                if has_workspace {
                    dropdown.push(command("extensions.enableForWorkspace", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#enableForWorkspaceAction"), "Enable (Workspace)")));
                }
                vec![ButtonSpec { label: localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#enableGloballyAction"), "Enable").into_owned(), prominent: false, command: "extensions.enableGlobally", args: vec![id], dropdown }]
            }
            EnablementState::EnabledGlobally | EnablementState::EnabledWorkspace if !extension.is_language_pack() => {
                let mut dropdown = Vec::new();
                if has_workspace {
                    dropdown.push(command("extensions.disableForWorkspace", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#disableForWorkspaceAction"), "Disable (Workspace)")));
                }
                vec![ButtonSpec { label: localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#disableGloballyAction"), "Disable").into_owned(), prominent: false, command: "extensions.disableGlobally", args: vec![id], dropdown }]
            }
            _ => Vec::new(),
        }
    }

    /// actionbar.css `.action-label` 11px text; extensionActions.css `.extension-action.label` 5px padding, 14px line
    /// (16px in list rows, extension.css), extensionButton colors; a dropdown half after a separator.
    pub(super) fn extension_button(&self, button: ButtonSpec, line_height: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let (background, foreground, hover) = match button.prominent {
            true => (self.theme.color("extensionButton.prominentBackground"), self.foreground_or("extensionButton.prominentForeground"), self.theme.color("extensionButton.prominentHoverBackground")),
            false => (self.theme.color("extensionButton.background"), self.foreground_or("extensionButton.foreground"), self.theme.color("extensionButton.hoverBackground")),
        };
        let border = self.theme.color("extensionButton.border");
        let enabled = !button.command.is_empty();
        let has_dropdown = !button.dropdown.is_empty();
        let command = button.command;
        let args = button.args.clone();
        let label = div()
            .id(gpui::SharedString::from(format!("extension-button-{}-{}", button.label, args.first().and_then(Value::as_str).unwrap_or_default())))
            .px(px(5.))
            .text_size(px(11.))
            .line_height(px(line_height))
            .whitespace_nowrap()
            .max_w(px(150.))
            .overflow_hidden()
            .text_ellipsis()
            .when(enabled, |label| label.cursor_pointer().when_some(hover, |label, hover| label.hover(move |label| label.bg(hover))))
            .child(button.label.clone())
            .on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                if !command.is_empty() {
                    drop(workbench.execute_command(command, args.clone(), window, cx));
                }
            }));
        let mut container = div()
            .id(gpui::SharedString::from(format!("extension-action-{}-{}", button.label, button.args.first().and_then(Value::as_str).unwrap_or_default())))
            .flex()
            .items_center()
            .rounded(px(4.))
            .overflow_hidden()
            .text_color(foreground)
            .when_some(background, |button, background| button.bg(background))
            .border_1()
            .border_color(border.unwrap_or(gpui::transparent_black().into()))
            .child(label);
        if has_dropdown {
            let separator = self.theme.color("extensionButton.separator").unwrap_or(foreground);
            let dropdown = button.dropdown;
            let args = button.args;
            container = container.child(div().w(px(1.)).h(px(10.)).bg(separator)).child(
                self.icon("chevron-down", 18., 16., foreground).id("extension-dropdown").cursor_pointer().when_some(hover, |icon, hover| icon.hover(move |icon| icon.bg(hover))).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let anchor = gpui::Bounds::new(event.position, gpui::size(px(0.), px(0.)));
                        workbench.show_context_menu_actions(dropdown.clone(), &Default::default(), anchor, args.clone(), window, cx);
                    }),
                ),
            );
        }
        container
    }

    /// `ManageExtensionAction`: enablement, auto update, install and uninstall, then the extension context menu; its
    /// Install asks the store of the extension it was opened on.
    pub(super) fn show_manage_extension_menu(&mut self, extension: Extension, in_editor: bool, position: gpui::Point<gpui::Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.extensions_viewlet.menu_store = extension.store().map(|store| (extension.identifier().id, store.to_owned()));
        let actions = self.manage_extension_actions(&extension, in_editor, window);
        let anchor = gpui::Bounds::new(position, gpui::size(px(0.), px(0.)));
        self.show_context_menu_actions(actions, &Default::default(), anchor, vec![json!(extension.identifier().id)], window, cx);
    }

    /// extensionsActions.ts `getContextMenuActionsGroups`: the keys `MenuId.ExtensionContext` is read with, those the
    /// port can tell.
    fn extension_context(&self, extension: &Extension, in_editor: bool, window: &Window) -> crate::contextkey::KeyContext {
        let manifest = extension.local.as_ref().map(|local| &local.description["contributes"]);
        let contributes = |key: &str| manifest.is_some_and(|contributes| !contributes[key].is_null());
        let status = match extension.state {
            ExtensionState::Installing => "installing",
            ExtensionState::Installed => "installed",
            ExtensionState::Uninstalling => "uninstalling",
            ExtensionState::Uninstalled => "uninstalled",
        };
        let mut context = self.key_context(window);
        let id = extension.identifier().id;
        let has_themes = |theme_type| !self.extension_themes(theme_type, &id).is_empty();
        context.insert("inExtensionEditor".into(), json!(in_editor));
        context.insert("extensionHasColorThemes".into(), json!(has_themes(ThemeType::Color)));
        context.insert("extensionHasFileIconThemes".into(), json!(has_themes(ThemeType::FileIcon)));
        context.insert("extensionHasProductIconThemes".into(), json!(has_themes(ThemeType::ProductIcon)));
        context.insert("extension".into(), json!(id));
        context.insert("isBuiltinExtension".into(), json!(extension.is_builtin()));
        context.insert("isGalleryExtension".into(), json!(extension.store().is_some() || extension.identifier().uuid.is_some()));
        // The port has no `extensions.allowed` policy nor a malicious or deprecated list, so every extension is allowed.
        context.insert("isExtensionAllowed".into(), json!(true));
        context.insert("isPreReleaseExtensionAllowed".into(), json!(true));
        context.insert("extensionDisallowInstall".into(), json!(false));
        context.insert("isWorkspaceScopedExtension".into(), json!(false));
        if let Some(local) = &extension.local {
            context.insert("extensionSource".into(), local.description["__metadata"]["source"].clone());
            context.insert("isDefaultApplicationScopedExtension".into(), json!(extension.is_language_pack()));
            context.insert("isApplicationScopedExtension".into(), json!(local.description["isApplicationScoped"] == true));
        }
        // extensionGalleryManifestService.ts: the signing capability of the extension's store.
        let signing = extension.store().and_then(|store| self.stores.get(store)).and_then(exthost::stores::Store::signing);
        context.insert("galleryAllPublicRepositorySigned".into(), json!(signing.is_some_and(|signing| signing.all_public_repository_signed)));
        context.insert("galleryAllPrivateRepositorySigned".into(), json!(signing.is_some_and(|signing| signing.all_private_repository_signed)));
        context.insert("extensionIsUnsigned".into(), json!(extension.gallery.as_ref().is_some_and(|gallery| !gallery.is_signed)));
        context.insert("extensionIsPrivate".into(), json!(extension.gallery.as_ref().is_some_and(|gallery| gallery.private)));
        let local_has_pre_release = extension.local.as_ref().is_some_and(|local| local.description["__metadata"]["hasPreReleaseVersion"] == true);
        context.insert("extensionHasPreReleaseVersion".into(), json!(extension.gallery.as_ref().is_some_and(|gallery| gallery.has_pre_release_version) || local_has_pre_release));
        // Workspace recommendations are the only recommendations the port has (`getAllRecommendationsWithReason`).
        let lower = id.to_lowercase();
        let workspace_recommended = self.workspace_recommendations().contains(&lower);
        context.insert("isExtensionRecommended".into(), json!(workspace_recommended));
        context.insert("isExtensionWorkspaceRecommended".into(), json!(workspace_recommended));
        let ignored = crate::extension_recommendations::parse_ignored(self.profile_storage.lock().unwrap().get(crate::extension_recommendations::IGNORED_RECOMMENDATIONS_KEY));
        context.insert("isUserIgnoredRecommendation".into(), json!(ignored.contains(&lower)));
        context.insert("installedExtensionIsOptedToPreRelease".into(), json!(extension.local.is_some() && extension.pre_release()));
        context.insert("galleryExtensionIsPreReleaseVersion".into(), json!(extension.gallery.as_ref().is_some_and(|gallery| gallery.is_pre_release_version)));
        context.insert("galleryExtensionHasPreReleaseVersion".into(), json!(extension.gallery.as_ref().is_some_and(|gallery| gallery.has_pre_release_version)));
        // extensionsActions.ts `getContextMenuActionsGroups`: `extension.url`, the gallery's `detailsLink`.
        context.insert("extensionHasGalleryLink".into(), json!(extension.gallery.as_ref().is_some_and(|gallery| !gallery.detail_link.is_empty())));
        context.insert("extensionHasConfiguration".into(), json!(contributes("configuration")));
        context.insert("extensionHasKeybindings".into(), json!(contributes("keybindings")));
        context.insert("extensionHasCommands".into(), json!(contributes("commands")));
        context.insert("isExtensionEnabled".into(), json!(extension.enablement.is_enabled()));
        context.insert("extensionStatus".into(), json!(status));
        context
    }

    pub(super) fn manage_extension_actions(&self, extension: &Extension, in_editor: bool, window: &Window) -> Vec<MenuAction> {
        let command = |id: &str, title: &str| MenuAction::Command { id: id.into(), title: title.into(), enabled: true, checked: false, alt: None };
        let context = self.extension_context(extension, in_editor, window);
        let menu = |keep: &dyn Fn(&str) -> bool| crate::menus::menu_group_actions(&self.menus, MenuId::ExtensionContext, &context, keep);
        let installed = extension.state == ExtensionState::Installed;
        let gallery = extension.gallery.is_some();
        let has_workspace = self.folder.is_some();
        let mut groups: Vec<Vec<MenuAction>> = vec![menu(&|group| group == THEME_ACTIONS_GROUP)];
        let mut update = Vec::new();
        let mut install = menu(&|group| group == INSTALL_ACTIONS_GROUP);
        if installed {
            // extensionsActions.ts `ManageExtensionAction.getActionGroups`: the enablement, Install Specific Version and
            // Uninstall actions always show, disabled where their `update()` disables them.
            let identifier = extension.identifier();
            let can_change = self.can_change_enablement(&identifier.id);
            let can_change_workspace = can_change && has_workspace;
            let user_enabled = matches!(extension.enablement, EnablementState::EnabledGlobally | EnablementState::EnabledWorkspace);
            let action = |id: &str, title: &str, enabled: bool| MenuAction::Command { id: id.into(), title: title.into(), enabled, checked: false, alt: None };
            groups.push(vec![
                action("extensions.enableGlobally", &localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#enableGloballyAction"), "Enable"), self.is_disabled_globally(&identifier) && can_change),
                action("extensions.enableForWorkspace", &localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#enableForWorkspaceAction"), "Enable (Workspace)"), !extension.enablement.is_enabled() && can_change_workspace),
            ]);
            groups.push(vec![
                action("extensions.disableGlobally", &localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#disableGloballyAction"), "Disable"), extension.running && user_enabled && can_change),
                action("extensions.disableForWorkspace", &localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#disableForWorkspaceAction"), "Disable (Workspace)"), extension.running && has_workspace && user_enabled && can_change_workspace),
            ]);
            if !extension.is_builtin() {
                let checked = self.is_auto_update_enabled_for(extension);
                update.push(MenuAction::Command { id: "workbench.extensions.action.toggleAutoUpdateForExtension".into(), title: localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#enableAutoUpdateLabel"), "Auto Update").into_owned(), enabled: true, checked, alt: None });
            }
            let another_version = !extension.is_builtin() && (extension.store().is_some() || identifier.uuid.is_some());
            install.push(action("workbench.extensions.action.install.anotherVersion", &localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#install another version"), "Install Specific Version..."), another_version));
            install.push(action("extensions.uninstall", &localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#uninstallAction"), "Uninstall"), !extension.is_builtin()));
        } else if extension.state == ExtensionState::Uninstalled && gallery && !extension.gallery.as_ref().is_some_and(|gallery| needs_install_anyway(&self.stores, gallery)) {
            install.insert(0, command("extensions.install", &localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#install"), "Install")));
        }
        update.extend(menu(&|group| group == UPDATE_ACTIONS_GROUP));
        groups.push(update);
        groups.push(install);
        groups.push(menu(&|group| ![THEME_ACTIONS_GROUP, UPDATE_ACTIONS_GROUP, INSTALL_ACTIONS_GROUP].contains(&group)));
        let mut actions = Vec::new();
        for group in groups.into_iter().filter(|group| !group.is_empty()) {
            if !actions.is_empty() {
                actions.push(MenuAction::Separator);
            }
            actions.extend(group);
        }
        actions
    }

    /// Up, Down, Home, End and Enter in the focused list (listWidget.ts), across the views.
    pub(super) fn move_extensions_focus(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let rows: Vec<(usize, usize)> = self.extensions_viewlet.panes.iter().enumerate().filter(|(_, pane)| self.view_pane_expanded(PaneContainer::Extensions, pane.descriptor.id)).flat_map(|(index, pane)| (0..pane.extensions.len()).map(move |row| (index, row))).collect();
        if rows.is_empty() {
            return;
        }
        let current = self.extensions_viewlet.focused.and_then(|focused| rows.iter().position(|row| *row == focused));
        let next = match (current, delta) {
            (None, _) => 0,
            (Some(_), isize::MIN) => 0,
            (Some(_), isize::MAX) => rows.len() - 1,
            (Some(current), delta) => (current as isize + delta).clamp(0, rows.len() as isize - 1) as usize,
        };
        let key = rows[next];
        self.extensions_viewlet.focused = Some(key);
        self.extensions_viewlet.selected = Some(key);
        self.extensions_viewlet.panes[key.0].scroll.scroll_to_item(key.1, ScrollStrategy::Top);
        if let Some(extension) = self.extensions_viewlet.panes[key.0].extensions.get(key.1).cloned() {
            self.open_extension_editor(extension, true, window, cx);
        }
        cx.notify();
    }
}

/// InstallDropdownAction: with `preferPreReleases` (a quality other than `stable`) the pre-release install comes first.
/// The button and its dropdown install from `store`, the store of the row.
fn install_dropdown(id: String, has_pre_release: bool, store: Option<&str>) -> ButtonSpec {
    let prefer_pre_release = !crate::product::is_stable();
    let (label, command) = if has_pre_release && prefer_pre_release { (localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#install pre-release"), "Install Pre-Release"), "extensions.installPreRelease") } else { (localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#install"), "Install"), "extensions.install") };
    let mut dropdown = Vec::new();
    if has_pre_release {
        let (command, title) = if prefer_pre_release { ("extensions.install", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#install release version"), "Install Release Version")) } else { ("extensions.installPreRelease", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#install pre-release version"), "Install Pre-Release Version")) };
        dropdown.push(MenuAction::Command { id: command.into(), title: title.into(), enabled: true, checked: false, alt: None });
    }
    ButtonSpec { label: label.into(), prominent: true, command, args: vec![json!(id), json!(false), json!(store)], dropdown }
}

/// An unsigned extension of a store that signs its repository: it installs only through Install Anyway
/// (`installUnsigned`).
fn needs_install_anyway(stores: &exthost::stores::Stores, gallery: &exthost::stores::GalleryExtension) -> bool {
    !gallery.is_signed && stores.requires_signature(gallery)
}

/// The row's footer: the publisher, and with more than one store the name of the extension's store
/// (`publisher · Store`); with one store the footer is upstream's.
pub(super) fn row_publisher(stores: &exthost::stores::Stores, extension: &Extension) -> String {
    let store = extension.store().and_then(|id| stores.get(id)).filter(|_| stores.all().len() > 1);
    match store {
        Some(store) => format!("{} · {}", extension.publisher_display_name(), store.name),
        None => extension.publisher_display_name().to_owned(),
    }
}

/// extensionsViewlet.ts `FilterExtensionsAction` submenu: the queries it types into the search box, with the port's
/// Store submenu of the enabled stores when there is more than one.
pub(super) fn extensions_filter_actions(stores: &exthost::stores::Stores) -> Vec<MenuAction> {
    let command = |id: String, title: &str| MenuAction::Command { id, title: title.into(), enabled: true, checked: false, alt: None };
    let categories = crate::extensions_model::CATEGORIES.iter().map(|category| command(format!("extensions.actions.searchByCategory.{category}"), category)).collect();
    let sorts = SORTS.iter().map(|(id, title)| command(format!("extensions.sort.{id}"), &title())).collect();
    let store_searches: Vec<MenuAction> = stores.enabled().map(|store| command(format!("{}{}", super::manage_stores::SEARCH_BY_STORE, store.id), &store.name)).collect();
    let mut actions = vec![
        command("extensions.filter.featured".into(), &localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#featured filter"), "Featured")),
        command("workbench.extensions.action.showPopularExtensions".into(), &localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#most popular filter"), "Most Popular")),
        command("workbench.extensions.action.showRecommendedExtensions".into(), &localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#most popular recommended"), "Recommended")),
        command("workbench.extensions.action.recentlyPublishedExtensions".into(), &localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#recently published filter"), "Recently Published")),
        MenuAction::Separator,
        MenuAction::Submenu { title: localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#filter by category"), "Category").into_owned(), actions: categories, checked: false },
        MenuAction::Separator,
        command("workbench.extensions.action.listBuiltInExtensions".into(), &localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#builtin filter"), "Built-in")),
        command("workbench.extensions.action.extensionUpdates".into(), &localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#extension updates filter"), "Updates")),
        command("workbench.extensions.action.listWorkspaceUnsupportedExtensions".into(), &localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#workspace unsupported filter"), "Workspace Unsupported")),
        command("workbench.extensions.action.showEnabledExtensions".into(), &localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#enabled filter"), "Enabled")),
        command("workbench.extensions.action.showDisabledExtensions".into(), &localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#disabled filter"), "Disabled")),
        command("workbench.extensions.action.installedExtensions".into(), &localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#installed filter"), "Installed")),
        MenuAction::Separator,
        MenuAction::Submenu { title: localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#sorty by"), "Sort By").into_owned(), actions: sorts, checked: false },
    ];
    if store_searches.len() > 1 {
        actions.insert(6, MenuAction::Submenu { title: "Store".into(), actions: store_searches, checked: false });
    }
    actions
}

/// The Sort By submenu: `extensions.sort.<id>` and its title.
type SortLabel = fn() -> std::borrow::Cow<'static, str>;
pub(super) const SORTS: [(&str, SortLabel); 5] = [
    ("installs", || localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#sort by installs"), "Install Count")),
    ("rating", || localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#sort by rating"), "Rating")),
    ("name", || localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#sort by name"), "Name")),
    ("publishedDate", || localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#sort by published date"), "Published Date")),
    ("updateDate", || localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#sort by update date"), "Updated Date")),
];

fn extension_local_icon(extension: &Extension) -> Option<std::path::PathBuf> {
    let local = extension.local.as_ref()?;
    let icon = local.description["icon"].as_str()?;
    Some(local.location.join(icon))
}

fn capitalize(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}
