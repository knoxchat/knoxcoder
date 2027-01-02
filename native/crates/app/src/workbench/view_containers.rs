//! The view containers extensions contribute (viewsExtensionPoint.ts `viewsContainers.activitybar`, `panel` and `secondarySidebar`) and
//! the tree views of every container (viewsService.ts): the activity bar items of side bar containers with an active
//! view, their side bar, the panel tabs of panel containers (panel.rs), and the `<view id>.focus` and
//! `workbench.view.extension.<id>` commands.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use gpui::{ClickEvent, Context, Div, InteractiveElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Svg, Window, div, px, svg};
use serde_json::{Value, json};

use super::Workbench;
use super::hover::HoverOptions;
use super::layout::Part;
use super::search_view::SideBarView;
use super::tree_view::static_id;
use super::view_panes::{FILE_VIEW, OUTLINE_VIEW, PaneContainer, TIMELINE_VIEW};
use crate::command_palette::MenuItem;
use crate::commands::Outcome;
use crate::contextkey::Expr;
use crate::notifications::Severity;

pub(super) struct ViewContainer {
    /// `workbench.view.extension.<contributed id>`.
    pub id: &'static str,
    /// The contributed id, the `contributes.views` key of its views.
    pub key: String,
    pub title: String,
    pub icon: ContainerIcon,
    /// The default part from `viewsContainers`, before any user moves.
    pub location: Part,
}

pub(super) enum ContainerIcon {
    Codicon(String),
    /// An SVG icon file.
    File(PathBuf),
    /// A PNG, JPEG, GIF or WebP icon file and the SVG `raster_icon_svg` makes of it, which `load_raster_icons` reads on
    /// the background executor when the container registers: `None` until then.
    Raster(PathBuf, Option<Arc<[u8]>>),
}

impl ContainerIcon {
    /// The SVG a file icon draws from (`icon_mask`), `None` for a codicon.
    pub(super) fn file_svg(&self) -> Option<IconSvg> {
        match self {
            ContainerIcon::Codicon(_) => None,
            ContainerIcon::File(path) => Some(IconSvg::File(path.to_string_lossy().into_owned().into())),
            ContainerIcon::Raster(_, svg) => Some(IconSvg::Data(svg.clone())),
        }
    }
}

/// The SVG of an activity item's icon: a file (an SVG icon, a codicon), or the bytes of a raster icon's SVG, which are
/// in memory so that drawing it reads no file (docs/performance.md, rule 1).
#[derive(Clone)]
pub(super) enum IconSvg {
    File(SharedString),
    Data(Option<Arc<[u8]>>),
}

impl IconSvg {
    /// paneCompositeBar.ts `toCompositeBarActionItem`: a container's icon file is the CSS `mask` of its action label,
    /// so the label's color shows through the image's alpha, whatever its format; GPUI's svg element draws an SVG's
    /// alpha in its text color. A raster icon not read yet draws nothing, as the label does while its mask loads.
    pub(super) fn mask(&self) -> Svg {
        match self {
            IconSvg::File(path) => svg().external_path(path.clone()),
            IconSvg::Data(Some(data)) => svg().data(data),
            IconSvg::Data(None) => svg(),
        }
    }
}

/// Whether the icon file is a raster image, which GPUI's svg element cannot parse (rscode#448).
fn raster_mime(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// A raster icon file as the `<image>` of a 24px SVG, centered and scaled to fit as `mask-size` does for a square
/// icon, the image inlined as a `data:` URL so that drawing it reads no file; `None` for an SVG or a file that cannot
/// be read. Reads the file: called on the background executor.
fn raster_icon_svg(path: &Path) -> Option<Arc<[u8]>> {
    let mime = raster_mime(path)?;
    let bytes = std::fs::read(path).ok()?;
    let href = base64::engine::general_purpose::STANDARD.encode(bytes);
    Some(format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><image width="24" height="24" href="data:{mime};base64,{href}"/></svg>"#).into_bytes().into())
}

impl Workbench {
    pub(super) fn icon_glyph(&self, ids: &[&str], size: f32) -> Option<Arc<[u8]>> {
        self.product_icons.as_ref().and_then(|theme| theme.svg(ids, size)).or_else(|| self.tree_views.extension_icons.svg(ids, size)).or_else(|| ids.iter().find_map(|id| super::knox::icon_svg(id)).map(Into::into))
    }

    pub(super) fn container_drag_icon(&self, name: &str) -> IconSvg {
        let ids = self.tree_views.extension_icons.resolve_ids(name);
        match self.icon_glyph(&ids, 24.) {
            Some(svg) => IconSvg::Data(Some(svg)),
            None => {
                let codicon = ids.last().expect("icon_ids starts with the id");
                let name = crate::symbol_icons::svg_name(codicon);
                match crate::codicons::knox_svg(&self.app_root, name) {
                    Some(svg) => IconSvg::Data(Some(svg)),
                    None => IconSvg::File(crate::codicons::svg_path(&self.app_root, name).to_string_lossy().into_owned().into()),
                }
            }
        }
    }

    /// Reads the raster icons of the contributed containers on the background executor, once per registration, and
    /// keeps their SVGs in `ContainerIcon::Raster` for the activity bar to draw.
    pub(super) fn load_raster_icons(&self, cx: &mut Context<Self>) {
        let rasters: Vec<(&'static str, PathBuf)> = self.tree_views.containers.iter().filter_map(|container| match &container.icon {
            ContainerIcon::Raster(path, None) => Some((container.id, path.clone())),
            _ => None,
        }).collect();
        if rasters.is_empty() {
            return;
        }
        let read = cx.background_executor().spawn(async move { rasters.into_iter().filter_map(|(id, path)| Some((id, raster_icon_svg(&path)?, path))).collect::<Vec<_>>() });
        cx.spawn(async move |workbench, cx| {
            let svgs = read.await;
            let _ = workbench.update(cx, |workbench, cx| {
                for (id, svg, read_path) in svgs {
                    let container = workbench.tree_views.containers.iter_mut().find(|container| container.id == id);
                    if let Some(ViewContainer { icon: ContainerIcon::Raster(path, slot @ None), .. }) = container
                        && *path == read_path
                    {
                        *slot = Some(svg);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// `registerCustomViewContainers` for the two side bars and the panel, in extension order.
pub(super) fn contributed_view_containers(extensions: &[exthost::scan::ScannedExtension]) -> Vec<ViewContainer> {
    let mut containers = Vec::new();
    for (extension, location, descriptor) in valid_view_containers(extensions) {
        let (Some(key), Some(title), Some(icon)) = (descriptor["id"].as_str(), descriptor["title"].as_str(), descriptor["icon"].as_str()) else { continue };
        let icon = match icon.strip_prefix("$(").and_then(|name| name.strip_suffix(')')) {
            Some(name) => ContainerIcon::Codicon(name.to_owned()),
            None => {
                let path = extension.location.join(icon);
                match raster_mime(&path) {
                    Some(_) => ContainerIcon::Raster(path, None),
                    None => ContainerIcon::File(path),
                }
            }
        };
        containers.push(ViewContainer { id: static_id(&format!("workbench.view.extension.{key}")), key: key.to_owned(), title: title.to_owned(), icon, location });
    }
    containers
}

/// viewsExtensionPoint.ts `addCustomViewContainers`: the descriptors of every location whose array passes
/// `isValidViewsContainer`, which reports why the others do not.
pub(super) fn valid_view_containers(extensions: &[exthost::scan::ScannedExtension]) -> Vec<(&exthost::scan::ScannedExtension, Part, &Value)> {
    let mut valid = Vec::new();
    for extension in extensions {
        let Some(locations) = extension.description["contributes"]["viewsContainers"].as_object() else { continue };
        for (location, descriptors) in locations {
            if let Err((severity, message)) = validate_view_containers(descriptors) {
                crate::perf::extension_point_message(&extension.id, severity, message);
                if severity == Severity::Error {
                    continue;
                }
            }
            let location = match location.as_str() {
                "activitybar" => Part::SideBar,
                "panel" => Part::Panel,
                "secondarySidebar" => Part::AuxiliaryBar,
                _ => continue,
            };
            valid.extend(descriptors.as_array().into_iter().flatten().map(|descriptor| (extension, location, descriptor)));
        }
    }
    valid
}

/// viewsExtensionPoint.ts `isValidViewsContainer`; its warning for an empty title keeps the location.
fn validate_view_containers(descriptors: &Value) -> Result<(), (Severity, String)> {
    let Some(descriptors) = descriptors.as_array() else {
        return Err((Severity::Error, crate::nls::localize_key(Some("vs/workbench/api/browser/viewsExtensionPoint#viewcontainer requirearray"), "views containers must be an array").into_owned()));
    };
    for descriptor in descriptors {
        let id = descriptor["id"].as_str().unwrap_or_default();
        if id.is_empty() || !id.chars().all(|char| char.is_ascii_alphanumeric() || char == '_' || char == '-') {
            return Err((
                Severity::Error,
                crate::nls::localize_args(
                    "vs/workbench/api/browser/viewsExtensionPoint#requireidstring",
                    "property `{0}` is mandatory and must be of type `string` with non-empty value. Only alphanumeric characters, '_', and '-' are allowed.",
                    &["id"],
                ),
            ));
        }
        for property in ["title", "icon"] {
            if !descriptor[property].is_string() {
                return Err((Severity::Error, crate::nls::localize_args("vs/workbench/api/browser/viewsExtensionPoint#requirestring", "property `{0}` is mandatory and must be of type `string`", &[property])));
            }
        }
        if descriptor["title"].as_str().is_some_and(|title| title.trim().is_empty()) {
            return Err((
                Severity::Warning,
                crate::nls::localize_args("vs/workbench/api/browser/viewsExtensionPoint#requirenonemptystring", "property `{0}` is mandatory and must be of type `string` with non-empty value", &["title"]),
            ));
        }
    }
    Ok(())
}

impl Workbench {
    pub(super) fn register_view_container_commands(&mut self) {
        for container in &self.tree_views.containers {
            let id = container.id;
            if self.commands.get(id).is_none() {
                let registration = self.commands.register(id, move |workbench, _, window, cx| {
                    workbench.open_view_container(id, window, cx);
                    Outcome::done()
                });
                self.tree_views.command_registrations.insert(id.to_owned(), registration);
            }
            // viewsService.ts `registerOpenViewContainerAction`, f1: "Show {0}" in the side bar, else "Toggle {0}", in
            // `Categories.View`.
            let enabled = Expr::deserialize(&format!("viewContainer.{id}.enabled"));
            let (key, verb) = if container.location == Part::SideBar { ("vs/workbench/services/views/browser/viewsService#show view", "Show {0}") } else { ("vs/workbench/services/views/browser/viewsService#toggle view", "Toggle {0}") };
            let title = crate::nls::localize_key(Some(key), verb).replace("{0}", &container.title);
            let category = crate::nls::localize_key(Some("vs/platform/action/common/actionCommonCategories#view"), "View").into_owned();
            self.quick_access.menu.push(MenuItem { id: id.into(), title, category: Some(category), alias: None, description: None, when: enabled.clone(), precondition: enabled, source: None }.named_in_english(&verb.replace("{0}", &container.title), Some("View")));
        }
        for view in &self.tree_views.views {
            let id = view.id;
            let command = format!("{id}.focus");
            if self.commands.get(&command).is_none() {
                let registration = self.commands.register(command.clone(), move |workbench, _, window, cx| {
                    workbench.open_tree_view(id, true, window, cx);
                    Outcome::done()
                });
                self.tree_views.command_registrations.insert(command.clone(), registration);
            }
            // viewsService.ts `registerFocusViewAction`: "Focus on {0} View", its default container's title as category.
            let category = self.tree_view_default_container(&view.container).map(|(container, _)| crate::nls::localize_in(container, &self.container_title(container)).into_owned());
            let title = crate::nls::localize_key(Some("vs/workbench/services/views/browser/viewsService#focus view"), "Focus on {0} View").replace("{0}", &view.name);
            let item = MenuItem { id: command, title, category: category.clone(), alias: None, description: None, when: view.when.clone(), precondition: None, source: None };
            self.quick_access.menu.push(item.named_in_english(&format!("Focus on {} View", view.name), category.as_deref()));
        }
    }

    /// viewsService.ts `onDidDeregisterViewContainer` and `onViewDescriptorsRemoved`: the open command of a container
    /// that is gone and the focus command of a view that is gone are disposed with them.
    pub(super) fn dispose_removed_view_commands(&mut self) {
        let mut current: Vec<String> = self.tree_views.containers.iter().map(|container| container.id.to_owned()).collect();
        current.extend(self.tree_views.views.iter().map(|view| format!("{}.focus", view.id)));
        let commands = &mut self.commands;
        self.tree_views.command_registrations.retain(|id, registration| {
            let stays = current.contains(id);
            if !stays {
                commands.dispose(id, *registration);
            }
            stays
        });
    }

    /// viewDescriptorService.ts `onDidChangeViewContainers`' `removed`: each container of `containers`' predecessor that
    /// is not in `containers`, with its location as it goes and whether it is its part's active container.
    pub(super) fn removed_view_containers(&self, containers: &[ViewContainer]) -> Vec<(Part, &'static str, bool)> {
        let removed = self.tree_views.containers.iter().filter(|container| containers.iter().all(|other| other.id != container.id));
        removed
            .map(|container| {
                let part = self.container_location(container.id);
                let active = match part {
                    Part::SideBar => self.side_bar_container() == Some(container.id),
                    _ => self.active_container_in(part) == Some(container.id),
                };
                (part, container.id, active)
            })
            .collect()
    }

    /// paneCompositePart.ts `registry.onDidDeregister` of a container that was in `part`: without a container with an
    /// active view left the part hides; when the removed one was active, the default container opens, else the first
    /// one left. A hidden side bar does not open, but takes the container layout.ts `openViewContainer` falls back to
    /// when it shows again, as the port keeps no last active id apart from the shown one. A side bar left empty takes
    /// Extensions, as `leave_moved_side_bar_container` does, since the port has no empty side bar to show.
    pub(super) fn view_container_deregistered(&mut self, part: Part, active: bool, cx: &mut Context<Self>) {
        let containers: Vec<&'static str> = self.bar_items(part).into_iter().map(|(id, _)| id).collect();
        let Some(&first) = containers.first() else {
            if part == Part::SideBar && active {
                self.side_bar_view = SideBarView::Extensions;
            }
            return match part {
                Part::Panel => self.hide_panel(cx),
                _ => self.set_part_hidden(part, true, cx),
            };
        };
        if !active {
            return;
        }
        let open = super::panel::default_view_container(part).filter(|default| containers.contains(default)).unwrap_or(first);
        if self.is_part_visible(part) {
            self.show_view_container(open, cx);
        } else if part == Part::SideBar {
            self.side_bar_view = super::view_locations::side_bar_view_of(open);
        }
    }

    /// viewsService.ts `registerFocusViewAction` of the built-in views: `<view id>.focus` runs `openView(id, true)`.
    /// The panel's views register theirs in `register_panel_view`, the contributed ones above.
    pub(super) fn register_view_focus_commands(&mut self) {
        self.register_open_editors_commands();
        for id in [FILE_VIEW, OUTLINE_VIEW, TIMELINE_VIEW] {
            self.commands.register(format!("{id}.focus"), move |workbench, _, window, cx| {
                let previous_focus = window.focused(cx);
                if !workbench.open_moved_view(id, cx) {
                    drop(workbench.execute_command("workbench.view.explorer", Vec::new(), window, cx));
                    workbench.expand_pane(PaneContainer::Explorer, id, cx);
                }
                // outlinePane.ts `focus` moves to the tree, which a message hides, so the focus stays where it was.
                if id == OUTLINE_VIEW && workbench.active_notebook_editor().is_none() && workbench.outline_message().is_some() {
                    if let Some(previous_focus) = previous_focus {
                        window.focus(&previous_focus, cx);
                    }
                    return Outcome::done();
                }
                let focus = match id {
                    OUTLINE_VIEW => workbench.outline_pane.focus.clone(),
                    TIMELINE_VIEW => workbench.timeline.focus.clone(),
                    _ => workbench.explorer.focus.clone(),
                };
                window.focus(&focus, cx);
                Outcome::done()
            });
        }
        let containers = [
            ("workbench.view.search", "workbench.view.search"),
            ("workbench.scm", "workbench.view.scm"),
            ("workbench.scm.history", "workbench.view.scm"),
            ("workbench.debug.welcome", "workbench.view.debug"),
            ("workbench.view.testing", "workbench.view.testing"),
        ];
        for (view, container) in containers {
            self.commands.register(format!("{view}.focus"), move |workbench, _, window, cx| {
                if !workbench.open_moved_view(view, cx) {
                    return workbench.execute_command(container, Vec::new(), window, cx);
                }
                match view {
                    "workbench.view.search" => workbench.focus_search_input(super::search_view::SearchField::Query, true, window, cx),
                    "workbench.scm" => window.focus(&workbench.scm.input_focus.clone(), cx),
                    _ => {}
                }
                Outcome::done()
            });
        }
        // markers.contribution.ts: "Focus Problems (Errors, Warnings, Infos)" opens the Problems view focused.
        self.commands.register("workbench.action.problems.focus", |workbench, _, window, cx| workbench.execute_command("workbench.panel.markers.view.focus", Vec::new(), window, cx));
        for view in super::extensions_view::VIEW_IDS {
            self.commands.register(format!("{view}.focus"), move |workbench, _, window, cx| {
                workbench.open_extensions_viewlet(window, cx);
                if workbench.extensions_viewlet.panes.iter().any(|pane| pane.descriptor.id == view) {
                    window.focus(&workbench.extensions_viewlet.list_focus.clone(), cx);
                }
                Outcome::done()
            });
        }
    }

    /// `OpenViewContainerAction.run` opens a contributed container. Invoking it again with focus in the part
    /// closes the panel or gives focus back to the editor while keeping the secondary side bar open.
    fn open_view_container(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let part = self.container_location(id);
        if part != Part::SideBar {
            let focused = match self.focused_part(window, cx) {
                Some(super::part_navigation::FocusPart::Panel) => Part::Panel,
                Some(super::part_navigation::FocusPart::AuxiliaryBar) => Part::AuxiliaryBar,
                _ => Part::SideBar,
            };
            if self.panel_view_visible(id) && focused == part {
                if part == Part::AuxiliaryBar {
                    return self.focus_group(self.editors.id, window, cx);
                }
                return self.close_panel_view(id, cx);
            }
            self.show_view_container(id, cx);
        } else {
            self.side_bar_view = SideBarView::Contributed(id);
            self.set_part_hidden(Part::SideBar, false, cx);
        }
        if let Some(first) = self.container_views(id).first().copied() {
            self.focus_tree_view(first, window, cx);
        }
        self.sync_tree_views(cx);
        cx.notify();
    }

    /// `viewsService.openView(id, focus)`: shows the view's container and expands the view.
    pub(super) fn open_tree_view(&mut self, id: &str, focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.tree_views.views.iter().find(|view| view.id == id) else { return };
        let (id, container) = (view.id, view.container.clone());
        if self.open_moved_view(id, cx) {
            if focus {
                self.focus_tree_view(id, window, cx);
            }
            self.sync_tree_views(cx);
            return;
        }
        match container.as_str() {
            "explorer" => {
                drop(self.execute_command("workbench.view.explorer", Vec::new(), window, cx));
                self.expand_pane(PaneContainer::Explorer, id, cx);
            }
            "scm" => {
                drop(self.execute_command("workbench.view.scm", Vec::new(), window, cx));
                self.expand_pane(PaneContainer::Scm, id, cx);
            }
            "debug" => {
                drop(self.execute_command("workbench.view.debug", Vec::new(), window, cx));
                self.expand_pane(PaneContainer::Debug, id, cx);
            }
            "test" => {
                drop(self.execute_command("workbench.view.testing", Vec::new(), window, cx));
                self.expand_pane(PaneContainer::Contributed(super::view_locations::TESTING_CONTAINER), id, cx);
            }
            key => {
                let Some(container) = self.tree_views.containers.iter().find(|container| container.key == key).map(|container| container.id) else { return };
                if self.container_location(container) == Part::SideBar {
                    self.side_bar_view = SideBarView::Contributed(container);
                    self.set_part_hidden(Part::SideBar, false, cx);
                } else {
                    self.show_view_container(container, cx);
                }
                self.expand_pane(PaneContainer::Contributed(container), id, cx);
            }
        }
        if focus {
            self.focus_tree_view(id, window, cx);
        }
        self.sync_tree_views(cx);
        cx.notify();
    }

    fn focus_tree_view(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if self.tree_views.views.iter().any(|view| view.id == id && view.webview) {
            return self.focus_webview_view(id, window, cx);
        }
        let focus = self.tree_views.focus.entry(id.to_owned()).or_insert_with(|| cx.focus_handle()).clone();
        window.focus(&focus, cx);
    }

    /// The shown views of a contributed container, by its `workbench.view.extension.<id>` id.
    pub(super) fn container_views(&self, id: &str) -> Vec<&'static str> {
        let Some(container) = self.tree_views.containers.iter().find(|container| container.id == id) else { return Vec::new() };
        self.shown_views_of(&container.key).into_iter().filter(|view| self.stays_in(view, id)).collect()
    }

    /// Whether a contributed view's tree shows: its container visible and the view expanded.
    pub(super) fn tree_view_body_visible(&self, id: &'static str) -> bool {
        let Some(view) = self.tree_views.views.iter().find(|view| view.id == id) else { return false };
        let container = self.movable_view(id).map(|movable| (self.view_container(&movable), movable.default_container));
        if container.is_some_and(|(current, default)| current != default || self.container_location(current) != Part::SideBar) {
            return self.is_view_visible(id);
        }
        if !self.is_part_visible(Part::SideBar) || !self.shown_views_of(&view.container).contains(&id) {
            return false;
        }
        let (shown_container, panes) = match view.container.as_str() {
            "explorer" => (SideBarView::Explorer, PaneContainer::Explorer),
            "scm" => (SideBarView::Scm, PaneContainer::Scm),
            "debug" => (SideBarView::Debug, PaneContainer::Debug),
            "test" => (SideBarView::Testing, PaneContainer::Contributed(super::view_locations::TESTING_CONTAINER)),
            key => match self.tree_views.containers.iter().find(|container| container.key == key) {
                Some(container) => (SideBarView::Contributed(container.id), PaneContainer::Contributed(container.id)),
                None => return false,
            },
        };
        self.side_bar_view == shown_container && self.view_pane_expanded(panes, id)
    }

    /// viewDescriptorService.ts `<view id>.active` of the contributed views.
    pub(super) fn view_containers_context(&self, context: &mut crate::contextkey::KeyContext) {
        let when_context = self.view_when_context();
        let mut enabled = std::collections::HashSet::new();
        if !self.tree_views.containers.is_empty() {
            enabled.extend(self.movable_views().iter().filter(|view| self.view_when_holds(view, &when_context)).map(|view| self.view_container(view)));
        }
        for container in &self.tree_views.containers {
            context.insert(format!("viewContainer.{}.enabled", container.id), json!(enabled.contains(container.id)));
        }
        for view in &self.tree_views.views {
            if view.when.as_ref().is_none_or(|when| when.evaluate(&when_context)) {
                context.insert(format!("{}.active", view.id), json!(true));
            }
        }
    }

    /// The activity bar items of contributed containers with an active view.
    pub(super) fn contributed_activity_items(&self, hover: HoverOptions, window: &Window, cx: &mut Context<Self>) -> Vec<(&'static str, gpui::Stateful<Div>)> {
        let mut items = Vec::new();
        let unpinned = self.unpinned_containers(super::layout::Part::SideBar);
        for container in &self.tree_views.containers {
            if self.container_location(container.id) != Part::SideBar || self.shown_views_of(&container.key).is_empty() || unpinned.iter().any(|id| id == container.id) {
                continue;
            }
            let id = container.id;
            let active = self.side_bar_view == SideBarView::Contributed(id) && self.is_part_visible(Part::SideBar);
            let inactive = self.activity_item_foreground("activity", id, window, cx);
            let icon = match (&container.icon, active) {
                (ContainerIcon::Codicon(name), true) => self.active_view_icon(name),
                (ContainerIcon::Codicon(name), false) => self.inactive_view_icon(name, inactive),
                (icon, _) => {
                    let color = if active { self.color("modernActivityBarItem.activeForeground") } else { inactive };
                    let mask = icon.file_svg().expect("a file icon").mask();
                    div().w(px(36.)).h(px(36.)).flex().items_center().justify_center().child(mask.size(px(24.)).text_color(color))
                }
            };
            let title: &'static str = static_id(&container.title);
            let drag_icon = match &container.icon {
                ContainerIcon::Codicon(name) => self.container_drag_icon(name),
                icon => icon.file_svg().expect("a file icon"),
            };
            items.push((id, self.activity_composite_item(self.action_bar_item("activity", id, icon.id(id), cx), "activity", id, title, drag_icon, active, cx).relative().children(self.container_activity_badge(id, false)).cursor_pointer().child(self.composite_hover(title, id, hover)).on_click(cx.listener(move |workbench, event: &ClickEvent, window, cx| workbench.activity_item_clicked(active, id, event, window, cx)))));
        }
        items
    }

    /// A contributed container's side bar: its views as panes (`view_pane_container`).
    pub(super) fn contributed_side_bar(&self, id: &'static str, window: &Window, cx: &mut Context<Self>) -> Div {
        let title = self.tree_views.containers.iter().find(|container| container.id == id).expect("a contributed container").title.clone();
        self.view_pane_container(PaneContainer::Contributed(id), &title, Vec::new(), window, cx).child(div().h(px(5.)).flex_none())
    }

    /// The shown views of a `contributes.views` key, each with whether it starts collapsed (`"visibility": "collapsed"`).
    pub(super) fn contributed_panes(&self, key: &str) -> Vec<(&'static str, bool)> {
        self.shown_views_of(key).into_iter().map(|id| (id, self.contributed_view_collapsed(id))).collect()
    }

    /// The descriptor's `collapsed` (`visibility: collapsed`), which goes with the view to any container.
    pub(super) fn contributed_view_collapsed(&self, id: &str) -> bool {
        self.tree_views.views.iter().any(|view| view.id == id && view.collapsed)
    }
}

#[cfg(test)]
mod tests;
