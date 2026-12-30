//! The side bar card (sidebarPart.ts) and, with `workbench.activityBar.location` `top` or `bottom`, its compact
//! activity bar (`.header-or-footer` of paneCompositePart.ts).

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{AnyElement, Bounds, ClickEvent, Context, Div, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels, Rgba, SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px};

use super::Workbench;
use super::activity::Badge;
use super::context_menu::ItemRun;
use super::hover::{HoverOptions, HoverPosition};
use super::layout::Part;
use super::panel::{ICON_TAB_WIDTH, MIN_COMPOSITE_BAR_WIDTH, OVERFLOW_ITEM, fitting_tabs, size_tracker};
use super::search_view::SideBarView;
use super::view_containers::{ContainerIcon, IconSvg};
use crate::menus::MenuAction;

/// The compact horizontal activity bar's painted strip and "..." overflow button bounds.
#[derive(Default)]
pub(super) struct CompactActivityBar {
    strip_bounds: Rc<Cell<Bounds<Pixels>>>,
    overflow_bounds: Rc<Cell<Bounds<Pixels>>>,
}

/// The view containers of the activity bar: icon in the activity bar, icon in the compact bar, title, command, view.
/// Icons are registered icon ids, resolved through the product icon theme and their defaults.
pub(super) const VIEW_CONTAINERS: [(&str, &str, &str, &str, Option<SideBarView>); 5] = [
    ("explorer-view-icon", "explorer-view-icon", "Explorer", "workbench.view.explorer", Some(SideBarView::Explorer)),
    ("search-view-icon", "search", "Search", "workbench.view.search", Some(SideBarView::Search)),
    ("source-control-view-icon", "source-control-view-icon", "Source Control", "workbench.view.scm", Some(SideBarView::Scm)),
    ("run-view-icon", "run-view-icon", "Run and Debug", "workbench.view.debug", Some(SideBarView::Debug)),
    ("extensions-view-icon", "extensions-view-icon", "Extensions", "workbench.view.extensions", Some(SideBarView::Extensions)),
];

/// The action bar of the compact composite bar in the side bar's header or footer.
pub(super) const COMPACT_ACTIVITY_BAR: &str = "compact-activity";

impl Workbench {
    /// `workbench.activityBar.location` is `top` or `bottom`.
    pub(super) fn compact_activity_bar_location(&self) -> Option<bool> {
        match self.setting("workbench.activityBar.location").as_str() {
            Some("top") => Some(false),
            Some("bottom") => Some(true),
            _ => None,
        }
    }

    /// The side bar card: without the activity bar left of it, its own left border and corners.
    pub(super) fn side_bar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let activity_bar_visible = self.is_part_visible(super::layout::Part::ActivityBar);
        let left = self.arrangement().side_bar == super::layout::Position::Left;
        let compact = self.compact_activity_bar_location();
        // floatingPanels.css (1.150.0): the part takes `surface.background`, its `.content` the side bar's color, so the
        // transparent 1px edge at the activity bar shows the surface (white in Light Modern).
        let part_background = self.theme.modern_side_bar_background().unwrap_or_else(|| self.color("surface.background"));
        let card = div().flex_1().min_w_0().overflow_hidden().flex().flex_col().bg(part_background);
        let card = if self.compact_density() {
            // floatingPanels.css: a right rail draws the seam it shares with the side bar.
            let edges = [false, !(activity_bar_visible && !left), true, self.part_at_left_edge(super::layout::Part::SideBar)];
            card.border_1().border_color(gpui::transparent_black()).child(self.compact_card_strokes(self.theme.side_bar_card_border(), edges, true))
        } else {
            card.border_t_1()
                .border_b_1()
                .border_color(self.color(self.theme.side_bar_card_border()))
                // The seam with the activity bar is the bar's border; the side bar keeps a transparent 1px edge there.
                .when(activity_bar_visible && left, |card| card.border_r_1().pl(px(1.)).rounded_r(px(8.)))
                .when(activity_bar_visible && !left, |card| card.border_l_1().pr(px(1.)).rounded_l(px(8.)))
                .when(!activity_bar_visible, |card| card.border_l_1().border_r_1().rounded(px(8.)))
        };
        let content = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(self.color("sideBar.background"))
            .when(compact == Some(false), |content| content.child(self.compact_activity_bar(false, cx)))
            .child(self.side_bar_view(window, cx))
            .when(compact == Some(true), |content| content.child(self.compact_activity_bar(true, cx)));
        card.child(content)
    }

    /// The composite bar in the side bar's header or footer: 36x32 tabs with 16px icons on the tab strip's
    /// background, the checked one in the side bar's color and connected to its content, and the "..." overflow item
    /// (`compositeBar.ts` `updateCompositeSwitcher`, `sidebarPart.ts` `overflowActionSize` 30) when they do not all fit.
    fn compact_activity_bar(&self, footer: bool, cx: &mut Context<Self>) -> Div {
        let hover = HoverOptions::composite_bar(if footer { HoverPosition::Above } else { HoverPosition::Below });
        let unpinned = self.unpinned_containers(Part::SideBar);
        let active_id = self.active_bar_composite(Part::SideBar);
        let containers: Vec<(&'static str, &'static str)> = self
            .activity_bar_containers()
            .into_iter()
            .filter(|(command, _)| !unpinned.iter().any(|id| id == command) || Some(*command) == active_id)
            .collect();
        let strip_width = self.compact_activity_bar.strip_bounds.get().size.width;
        let shown: Vec<&'static str> = if strip_width <= px(0.) {
            containers.iter().map(|(command, _)| *command).collect()
        } else {
            let items: Vec<(&'static str, f32)> = containers.iter().map(|(command, _)| (*command, ICON_TAB_WIDTH)).collect();
            // paneCompositePart.ts `layoutCompositeBar` outside the title: 8px padding and the part's 1px border;
            // sidebarPart.ts `overflowActionSize` 30.
            fitting_tabs(&items, active_id, (f32::from(strip_width) - 9.).max(MIN_COMPOSITE_BAR_WIDTH), 30.)
        };
        let hover_group = SharedString::from(super::ACTIVITY_ITEM_GROUP);
        let mut tabs: Vec<AnyElement> = shown
            .iter()
            .enumerate()
            .filter_map(|(index, &command)| {
                let &(_, title) = containers.iter().find(|(id, _)| *id == command)?;
                let view = self.compact_activity_view(command);
                let active = view == self.side_bar_view;
                let color = if active { self.color("activityBarTop.foreground") } else { self.color("activityBarTop.inactiveForeground") };
                let hover_color = if active { color } else { self.foreground_or("modernTab.hoverForeground") };
                let tab = div()
                    .id(command)
                    .relative()
                    .h(px(32.))
                    .when(active, |tab| tab.child(self.connected_pane_tab_fill(index == 0, footer, Part::SideBar)))
                    .when(!active, |tab| tab.child(self.inactive_pane_tab_hover(&hover_group, true)))
                    .child(self.compact_activity_icon(command, color, hover_color).h(px(32.)));
                let tab = self.action_bar_item(COMPACT_ACTIVITY_BAR, command, tab, cx);
                Some(
                    self.activity_composite_item(tab, COMPACT_ACTIVITY_BAR, command, title, self.compact_activity_drag_icon(command), active, cx)
                        .debug_selector(move || command.to_owned())
                        .cursor_pointer()
                        .child(self.composite_hover(title, command, hover))
                        .children(self.container_activity_badge(command, true))
                        .on_click(cx.listener(move |workbench, event: &ClickEvent, window, cx| match view {
                            SideBarView::Generated(id) => workbench.generated_activity_item_clicked(active, id, event, cx),
                            _ => workbench.activity_item_clicked(active, command, event, window, cx),
                        }))
                        .into_any_element(),
                )
            })
            .collect();
        let mut overflowing = Vec::new();
        let mut overflow_runs: HashMap<String, ItemRun> = HashMap::new();
        for &(command, title) in containers.iter().filter(|(command, _)| !shown.contains(command)) {
            let label = self.compact_overflow_label(command, title);
            overflowing.push(MenuAction::Command { id: command.to_owned(), title: label, enabled: true, checked: Some(command) == active_id, alt: None });
            if let SideBarView::Generated(id) = self.compact_activity_view(command) {
                overflow_runs.insert(command.to_owned(), Rc::new(move |workbench: &mut Workbench, _, cx: &mut Context<Workbench>| workbench.show_view_container(id, cx)));
            }
        }
        if !overflowing.is_empty() {
            let line = (self.panel.bar_end_insert.as_ref().is_some_and(|(bar, key, before)| *bar == COMPACT_ACTIVITY_BAR && key == OVERFLOW_ITEM && !before) && cx.has_active_drag()).then(|| self.bar_insert_line(COMPACT_ACTIVITY_BAR, Part::SideBar, false));
            let overflow = self.compact_activity_overflow_action(overflowing, overflow_runs, hover, cx);
            tabs.push(self.action_bar_item(COMPACT_ACTIVITY_BAR, OVERFLOW_ITEM, overflow, cx).children(line).into_any_element());
        }
        // connectedPaneTabs.css: the strip's line under a header, over a footer; tabs.css `gap: 0` wins over padding.css's 2px.
        let line = div().absolute().left_0().right_0().h(px(1.)).bg(self.connected_pane_tab_border(Part::SideBar));
        let line = if footer { line.top_0() } else { line.bottom_0() };
        let strip = div()
            .relative()
            .h(px(32.))
            .flex_none()
            .flex()
            .bg(self.tab_strip_background())
            .on_mouse_down(MouseButton::Right, cx.listener(|workbench, event: &MouseDownEvent, window, cx| workbench.show_activity_bar_context_menu(event.position, window, cx)))
            .child(line)
            .child(size_tracker(self.compact_activity_bar.strip_bounds.clone()));
        let bar = self.action_bar(COMPACT_ACTIVITY_BAR, false, strip, cx).children(tabs);
        self.with_bar_end_drop(COMPACT_ACTIVITY_BAR, bar, Part::SideBar, cx)
    }

    /// compositeBarActions.ts `CompositeOverflowActivityActionViewItem.getActions`: a container's name with its
    /// `NumberBadge`, `"{0} ({1})"`.
    fn compact_overflow_label(&self, container: &'static str, title: &'static str) -> String {
        let count: u64 = if self.badges_enabled(container) {
            self.container_badges(container).into_iter().map(|badge| if let Badge::Number(number) = badge { number } else { 0 }).sum()
        } else {
            0
        };
        if count > 0 {
            crate::nls::localize_args("vs/workbench/browser/parts/compositeBarActions#numberBadge", "{0} ({1})", &[title, &count.to_string()])
        } else {
            title.to_owned()
        }
    }

    /// compositeBarActions.ts `CompositeOverflowActivityActionViewItem`: the 28x32 "..." item in `icon.foreground`
    /// with the 24px hover indicator (modernUI activityBar.css), opening the list of overflowing view containers.
    fn compact_activity_overflow_action(&self, actions: Vec<MenuAction>, item_runs: HashMap<String, ItemRun>, hover: HoverOptions, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let bounds = self.compact_activity_bar.overflow_bounds.clone();
        let hover_group = SharedString::from("compact-activity-overflow");
        let foreground = self.color("icon.foreground");
        let show = move |workbench: &mut Workbench, actions: Vec<MenuAction>, item_runs: HashMap<String, ItemRun>, anchor: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Workbench>| {
            let context = workbench.key_context(window);
            workbench.show_context_menu_actions(actions, &context, anchor, Vec::new(), window, cx);
            if let Some(menu) = workbench.context_menu.as_mut() {
                menu.item_runs = item_runs;
            }
        };
        div()
            .id(OVERFLOW_ITEM)
            .debug_selector(|| "compact-activity-overflow".into())
            .role(gpui::Role::Button)
            .aria_label(crate::nls::localize_key(Some("vs/workbench/browser/parts/compositeBarActions#additionalViews"), "Additional Views").into_owned())
            .relative()
            .h(px(32.))
            .w(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .group(hover_group.clone())
            .child(self.inactive_pane_tab_hover(&hover_group, false))
            .child(self.icon("ellipsis", 24., 16., foreground))
            .child(self.action_hover("Additional Views", OVERFLOW_ITEM, hover))
            .child(super::output_view::bounds_tracker(bounds.clone()))
            .on_mouse_down(MouseButton::Left, cx.listener({
                let (actions, item_runs, bounds) = (actions.clone(), item_runs.clone(), bounds.clone());
                move |workbench, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    show(workbench, actions.clone(), item_runs.clone(), bounds.get(), window, cx);
                }
            }))
            .on_click(cx.listener(move |workbench, event: &ClickEvent, window, cx| {
                if event.is_keyboard() {
                    show(workbench, actions.clone(), item_runs.clone(), bounds.get(), window, cx);
                }
            }))
    }

    /// `compact_activity_icon`'s glyph as a drag image.
    pub(super) fn compact_activity_drag_icon(&self, container: &'static str) -> IconSvg {
        if let Some((_, icon, ..)) = VIEW_CONTAINERS.into_iter().find(|(_, _, _, command, _)| *command == container) {
            return self.container_drag_icon(icon);
        }
        match self.compact_activity_view(container) {
            SideBarView::Testing => self.container_drag_icon("beaker"),
            SideBarView::Contributed(id) => match &self.tree_views.containers.iter().find(|contributed| contributed.id == id).expect("a contributed container").icon {
                ContainerIcon::Codicon(name) => self.container_drag_icon(name),
                icon => icon.file_svg().expect("a file icon"),
            },
            _ => self.container_drag_icon(self.container_codicon(container)),
        }
    }

    /// viewPane.ts `getIcon` of a panel container's or a generated container's first view.
    fn container_codicon(&self, container: &str) -> &'static str {
        match self.panel.views.iter().find(|view| view.id == container) {
            Some(view) => self.view_container_icon(view.view_id),
            None => self.generated_container_view(container).expect("a container with a view").icon,
        }
    }

    /// The side bar view an `activity_bar_containers` entry opens.
    pub(super) fn compact_activity_view(&self, container: &'static str) -> SideBarView {
        if let Some((.., view)) = VIEW_CONTAINERS.into_iter().find(|(_, _, _, command, _)| *command == container) {
            return view.expect("a built-in container opens a view");
        }
        match container {
            "workbench.view.testing" => SideBarView::Testing,
            id if self.tree_views.containers.iter().any(|contributed| contributed.id == id) => SideBarView::Contributed(id),
            id => SideBarView::Generated(id),
        }
    }

    /// An `activity_bar_containers` entry's 16px icon: the compact bar's codicon of a built-in container, else the
    /// icon its activity bar item shows; `hover` while its item is hovered.
    pub(super) fn compact_activity_icon(&self, container: &'static str, color: Rgba, hover: Rgba) -> Div {
        let style = move |icon: gpui::Svg| icon.text_color(color).group_hover(super::ACTIVITY_ITEM_GROUP, move |icon| icon.text_color(hover));
        if let Some((_, icon, ..)) = VIEW_CONTAINERS.into_iter().find(|(_, _, _, command, _)| *command == container) {
            return self.styled_icon(icon, 36., 16., style);
        }
        match self.compact_activity_view(container) {
            SideBarView::Testing => self.styled_icon("beaker", 36., 16., style),
            SideBarView::Contributed(id) => match &self.tree_views.containers.iter().find(|contributed| contributed.id == id).expect("a contributed container").icon {
                ContainerIcon::Codicon(name) => self.styled_icon(name, 36., 16., style),
                icon => {
                    let mask = icon.file_svg().expect("a file icon").mask();
                    div().debug_selector(move || format!("uri-icon-{id}")).size(px(36.)).flex_none().flex().items_center().justify_center().child(style(mask.size(px(16.))))
                }
            },
            _ => self.styled_icon(self.container_codicon(container), 36., 16., style),
        }
    }

    /// paneCompositeBar.ts `ViewContainerActivityAction.run`: a double click runs once, and the active view's icon
    /// hides the side bar unless `workbench.activityBar.iconClickBehavior` is `focus`.
    pub(super) fn activity_item_clicked(&mut self, active: bool, command: &'static str, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.click_count() > 1 {
            return;
        }
        let toggles = active && self.setting("workbench.activityBar.iconClickBehavior") != "focus";
        let command = if toggles { "workbench.action.closeSidebar" } else { command };
        self.execute_command(command, Vec::new(), window, cx);
    }
}
