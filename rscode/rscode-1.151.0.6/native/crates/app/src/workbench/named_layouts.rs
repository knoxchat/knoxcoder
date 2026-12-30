//! contrib/namedLayouts (namedLayouts.ts, namedLayoutsService.ts, namedLayouts.contribution.ts): with
//! `workbench.namedLayouts.enabled`, arrangements of the side bars, the panel, the editor groups and the view
//! containers pinned to the bars, stored by name in the application storage, that a window switches between.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use config::service::layout::{LayoutSettings, LayoutSettingsStore};
use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{App, Bounds, Context, Pixels, PromptLevel, Task, Window};
use serde_json::{Map, Value, json};
use storage::Storage;

use super::Workbench;
use super::editor_groups::MAIN_PART;
use super::layout::Part;
use super::part_grid::PartsLayoutState;
use crate::commands::{Outcome, Registration};
use crate::editor_grid::{GroupLayout, Orientation, SerializedNode};
use crate::main_thread_quick_open::Owner;
use crate::menus::{MenuAction, MenuId, menu_actions};
use crate::quick_input::{Entry, Event, Item, Kind, QuickInput, Severity};

pub(super) const ENABLED_SETTING: &str = "workbench.namedLayouts.enabled";
/// `DEFAULT_NAMED_LAYOUT_ID`: the window's own layout while no named layout is active.
const DEFAULT_ID: &str = "default";
/// `<prefix><id>.name` and `<prefix><id>.<state key>` in the application storage, so that all profiles have them.
const LAYOUT_PREFIX: &str = "workbench.namedLayouts.layout.";
const NAME_SUFFIX: &str = ".name";
/// The active layout of the window of a workspace.
const ACTIVE_KEY: &str = "workbench.namedLayouts.activeLayout";
/// The default layout's state while a named layout is active.
const DEFAULT_STATE_KEY: &str = "workbench.namedLayouts.defaultLayout";
const STATE_KEYS: [&str; 7] = ["sideBar", "panel", "auxiliaryBar", "editorGroups", "sideBarPinnedViewContainers", "panelPinnedViewContainers", "auxiliaryBarPinnedViewContainers"];
const PARTS: [(&str, Part); 3] = [("sideBar", Part::SideBar), ("panel", Part::Panel), ("auxiliaryBar", Part::AuxiliaryBar)];
/// abstractStorageService.ts `DEFAULT_FLUSH_INTERVAL`: how often the storage asks for the state to save
/// (`onWillSaveState`), and so how often the active named layout saves the window's changes.
const SAVE_INTERVAL: Duration = Duration::from_secs(60);
const PINNED: [(&str, Part); 3] = [("sideBarPinnedViewContainers", Part::SideBar), ("panelPinnedViewContainers", Part::Panel), ("auxiliaryBarPinnedViewContainers", Part::AuxiliaryBar)];

/// `INamedLayoutState`: each value under its state key, as upstream stores it.
type LayoutState = Map<String, Value>;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct NamedLayout {
    pub id: String,
    pub name: String,
}

#[derive(Default)]
pub(super) struct NamedLayouts {
    /// The active layout's id, read as the window restores.
    active: Option<String>,
    /// The state of the active layout as the window started with it, applied or saved it last; saving writes only what
    /// differs from it. `None` until the window restored its layout.
    baseline: Option<LayoutState>,
    /// Told when the window writes the settings of a named layout, so that the other windows read them again
    /// (`onDidChangeValue` of the application storage). Set once the window applied layout settings.
    settings_written: Option<mpsc::UnboundedSender<()>>,
    /// `registerLayoutEntries`: `workbench.action.switchToLayout.<id>` of each layout, with its registration.
    switch_commands: Vec<(String, Registration)>,
    /// The saving every `SAVE_INTERVAL`, from the window's restore on.
    periodic_save: Option<Task<()>>,
    /// Where the layout control in the title bar is, which its menu opens under.
    pub(super) control_bounds: Rc<Cell<Bounds<Pixels>>>,
}

/// namedLayoutsService.ts `NamedLayoutSettingsStore`: the settings of each named layout under `<prefix><id>.settings`
/// in the application storage, `{}` while none are stored, none for a layout that does not exist.
struct NamedLayoutSettingsStore {
    storage: Arc<Mutex<Storage>>,
    written: Option<mpsc::UnboundedSender<()>>,
}

impl LayoutSettingsStore for NamedLayoutSettingsStore {
    fn get_settings(&self, layout_id: &str) -> Option<String> {
        let storage = self.storage.lock().unwrap();
        stored_layout(&storage, layout_id).then(|| storage.get(&layout_key(layout_id, "settings")).unwrap_or("{}").to_owned())
    }

    fn set_settings(&self, layout_id: &str, content: &str) -> Result<(), String> {
        let mut storage = self.storage.lock().unwrap();
        if !stored_layout(&storage, layout_id) {
            return Err(crate::nls::localize_key(Some("vs/workbench/contrib/namedLayouts/browser/namedLayoutsService#unknownLayoutSettings"), "The layout does not exist.").into_owned());
        }
        storage.set(&layout_key(layout_id, "settings"), content.to_owned());
        drop(storage);
        if let Some(written) = &self.written {
            let _ = written.unbounded_send(());
        }
        Ok(())
    }
}

/// `hasStoredLayout`.
fn stored_layout(storage: &Storage, id: &str) -> bool {
    id != DEFAULT_ID && storage.get(&layout_key(id, "name")).is_some_and(|name| !name.trim().is_empty())
}

/// The layout name input of New Layout... and Rename Layout...: the layout it renames.
pub struct LayoutNameInput {
    renamed: Option<NamedLayout>,
}

impl Workbench {
    pub(super) fn register_named_layouts_actions(&mut self) {
        self.commands.register("workbench.action.switchLayout", |workbench, _, window, cx| {
            let layouts = workbench.named_layouts();
            workbench.pick_named_layout(layouts, &crate::nls::localize_key(Some("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#switchLayoutPlaceholder"), "Select the layout to switch to"), window, cx, |workbench, layout, window, cx| workbench.switch_to_named_layout(&layout, window, cx));
            Outcome::done()
        });
        self.commands.register("workbench.action.switchToDefaultLayout", |workbench, _, window, cx| {
            let default = workbench.named_layouts().remove(0);
            if workbench.switch_named_layout(&default.id, window, cx) {
                workbench.aria_status(&crate::nls::localize_args("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#switchedToDefaultLayout", "Switched to layout {0}.", &[&default.name]));
            }
            Outcome::done()
        });
        self.commands.register("workbench.action.newLayout", |workbench, _, window, cx| {
            workbench.input_layout_name(&crate::nls::localize_key(Some("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#newLayoutPrompt"), "Name of the new layout, created from the current layout of the window"), None, window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.saveLayout", |workbench, _, _, _| {
            if workbench.save_named_layout() {
                let name = workbench.active_named_layout().name;
                workbench.aria_status(&crate::nls::localize_args("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#savedLayout", "Saved layout {0}.", &[&name]));
            }
            Outcome::done()
        });
        self.commands.register("workbench.action.renameLayout", |workbench, _, window, cx| {
            let layouts = workbench.named_layouts().split_off(1);
            workbench.pick_named_layout(layouts, &crate::nls::localize_key(Some("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#renameLayoutPlaceholder"), "Select the layout to rename"), window, cx, |workbench, layout, window, cx| {
                let prompt = crate::nls::localize_args("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#renameLayoutPrompt", "New name of the layout {0}", &[&layout.name]);
                workbench.input_layout_name(&prompt, Some(layout), window, cx);
            });
            Outcome::done()
        });
        self.commands.register("workbench.action.deleteLayout", |workbench, _, window, cx| {
            let layouts = workbench.named_layouts().split_off(1);
            workbench.pick_named_layout(layouts, &crate::nls::localize_key(Some("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#deleteLayoutPlaceholder"), "Select the layout to delete"), window, cx, |workbench, layout, window, cx| {
                let detail = (layout.id == workbench.active_named_layout().id).then(|| crate::nls::localize_key(Some("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#deleteActiveLayoutDetail"), "It is the active layout, so the window switches to the default layout.").into_owned());
                let message = crate::nls::localize_args("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#deleteLayoutConfirmation", "Do you want to delete the layout {0}?", &[&layout.name]);
                cx.spawn_in(window, async move |workbench, cx| {
                    if !super::explorer_actions::confirm(&workbench, cx, PromptLevel::Warning, message, detail, &crate::nls::localize_key(Some("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#deleteLayoutButton"), "&&Delete")).await {
                        return;
                    }
                    let _ = workbench.update_in(cx, |workbench, window, cx| {
                        if workbench.delete_named_layout(&layout.id, window, cx) {
                            workbench.aria_status(&crate::nls::localize_args("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#deletedLayout", "Deleted layout {0}.", &[&layout.name]));
                        }
                    });
                })
                .detach();
            });
            Outcome::done()
        });
    }

    /// The context keys `activeNamedLayout` and `hasNamedLayouts` (`NamedLayoutsContribution`).
    pub(super) fn named_layouts_context(&self, context: &mut crate::contextkey::KeyContext) {
        let active = self.named_layouts.active.as_deref().filter(|id| self.has_stored_layout(id)).unwrap_or(DEFAULT_ID);
        context.insert("activeNamedLayout".into(), json!(active));
        context.insert("hasNamedLayouts".into(), json!(self.has_stored_named_layouts()));
    }

    /// `pickLayout`: the layouts with the active one described and active.
    fn pick_named_layout(&mut self, layouts: Vec<NamedLayout>, placeholder: &str, window: &mut Window, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, NamedLayout, &mut Window, &mut Context<Self>) + 'static) {
        let active = self.active_named_layout().id;
        let entries = layouts.iter().enumerate().map(|(index, layout)| Entry::Item(Item { handle: index as i64, label: layout.name.clone(), description: (layout.id == active).then(|| crate::nls::localize_key(Some("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#activeLayout"), "Active").into_owned()), ..Item::default() })).collect();
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.placeholder = Some(placeholder.to_owned());
        input.set_items(entries);
        if let Some(index) = layouts.iter().position(|layout| layout.id == active) {
            input.set_active_items(&[index as i64]);
        }
        let picked = self.choose(input, window, cx);
        cx.spawn_in(window, async move |workbench, cx| {
            let Some(index) = picked.await.ok().and_then(Result::ok).and_then(|picked| picked.as_i64()) else { return };
            let layout = layouts[index as usize].clone();
            let _ = workbench.update_in(cx, |workbench, window, cx| then(workbench, layout, window, cx));
        })
        .detach();
    }

    /// `inputLayoutName`: the name, checked as typed and again as accepted.
    fn input_layout_name(&mut self, prompt: &str, renamed: Option<NamedLayout>, window: &mut Window, cx: &mut Context<Self>) {
        let mut input = QuickInput::new(0, Kind::InputBox);
        input.prompt = Some(prompt.to_owned());
        input.placeholder = Some(crate::nls::localize_key(Some("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#layoutName"), "Layout name").into_owned());
        input.severity = Severity::Error;
        if let Some(layout) = &renamed {
            input.set_value(layout.name.clone());
        }
        let id = self.quick_inputs.add(input, Owner::LayoutName(LayoutNameInput { renamed }));
        self.show_quick_input(id, window, cx);
        self.flush_quick_input_events(window, cx);
    }

    pub(crate) fn layout_name_event(&mut self, id: i64, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Owner::LayoutName(input)) = self.quick_inputs.owner(id) else { return };
        let renamed = input.renamed.clone();
        let value = self.quick_inputs.get(id).map(|input| input.input_box.value.clone()).unwrap_or_default();
        match event {
            Event::ChangeValue(value) => {
                let message = self.layout_name_error(&value, renamed.as_ref());
                if let Some(input) = self.quick_inputs.get_mut(id) {
                    input.validation_message = message;
                }
                self.flush_quick_input_events(window, cx);
            }
            Event::Accept(_) => {
                // Another window can have created a layout with the name since it was typed.
                let message = self.layout_name_error(&value, renamed.as_ref());
                if let Some(input) = self.quick_inputs.get_mut(id) {
                    input.validation_message = message.clone();
                }
                if message.is_some() {
                    return self.flush_quick_input_events(window, cx);
                }
                self.hide_quick_input_by_id(id, window, cx);
                let name = value.trim().to_owned();
                match renamed {
                    None => {
                        if let Some(layout) = self.create_named_layout(&name, window, cx) {
                            self.aria_status(&crate::nls::localize_args("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#createdLayout", "Created layout {0} and switched to it.", &[&layout.name]));
                        }
                    }
                    Some(layout) if name != layout.name => match self.rename_named_layout(&layout.id, &name, cx) {
                        true => self.aria_status(&crate::nls::localize_args("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#renamedLayout", "Renamed layout {0} to {1}.", &[&layout.name, &name])),
                        false => self.announce_if_deleted(&layout),
                    },
                    Some(_) => {}
                }
            }
            Event::Hide => self.quick_inputs.remove(id),
            _ => {}
        }
    }

    fn layout_name_error(&self, value: &str, renamed: Option<&NamedLayout>) -> Option<String> {
        let name = value.trim();
        if name.is_empty() {
            return Some(crate::nls::localize_key(Some("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#layoutNameEmpty"), "Provide a name for the layout.").into_owned());
        }
        // 1.151.0 (#352187): menus strip icon syntax such as `$(gear)` from their entries and pickers render it as an icon.
        if crate::command_palette::strip_icons(name) != name {
            return Some(crate::nls::localize_args("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#layoutNameIcon", "A layout name can't contain icon syntax such as {0}.", &["\\$(gear)"]));
        }
        let taken = self.named_layouts().iter().any(|layout| Some(&layout.id) != renamed.map(|layout| &layout.id) && layout.name.to_lowercase() == name.to_lowercase());
        taken.then(|| crate::nls::localize_args("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#layoutNameExists", "A layout with the name {0} already exists.", &[name]))
    }

    /// `switchToLayout`: the active layout stays as it is.
    fn switch_to_named_layout(&mut self, layout: &NamedLayout, window: &mut Window, cx: &mut Context<Self>) {
        if layout.id == self.active_named_layout().id {
            return;
        }
        match self.switch_named_layout(&layout.id, window, cx) {
            true => self.aria_status(&crate::nls::localize_args("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#switchedLayout", "Switched to layout {0}.", &[&layout.name])),
            false => self.announce_if_deleted(layout),
        }
    }

    /// `registerLayoutEntries`'s commands: `workbench.action.switchToLayout.<id>` switches to the layout, for each layout
    /// listed. Registered again as the layouts change, so that a deleted layout has none.
    fn register_switch_to_layout_commands(&mut self) {
        for (id, registration) in std::mem::take(&mut self.named_layouts.switch_commands) {
            self.commands.dispose(&id, registration);
        }
        for layout in self.named_layouts() {
            let id = format!("workbench.action.switchToLayout.{}", layout.id);
            let registration = self.commands.register(id.clone(), move |workbench, _, window, cx| {
                workbench.switch_to_named_layout(&layout, window, cx);
                Outcome::done()
            });
            self.named_layouts.switch_commands.push((id, registration));
        }
    }

    /// namedLayouts.contribution.ts `NamedLayoutsMenu`: the layouts as its `navigation` group, the active one checked,
    /// then what the window shows and the actions that manage the layouts. A layout's name is its label as it is, as a
    /// native menu shows it: the port's menus take no single `&` for a mnemonic.
    pub(super) fn named_layouts_menu_actions(&self, context: &dyn crate::contextkey::Context) -> Vec<MenuAction> {
        let active = self.active_layout_id();
        let mut actions: Vec<MenuAction> = self
            .named_layouts()
            .into_iter()
            .map(|layout| MenuAction::Command { checked: layout.id == active, id: format!("workbench.action.switchToLayout.{}", layout.id), title: layout.name, enabled: true, alt: None })
            .collect();
        let rest = menu_actions(&self.menus, MenuId::NamedLayoutsMenu, context);
        if !rest.is_empty() {
            actions.push(MenuAction::Separator);
            actions.extend(rest);
        }
        actions
    }

    /// `updateLayoutControlEntry`: the title, hover and accessible name of the layout control, which names the active
    /// layout once the window restored.
    pub(super) fn layout_control_title(&self) -> String {
        match self.named_layouts.baseline {
            Some(_) => crate::nls::localize_args("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#activeLayoutControl", "Layout: {0}", &[&self.active_named_layout().name]),
            None => crate::nls::localize_key(Some("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#layoutControl"), "Layout").into_owned(),
        }
    }

    /// The layout control's `SubmenuItemAction`: `NamedLayoutsMenu` under the button.
    pub(super) fn show_named_layouts_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.forget_deleted_named_layout();
        let context = self.key_context(window);
        let actions = self.named_layouts_menu_actions(&context);
        let anchor = self.named_layouts.control_bounds.get();
        self.show_context_menu_actions(actions, &context, anchor, Vec::new(), window, cx);
    }

    /// Whether the layout control in the title bar is the button of `NamedLayoutsMenu`, in place of the toggles and
    /// Customize Layout... (`LayoutSettings.NAMED_LAYOUTS` in the `when` of each).
    pub(super) fn named_layouts_control(&self) -> bool {
        self.named_layouts_enabled()
    }

    /// `announceIfDeleted`: while named layouts are disabled, the layout still exists.
    fn announce_if_deleted(&mut self, layout: &NamedLayout) {
        if !self.named_layouts().iter().any(|other| other.id == layout.id) {
            self.aria_status(&crate::nls::localize_args("vs/workbench/contrib/namedLayouts/browser/namedLayouts.contribution#layoutNoLongerExists", "The layout {0} no longer exists.", &[&layout.name]));
        }
    }

    fn named_layouts_enabled(&self) -> bool {
        self.setting(ENABLED_SETTING) == true
    }

    /// `layouts`: the default layout, then the named ones by name.
    pub(super) fn named_layouts(&self) -> Vec<NamedLayout> {
        let mut stored = self.stored_named_layouts();
        stored.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.name.cmp(&b.name)));
        stored.insert(0, NamedLayout { id: DEFAULT_ID.into(), name: crate::nls::localize_key(Some("vs/workbench/contrib/namedLayouts/browser/namedLayoutsService#defaultLayout"), "Default").into_owned() });
        stored
    }

    /// `activeLayout`: a layout another window deleted leaves the default layout active.
    pub(super) fn active_named_layout(&self) -> NamedLayout {
        let active = self.named_layouts.active.as_deref().unwrap_or(DEFAULT_ID);
        let mut layouts = self.named_layouts();
        let index = layouts.iter().position(|layout| layout.id == active).unwrap_or(0);
        layouts.swap_remove(index)
    }

    fn stored_named_layouts(&self) -> Vec<NamedLayout> {
        let storage = self.application_storage.lock().unwrap();
        let mut layouts = Vec::new();
        for (key, name) in storage.items_with_prefix(LAYOUT_PREFIX) {
            let Some(id) = key[LAYOUT_PREFIX.len()..].strip_suffix(NAME_SUFFIX) else { continue };
            if id != DEFAULT_ID && !name.trim().is_empty() {
                layouts.push(NamedLayout { id: id.to_owned(), name: name.trim().to_owned() });
            }
        }
        layouts
    }

    /// `hasNamedLayouts`, read as each key context is built: the layouts' keys only, unsorted.
    fn has_stored_named_layouts(&self) -> bool {
        let storage = self.application_storage.lock().unwrap();
        storage.items_with_prefix(LAYOUT_PREFIX).any(|(key, name)| key[LAYOUT_PREFIX.len()..].strip_suffix(NAME_SUFFIX).is_some_and(|id| id != DEFAULT_ID) && !name.trim().is_empty())
    }

    fn has_stored_layout(&self, id: &str) -> bool {
        stored_layout(&self.application_storage.lock().unwrap(), id)
    }

    fn active_layout_id(&self) -> String {
        self.active_named_layout().id
    }

    /// `onDidChangeStoredLayouts`: the active layout deleted in another window leaves the window's arrangement as its
    /// default layout. The port reads the shared storage when it acts, not on a change event.
    fn forget_deleted_named_layout(&mut self) {
        if self.named_layouts.baseline.is_some() && self.named_layouts.active.as_deref().is_some_and(|id| !self.has_stored_layout(id)) {
            self.set_active_named_layout(DEFAULT_ID);
        }
    }

    /// `createLayout`: a named layout from the window's layout, made active; the default layout keeps the window's.
    pub(super) fn create_named_layout(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) -> Option<NamedLayout> {
        self.forget_deleted_named_layout();
        if self.named_layouts.baseline.is_none() || !self.named_layouts_enabled() {
            return None;
        }
        self.show_full_arrangement(window, cx);
        let state = self.capture_layout_state();
        if self.active_layout_id() == DEFAULT_ID {
            let default = self.capture_layout_state();
            self.store_default_layout_state(&default);
        }
        let layout = NamedLayout { id: crate::debug::generate_uuid(), name: name.trim().to_owned() };
        assert!(!layout.name.is_empty(), "A layout needs a name.");
        self.store_layout_state(&layout.id, &state);
        let active = self.active_layout_id();
        let mut storage = self.application_storage.lock().unwrap();
        // A layout created from a named layout looks the same, also in the settings that the named layout defines.
        if let Some(settings) = (active != DEFAULT_ID).then(|| storage.get(&layout_key(&active, "settings")).map(str::to_owned)).flatten() {
            storage.set(&layout_key(&layout.id, "settings"), settings);
        }
        // Other windows list a layout once it has a name, so the name is stored last.
        storage.set(&layout_key(&layout.id, "name"), layout.name.clone());
        drop(storage);
        self.set_active_named_layout(&layout.id);
        self.apply_named_layout_settings(cx);
        self.named_layouts_stored(cx);
        Some(layout)
    }

    /// `switchLayout`: saves the active layout and applies `id`. False when another window deleted it, or while
    /// named layouts are disabled.
    pub(super) fn switch_named_layout(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.forget_deleted_named_layout();
        if self.named_layouts.baseline.is_none() || !self.named_layouts_enabled() {
            return false;
        }
        if id == self.active_layout_id() {
            return true;
        }
        if id != DEFAULT_ID && !self.has_stored_layout(id) {
            return false;
        }
        self.show_full_arrangement(window, cx);
        if self.active_layout_id() == DEFAULT_ID {
            let default = self.capture_layout_state();
            self.store_default_layout_state(&default);
        } else {
            self.save_active_named_layout();
        }
        if id == DEFAULT_ID {
            self.apply_default_layout(window, cx);
        } else {
            let state = self.read_layout_state(id);
            self.apply_layout_state(&state, window, cx);
            self.set_active_named_layout(id);
        }
        self.apply_named_layout_settings(cx);
        true
    }

    /// `saveLayout`: false while named layouts are disabled.
    pub(super) fn save_named_layout(&mut self) -> bool {
        self.forget_deleted_named_layout();
        if self.named_layouts.baseline.is_none() || !self.named_layouts_enabled() {
            return false;
        }
        self.save_active_named_layout();
        true
    }

    pub(super) fn rename_named_layout(&mut self, id: &str, name: &str, cx: &mut Context<Self>) -> bool {
        if !self.named_layouts_enabled() || !self.has_stored_layout(id) {
            return false;
        }
        let name = name.trim();
        assert!(!name.is_empty(), "A layout needs a name.");
        self.application_storage.lock().unwrap().set(&layout_key(id, "name"), name.to_owned());
        // The Layout tab of the Settings editor names the active layout.
        self.apply_named_layout_settings(cx);
        self.named_layouts_stored(cx);
        true
    }

    /// `deleteLayout`: the default layout applies first when `id` is active.
    pub(super) fn delete_named_layout(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        assert_ne!(id, DEFAULT_ID, "The default layout cannot be deleted.");
        self.forget_deleted_named_layout();
        if self.named_layouts.baseline.is_none() || !self.named_layouts_enabled() {
            return false;
        }
        if id == self.active_layout_id() {
            self.show_full_arrangement(window, cx);
            self.apply_default_layout(window, cx);
        }
        // Other windows stop listing a layout once it has no name, so the name is removed first.
        let mut storage = self.application_storage.lock().unwrap();
        for key in std::iter::once("name").chain(STATE_KEYS).chain(["settings"]) {
            storage.delete(&layout_key(id, key));
        }
        drop(storage);
        self.apply_named_layout_settings(cx);
        self.named_layouts_stored(cx);
        true
    }

    /// The window restored its parts and editors: it applies what differs from its active layout as stored, as part
    /// sizes are stored per profile and other windows can have changed the layout (`whenRestored`). A window without a
    /// named layout active shares the profile's pinned view containers
    /// (`shareProfilePinnedViewContainersUnlessNamedLayoutActive`).
    pub(super) fn restore_named_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.named_layouts.baseline.is_some() {
            return;
        }
        let stored = self.workspace_storage.lock().unwrap().get(ACTIVE_KEY).map(str::to_owned);
        self.named_layouts.active = stored.clone().filter(|id| self.has_stored_layout(id));
        if stored.is_some() && self.named_layouts.active.is_none() {
            // The active layout was deleted in another window: the window keeps its arrangement as its default layout.
            self.store_active_layout_id();
        }
        let active = self.active_layout_id();
        if self.named_layouts_enabled() && active != DEFAULT_ID {
            let state = self.read_layout_state(&active);
            self.apply_layout_changes(&state, window, cx);
        }
        self.update_window_pinned_view_containers();
        self.named_layouts.baseline = Some(self.capture_baseline());
        self.apply_named_layout_settings(cx);
        // `onWillSaveState`: the storage asks for the state every `SAVE_INTERVAL`, and the active layout saves then.
        self.named_layouts.periodic_save = Some(cx.spawn(async move |workbench, cx| {
            loop {
                cx.background_executor().timer(SAVE_INTERVAL).await;
                if workbench.update(cx, |workbench, _| workbench.save_named_layout_on_shutdown()).is_err() {
                    break;
                }
            }
        }));
    }

    /// `applyNamedLayoutSettings`: the window gets the settings of the active named layout, over its user, workspace and
    /// folder settings, or none while the default layout is active or named layouts are disabled.
    pub(super) fn apply_named_layout_settings(&mut self, cx: &mut Context<Self>) {
        let before = self.model_creation_options();
        if self.named_layouts.settings_written.is_none() {
            let (sender, mut receiver) = mpsc::unbounded();
            self.named_layouts.settings_written = Some(sender);
            cx.spawn(async move |_, cx| {
                while receiver.next().await.is_some() {
                    cx.update(notify_named_layouts_stored);
                }
            })
            .detach();
        }
        let previous = self.settings.lock().unwrap().layout_settings().map(|layout| layout.id.clone());
        let change = self.update_named_layout_settings();
        let mut settings = self.settings.lock().unwrap();
        let association_changed = previous.as_deref() != settings.layout_settings().map(|layout| layout.id.as_str());
        let changes = settings.layout_file_changes();
        drop(settings);
        if association_changed || !changes.is_empty() {
            let mut event = json!({ "created": [], "changed": [], "deleted": [] });
            if association_changed {
                event["changed"] = json!([{ "$mid": 1, "scheme": "vscode", "authority": "schemas-associations", "path": "/schemas-associations.json", "query": "" }]);
            }
            for (kind, path) in changes {
                event[kind].as_array_mut().unwrap().push(crate::editor::uri_value(config::service::layout::LAYOUT_SETTINGS_SCHEME, std::path::Path::new(&path)));
            }
            drop(self.host.call("ExtHostFileSystemEventService", "$onFileEvent", vec![event]));
        }
        if !change.is_empty() {
            self.configuration_changed(&change, before, cx);
        }
        self.register_switch_to_layout_commands();
    }

    /// `applyNamedLayoutSettingsAtStartup` and `applyLayoutSettings` without the listeners: the settings of the window's
    /// active named layout, read from the workspace storage while the window restores.
    pub(super) fn update_named_layout_settings(&mut self) -> config::model::Change {
        let active = match self.named_layouts.baseline {
            Some(_) => self.named_layouts.active.clone(),
            None => self.workspace_storage.lock().unwrap().get(ACTIVE_KEY).map(str::to_owned),
        };
        let enabled = self.named_layouts_enabled();
        let storage = self.application_storage.lock().unwrap();
        let layout = active.filter(|id| enabled && stored_layout(&storage, id)).map(|id| {
            let name = storage.get(&layout_key(&id, "name")).unwrap_or_default().trim().to_owned();
            LayoutSettings { id, name }
        });
        drop(storage);
        let store = NamedLayoutSettingsStore { storage: self.application_storage.clone(), written: self.named_layouts.settings_written.clone() };
        let mut settings = self.settings.lock().unwrap();
        settings.set_layout_settings_store(Arc::new(store));
        settings.set_layout_settings(layout)
    }

    /// The window created, renamed or deleted a named layout: the other windows list it, and read the settings of their
    /// active layout again (`onDidChangeStoredLayouts`).
    fn named_layouts_stored(&self, cx: &mut Context<Self>) {
        cx.defer(notify_named_layouts_stored);
    }

    /// `onDidChangeStoredLayouts` of another window's change: the active layout deleted leaves the default layout active,
    /// another name or other settings apply.
    pub(super) fn named_layouts_changed_elsewhere(&mut self, cx: &mut Context<Self>) {
        self.forget_deleted_named_layout();
        self.apply_named_layout_settings(cx);
        // File changes from the Settings UI or another window refresh only clean models.
        let scheme = config::service::layout::LAYOUT_SETTINGS_SCHEME;
        let paths: Vec<_> = self.editors.all_editors().filter(|model| model.document().scheme == scheme).map(|model| (model.document().path.clone(), model.is_dirty())).collect();
        for (path, dirty) in paths {
            if !dirty && let Ok(text) = self.read_layout_text(&path) {
                self.update_model(scheme, &path, &text, true, cx);
            }
            if self.editors.model(super::save_conflict::CONFLICT_RESOLUTION_SCHEME, &path).is_some() {
                let _ = self.read_conflict_resolution_model(scheme, &path, cx);
            }
        }
        cx.notify();
    }

    /// `onWillSaveState`: the active layout saves as the window closes, and every `SAVE_INTERVAL`.
    pub(super) fn save_named_layout_on_shutdown(&mut self) {
        self.forget_deleted_named_layout();
        if self.named_layouts_enabled() {
            self.save_active_named_layout();
        }
    }

    /// `onDidEndZenMode`: a window that started in Zen mode has no parts in its baseline. It applies the active layout's
    /// parts, which other windows can have changed, and takes them into its baseline.
    pub(super) fn named_layout_zen_mode_ended(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(baseline) = &self.named_layouts.baseline else { return };
        if PARTS.iter().any(|(key, _)| baseline.contains_key(*key)) {
            return;
        }
        let active = self.active_layout_id();
        if self.named_layouts_enabled() && active != DEFAULT_ID {
            let mut stored = self.read_layout_state(&active);
            stored.retain(|key, _| PARTS.iter().any(|(part, _)| part == key));
            self.apply_layout_changes(&stored, window, cx);
        }
        let current = self.capture_layout_state();
        let baseline = self.named_layouts.baseline.as_mut().expect("checked above");
        for (key, _) in PARTS {
            if let Some(part) = current.get(key) {
                baseline.insert(key.into(), part.clone());
            }
        }
    }

    /// `onDidRestoreMaximizedGroup`: a window that started with a maximized editor group takes its grid into its
    /// baseline once the group is restored.
    pub(super) fn named_layout_group_restored(&mut self) {
        let Some(groups) = self.main_editor_groups_layout() else { return };
        if let Some(baseline) = self.named_layouts.baseline.as_mut().filter(|baseline| !baseline.contains_key("editorGroups")) {
            baseline.insert("editorGroups".into(), groups);
        }
    }

    /// `onDidChangeEnablement`: disabled, the window shares the profile's pinned view containers; enabled again, it has
    /// the active named layout's as stored.
    pub(super) fn named_layouts_enablement_changed(&mut self, cx: &mut Context<Self>) {
        // While named layouts are disabled the window has no layout settings; the window that still restores gets the
        // settings of the active layout already.
        self.apply_named_layout_settings(cx);
        let active = self.active_layout_id();
        if self.named_layouts.baseline.is_none() || !self.named_layouts_enabled() || active == DEFAULT_ID {
            return self.update_window_pinned_view_containers();
        }
        let state = self.read_layout_state(&active);
        for (key, part) in PINNED {
            let pinned = state.get(key).and_then(Value::as_array).cloned().unwrap_or_else(|| self.pinned_view_containers(part));
            self.set_window_pinned_view_containers(part, Some(pinned));
        }
        let bars = self.capture_bar_pinned_view_containers();
        self.named_layouts.baseline.as_mut().expect("checked above").extend(bars);
    }

    /// `onDidChangePinnedViewContainers`: the pinned view containers save into the active named layout as they change.
    pub(super) fn named_layout_pinned_view_containers_changed(&mut self) {
        let Some(baseline) = self.named_layouts.baseline.clone() else { return };
        if self.named_layouts_enabled() && self.active_layout_id() != DEFAULT_ID {
            let pinned = self.capture_registered_pinned_view_containers();
            self.save_layout_changes(&baseline, &pinned);
        }
    }

    /// `onDidRemoveViewContainers`: a part that showed a view container as it went away opened another one or hid,
    /// which is not a change of the layout: the layout keeps the view container until the user opens another one in
    /// that part. A view container the user opened since the baseline replaces the layout's at once, as the part no
    /// longer shows it.
    pub(super) fn named_layout_view_containers_removed(&mut self, shown: &[(Part, &str)]) {
        let parts = self.parts_layout_state().filter(|_| !self.zen_mode.active);
        let (Some(parts), Some(mut baseline)) = (parts, self.named_layouts.baseline.clone()) else { return };
        if shown.is_empty() {
            return;
        }
        let shown_in = |part: Part| shown.iter().find(|(location, _)| *location == part).map(|(_, id)| *id);
        let mut shown_parts = LayoutState::new();
        for (key, part) in PARTS {
            if let (Some(value), Some(id)) = (baseline.get(key), shown_in(part)) {
                let mut value = value.clone();
                value["viewContainerId"] = json!(id);
                shown_parts.insert(key.into(), value);
            }
        }
        let opened = changes(&shown_parts, &baseline);
        let active = self.active_layout_id();
        if !opened.is_empty() && self.named_layouts_enabled() && self.has_stored_layout(&active) {
            let stored = self.read_layout_state(&active);
            self.store_layout_state(&active, &with_changes(&stored, &opened, &shown_parts));
        }
        for (key, part) in PARTS {
            let Some(Value::Object(value)) = baseline.get_mut(key).filter(|_| shown_in(part).is_some()) else { continue };
            // A part that hid keeps its size and position, which the user can have changed.
            let current = parts.part_json(part);
            let names: &[&str] = if current["visible"] == true { &["viewContainerId"] } else { &["viewContainerId", "visible", "maximized"] };
            for name in names {
                if let Some(current) = current.get(*name) {
                    value.insert((*name).to_owned(), current.clone());
                }
            }
        }
        self.named_layouts.baseline = Some(baseline);
    }

    /// `saveActiveLayout`: what the window changed since the baseline into the stored layout. The default layout is
    /// what the window shows: it only drops the editor grid it kept once the editor groups change.
    fn save_active_named_layout(&mut self) {
        let Some(baseline) = self.named_layouts.baseline.clone() else { return };
        let current = self.capture_layout_state();
        if self.active_layout_id() == DEFAULT_ID {
            let groups: LayoutState = current.get("editorGroups").map(|groups| ("editorGroups".to_owned(), groups.clone())).into_iter().collect();
            if changes(&groups, &baseline).contains_key("editorGroups") {
                self.workspace_storage.lock().unwrap().delete(DEFAULT_STATE_KEY);
            }
            return;
        }
        self.save_layout_changes(&baseline, &current);
    }

    /// `saveChanges`: the values of `current` that differ from `baseline` into the stored layout, and into the baseline.
    /// Only the view containers registered in their bars compare.
    fn save_layout_changes(&mut self, baseline: &LayoutState, current: &LayoutState) {
        let active = self.active_layout_id();
        if !self.has_stored_layout(&active) {
            return;
        }
        let registered_baseline = self.with_registered_pinned_view_containers(baseline);
        let changed = changes(&self.with_registered_pinned_view_containers(current), &registered_baseline);
        let stored = self.read_layout_state(&active);
        let mut written = with_changes(&stored, &changed, current);
        written.extend(with_pinned_view_container_changes(&stored, &registered_baseline, &changed));
        self.store_layout_state(&active, &written);
        let bars = self.capture_bar_pinned_view_containers();
        let mut next = baseline.clone();
        next.extend(with_changes(baseline, &changed, current));
        for (key, _) in PINNED {
            if changed.contains_key(key) {
                next.insert(key.into(), bars[key].clone());
            }
        }
        self.named_layouts.baseline = Some(next);
    }

    /// `applyDefaultLayout`: the default layout's stored state, made active.
    fn apply_default_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(state) = self.read_default_layout_state() {
            self.apply_layout_state(&state, window, cx);
        }
        self.set_active_named_layout(DEFAULT_ID);
    }

    fn set_active_named_layout(&mut self, id: &str) {
        self.named_layouts.active = (id != DEFAULT_ID).then(|| id.to_owned());
        self.store_active_layout_id();
        self.update_window_pinned_view_containers();
        self.named_layouts.baseline = Some(self.capture_baseline());
    }

    fn store_active_layout_id(&self) {
        let mut storage = self.workspace_storage.lock().unwrap();
        match &self.named_layouts.active {
            Some(id) => storage.set(ACTIVE_KEY, id.clone()),
            // While the default layout is active, its state is what the window shows.
            None => {
                storage.delete(ACTIVE_KEY);
                storage.delete(DEFAULT_STATE_KEY);
            }
        }
    }

    /// `updateWindowPinnedViewContainers`: a named layout active, the bars have the window's own pinned view
    /// containers; else they share the profile's.
    fn update_window_pinned_view_containers(&mut self) {
        let own = self.named_layouts_enabled() && self.active_layout_id() != DEFAULT_ID;
        for (_, part) in PINNED {
            let pinned = own.then(|| self.pinned_view_containers(part));
            self.set_window_pinned_view_containers(part, pinned);
        }
    }

    /// `captureState`: Zen mode hides the parts and a maximized editor group the other groups, so they are left out then.
    fn capture_layout_state(&self) -> LayoutState {
        let mut state = LayoutState::new();
        if let Some(parts) = self.parts_layout_state().filter(|_| !self.zen_mode.active) {
            for (key, part) in PARTS {
                state.insert(key.into(), parts.part_json(part));
            }
        }
        if let Some(groups) = self.main_editor_groups_layout() {
            state.insert("editorGroups".into(), groups);
        }
        state.extend(self.capture_registered_pinned_view_containers());
        state
    }

    /// `captureBaseline`: the state with the pinned view containers as the bars have them.
    fn capture_baseline(&self) -> LayoutState {
        let mut state = self.capture_layout_state();
        state.extend(self.capture_bar_pinned_view_containers());
        state
    }

    fn capture_registered_pinned_view_containers(&self) -> LayoutState {
        PINNED.iter().map(|&(key, part)| (key.to_owned(), Value::Array(self.registered_pinned_view_containers(part)))).collect()
    }

    fn capture_bar_pinned_view_containers(&self) -> LayoutState {
        PINNED.iter().map(|&(key, part)| (key.to_owned(), Value::Array(self.pinned_view_containers(part)))).collect()
    }

    /// `getPinnedViewContainers` of the bar for the view containers registered in its part.
    fn registered_pinned_view_containers(&self, part: Part) -> Vec<Value> {
        let registered = self.bar_items(part);
        self.pinned_view_containers(part).into_iter().filter(|item| registered.iter().any(|(id, _)| item["id"] == *id)).collect()
    }

    /// `viewDescriptorService.getViewContainerById`: a view container registered in one of the parts.
    fn is_view_container_registered(&self, id: &str) -> bool {
        PARTS.iter().any(|&(_, part)| self.part_shows_container(part, id))
    }

    fn with_registered_pinned_view_containers(&self, state: &LayoutState) -> LayoutState {
        let mut state = state.clone();
        for (key, part) in PINNED {
            let registered = self.bar_items(part);
            if let Some(Value::Array(items)) = state.get_mut(key) {
                items.retain(|item| registered.iter().any(|(id, _)| item["id"] == *id));
            }
        }
        state
    }

    /// `applyChanges`: what of `state` differs from what the window shows; the editor groups first, as they can restore
    /// a maximized part. A view container the window does not have does not count.
    fn apply_layout_changes(&mut self, state: &LayoutState, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.capture_layout_state();
        if current.contains_key("editorGroups") {
            let groups: LayoutState = state.get("editorGroups").map(|groups| ("editorGroups".to_owned(), groups.clone())).into_iter().collect();
            self.apply_layout_state(&changed_parts(&groups, &current), window, cx);
        }
        let mut wanted = LayoutState::new();
        for (key, _) in PARTS {
            if let Some(mut part) = state.get(key).cloned() {
                let missing = part["viewContainerId"].as_str().is_some_and(|id| !self.is_view_container_registered(id));
                if missing {
                    part.as_object_mut().expect("a valid part").remove("viewContainerId");
                }
                wanted.insert(key.into(), part);
            }
        }
        for (key, _) in PINNED {
            if let Some(pinned) = state.get(key) {
                wanted.insert(key.into(), pinned.clone());
            }
        }
        let current = self.capture_layout_state();
        self.apply_layout_state(&changed_parts(&wanted, &current), window, cx);
    }

    /// `applyState`: the editor groups, then the parts, which Zen mode hides, then the pinned view containers.
    fn apply_layout_state(&mut self, state: &LayoutState, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((orientation, groups)) = state.get("editorGroups").and_then(editor_groups_from_json) {
            self.in_part(MAIN_PART, |workbench| workbench.apply_editor_layout(orientation, &groups, window, cx));
        }
        let parts = self.parts_layout_state().filter(|_| !self.zen_mode.active);
        if let Some(mut parts) = parts.filter(|_| PARTS.iter().any(|(key, _)| state.contains_key(*key))) {
            for (key, part) in PARTS {
                let Some((layout, position)) = state.get(key).and_then(|value| PartsLayoutState::part_from_json(value, part)) else { continue };
                match part {
                    Part::SideBar => parts.side_bar = layout,
                    Part::Panel => {
                        parts.panel = layout;
                        parts.panel_position = position.expect("a panel has its position");
                    }
                    _ => parts.auxiliary_bar = layout,
                }
            }
            self.apply_parts_layout_state(&parts, window, cx);
        }
        for (key, part) in PINNED {
            if let Some(pinned) = state.get(key).and_then(Value::as_array) {
                self.set_window_pinned_view_containers(part, Some(pinned.clone()));
            }
        }
    }

    /// `showFullArrangement`: Zen mode ends and a maximized editor group is restored first.
    fn show_full_arrangement(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.zen_mode.active {
            self.toggle_zen_mode(false, window, cx);
        }
        if self.editor_groups.part_grid(MAIN_PART).is_some_and(|grid| grid.is_maximized()) {
            self.in_part(MAIN_PART, |workbench| drop(workbench.execute_command("workbench.action.toggleMaximizeEditorGroup", Vec::new(), window, cx)));
        }
    }

    /// editorPart.ts `getLayout` of the main part with the groups' sizes as fractions of their row or column
    /// (`toFractions`); `None` while a group is maximized and hides the others.
    fn main_editor_groups_layout(&self) -> Option<Value> {
        let Some(grid) = self.editor_groups.part_grid(MAIN_PART) else { return Some(json!({ "orientation": 0, "groups": [{ "size": 1 }] })) };
        if grid.is_maximized() {
            return None;
        }
        let (SerializedNode::Branch { children, .. }, orientation, ..) = grid.serialize() else { unreachable!("the root is a branch") };
        let orientation = if orientation == Orientation::Vertical { 1 } else { 0 };
        Some(json!({ "orientation": orientation, "groups": fractions(&children) }))
    }

    fn read_layout_state(&self, id: &str) -> LayoutState {
        let storage = self.application_storage.lock().unwrap();
        valid_layout_state(|key| storage.get(&layout_key(id, key)).and_then(|value| serde_json::from_str(value).ok()))
    }

    fn store_layout_state(&self, id: &str, state: &LayoutState) {
        let mut storage = self.application_storage.lock().unwrap();
        for key in STATE_KEYS {
            if let Some(value) = state.get(key) {
                storage.set(&layout_key(id, key), value.to_string());
            }
        }
    }

    fn read_default_layout_state(&self) -> Option<LayoutState> {
        let value: Value = serde_json::from_str(self.workspace_storage.lock().unwrap().get(DEFAULT_STATE_KEY)?).ok()?;
        value.is_object().then(|| valid_layout_state(|key| Some(value[key].clone())))
    }

    /// The default layout shares the profile's pinned view containers, so it stores only the parts and editor groups.
    fn store_default_layout_state(&self, state: &LayoutState) {
        let stored: LayoutState = ["sideBar", "panel", "auxiliaryBar", "editorGroups"].into_iter().filter_map(|key| Some((key.to_owned(), state.get(key)?.clone()))).collect();
        self.workspace_storage.lock().unwrap().set(DEFAULT_STATE_KEY, Value::Object(stored).to_string());
    }
}

/// The windows read the named layouts and their settings again after one of them stored a change.
fn notify_named_layouts_stored(cx: &mut App) {
    for handle in cx.windows().into_iter().filter_map(|handle| handle.downcast::<Workbench>()) {
        let _ = handle.update(cx, |workbench, _, cx| workbench.named_layouts_changed_elsewhere(cx));
    }
}

fn layout_key(id: &str, key: &str) -> String {
    format!("{LAYOUT_PREFIX}{id}.{key}")
}

/// `toFractions`: each row's or column's sizes as fractions of their sum, with four decimals.
fn fractions(nodes: &[SerializedNode]) -> Vec<Value> {
    let size = |node: &SerializedNode| match node {
        SerializedNode::Leaf { size, .. } | SerializedNode::Branch { size, .. } => f64::from(*size),
    };
    let total: f64 = nodes.iter().map(size).sum();
    let mut groups = Vec::new();
    for node in nodes {
        let mut group = Map::new();
        if total > 0. && size(node) > 0. {
            group.insert("size".into(), number((size(node) / total * 10000.).round() / 10000.));
        }
        if let SerializedNode::Branch { children, .. } = node {
            group.insert("groups".into(), Value::Array(fractions(children)));
        }
        groups.push(Value::Object(group));
    }
    groups
}

/// A whole number as an integer, as `JSON.stringify` writes it.
fn number(value: f64) -> Value {
    if value.fract() == 0. { json!(value as i64) } else { json!(value) }
}

fn editor_groups_from_json(value: &Value) -> Option<(Orientation, Vec<GroupLayout>)> {
    let orientation = if value["orientation"] == 1 { Orientation::Vertical } else { Orientation::Horizontal };
    Some((orientation, group_layouts(value["groups"].as_array()?)))
}

pub(super) fn group_layouts(groups: &[Value]) -> Vec<GroupLayout> {
    groups.iter().map(|group| GroupLayout { size: group["size"].as_f64().map(|size| size as f32), groups: group["groups"].as_array().map(|groups| group_layouts(groups)).unwrap_or_default() }).collect()
}

/// `toNamedLayoutState`: the values of `read` that are valid; a part that is not keeps what the window shows.
fn valid_layout_state(read: impl Fn(&str) -> Option<Value>) -> LayoutState {
    let mut state = LayoutState::new();
    for (key, part) in PARTS {
        if let Some(value) = read(key).filter(|value| PartsLayoutState::part_from_json(value, part).is_some()) {
            state.insert(key.into(), value);
        }
    }
    if let Some(value) = read("editorGroups").filter(is_editor_group_layout) {
        state.insert("editorGroups".into(), value);
    }
    for (key, _) in PINNED {
        if let Some(value) = read(key).filter(is_pinned_view_containers) {
            state.insert(key.into(), value);
        }
    }
    state
}

fn is_pinned_view_containers(value: &Value) -> bool {
    value.as_array().is_some_and(|items| items.iter().all(|item| item["id"].is_string() && item["pinned"].is_boolean() && (item["order"].is_null() || item["order"].is_number())))
}

fn is_size(value: &Value) -> bool {
    value.as_f64().is_some_and(|size| size.is_finite() && size >= 0.)
}

/// `isGroupLayoutArgument`: the grid turns a nested row or column of fewer than two groups into one group.
fn is_group_layout(value: &Value) -> bool {
    value.is_object() && (value["size"].is_null() || is_size(&value["size"])) && (value["groups"].is_null() || is_group_layouts(&value["groups"], 2))
}

fn is_group_layouts(value: &Value, minimum: usize) -> bool {
    value.as_array().is_some_and(|groups| groups.len() >= minimum && groups.iter().all(is_group_layout))
}

fn is_editor_group_layout(value: &Value) -> bool {
    (value["orientation"] == 0 || value["orientation"] == 1) && is_group_layouts(&value["groups"], 1)
}

/// `isSameEditorGroupLayout`: the same rows and columns, with sizes less than a hundredth apart.
fn same_editor_group_layout(layout: &Value, other: Option<&Value>) -> bool {
    fn same_groups(groups: &Value, other: &Value) -> bool {
        let (Some(groups), Some(other)) = (groups.as_array(), other.as_array()) else { return false };
        groups.len() == other.len()
            && groups.iter().zip(other).all(|(group, other)| {
                let size = |group: &Value| group["size"].as_f64().unwrap_or(0.);
                (size(group) - size(other)).abs() < 0.01 && if group["groups"].is_null() { other["groups"].is_null() } else { same_groups(&group["groups"], &other["groups"]) }
            })
    }
    other.is_some_and(|other| layout["orientation"] == other["orientation"] && same_groups(&layout["groups"], &other["groups"]))
}

/// `getChanges`: the values of each part of `state` that differ from `other`, and the editor groups and pinned view
/// containers when they differ.
fn changes(state: &LayoutState, other: &LayoutState) -> LayoutState {
    let mut changed = LayoutState::new();
    for (key, _) in PARTS {
        let Some(Value::Object(part)) = state.get(key) else { continue };
        let other_part = other.get(key);
        let part_changes: Map<String, Value> = part.iter().filter(|(name, value)| other_part.and_then(|other| other.get(name.as_str())) != Some(value)).map(|(name, value)| (name.clone(), value.clone())).collect();
        if !part_changes.is_empty() {
            changed.insert(key.into(), Value::Object(part_changes));
        }
    }
    if let Some(groups) = state.get("editorGroups").filter(|groups| !same_editor_group_layout(groups, other.get("editorGroups"))) {
        changed.insert("editorGroups".into(), groups.clone());
    }
    for (key, _) in PINNED {
        if let Some(pinned) = state.get(key).filter(|pinned| other.get(key) != Some(pinned)) {
            changed.insert(key.into(), pinned.clone());
        }
    }
    changed
}

/// `getChangedParts`: the parts of `state` with values that differ from `other`, whole, and the editor groups and
/// pinned view containers that differ.
fn changed_parts(state: &LayoutState, other: &LayoutState) -> LayoutState {
    let mut changed = changes(state, other);
    for (key, _) in PARTS {
        if changed.contains_key(key) {
            changed.insert(key.into(), state[key].clone());
        }
    }
    changed
}

/// `withChanges`: each part of `state` with its changed values, or as `current` has it when `state` has none, and the
/// changed editor groups.
fn with_changes(state: &LayoutState, changed: &LayoutState, current: &LayoutState) -> LayoutState {
    let mut result = LayoutState::new();
    for (key, _) in PARTS {
        let Some(Value::Object(part_changes)) = changed.get(key) else { continue };
        let part = match state.get(key) {
            Some(Value::Object(part)) => {
                let mut part = part.clone();
                part.extend(part_changes.clone());
                Some(Value::Object(part))
            }
            _ => current.get(key).cloned(),
        };
        if let Some(part) = part {
            result.insert(key.into(), part);
        }
    }
    if let Some(groups) = changed.get("editorGroups") {
        result.insert("editorGroups".into(), groups.clone());
    }
    result
}

fn with_pinned_view_container_changes(stored: &LayoutState, baseline: &LayoutState, changed: &LayoutState) -> LayoutState {
    let mut result = LayoutState::new();
    for (key, _) in PINNED {
        if let Some(Value::Array(current)) = changed.get(key) {
            let merged = merge_pinned_view_containers(stored.get(key).and_then(Value::as_array), baseline.get(key).and_then(Value::as_array), current);
            result.insert(key.into(), Value::Array(merged));
        }
    }
    result
}

/// `mergePinnedViewContainers`: the stored ones with what the window changed since its baseline, so that what another
/// window changed of the other view containers stays: the window's pins, unpins and additions, and its order only when
/// it reordered them. The stored ones the window does not have keep their place.
fn merge_pinned_view_containers(stored: Option<&Vec<Value>>, baseline: Option<&Vec<Value>>, current: &[Value]) -> Vec<Value> {
    let (Some(stored), Some(baseline)) = (stored, baseline) else { return with_pinned_view_containers(stored.map(Vec::as_slice), current) };
    let find = |items: &[Value], id: &Value| items.iter().find(|item| item["id"] == *id).cloned();
    let changed: Vec<Value> = current.iter().filter(|item| find(baseline, &item["id"]).map(|base| base["pinned"].clone()) != Some(item["pinned"].clone())).cloned().collect();
    let common_order = |items: &[Value], other: &[Value]| items.iter().filter(|item| find(other, &item["id"]).is_some()).map(|item| item["id"].clone()).collect::<Vec<_>>();
    if common_order(current, baseline) != common_order(baseline, current) {
        // The window's order, with the stored pinned state of the view containers it did not pin or unpin.
        let ordered = current.iter().map(|item| find(&changed, &item["id"]).unwrap_or_else(|| {
            let mut item = item.clone();
            if let Some(stored) = find(stored, &item["id"]) {
                item["pinned"] = stored["pinned"].clone();
            }
            item
        }));
        return with_pinned_view_containers(Some(stored), &ordered.collect::<Vec<_>>());
    }
    let mut result: Vec<Value> = stored
        .iter()
        .map(|item| match find(&changed, &item["id"]) {
            Some(changed) => {
                let mut item = item.clone();
                item["pinned"] = changed["pinned"].clone();
                item
            }
            None => item.clone(),
        })
        .collect();
    for (index, item) in current.iter().enumerate() {
        if find(&result, &item["id"]).is_none() {
            let at = if index == 0 { 0 } else { result.iter().position(|other| other["id"] == current[index - 1]["id"]).map_or(0, |position| position + 1) };
            result.insert(at, item.clone());
        }
    }
    result
}

/// `withPinnedViewContainers`: the bar's view containers as they are, with those only `state` has after the one they
/// follow there.
fn with_pinned_view_containers(state: Option<&[Value]>, current: &[Value]) -> Vec<Value> {
    let mut result = current.to_vec();
    let mut index = 0;
    for item in state.unwrap_or_default() {
        match result.iter().position(|other| other["id"] == item["id"]) {
            Some(position) => index = position + 1,
            None => {
                result.insert(index, item.clone());
                index += 1;
            }
        }
    }
    result
}

#[cfg(test)]
mod tests;
