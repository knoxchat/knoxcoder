//! The Extensions view container (extensionsViewlet.ts, extensionsViews.ts, extensionsWorkbenchService.ts): the
//! search box, the views each query shows, their models from the installed extensions and from Open VSX, the
//! enablement, install, uninstall and update actions, the update check and auto update, and the activity badge.
//! The list rows are drawn in extensions_list_view.rs, the extension editor in extension_editor.rs.

use crate::nls::localize_key;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use exthost::extension_management::{Job, UserExtensions, add_user_extensions};
use exthost::stores::{ExtensionInfo, GalleryExtension, QueryOptions, StoreKind};
use exthost::scan::ScannedExtension;
use gpui::{App, Context, FocusHandle, Image, ImageFormat, Task, UniformListScrollHandle, Window};
use serde_json::{Value, json};

use super::Workbench;
use super::extension_bisect::BisectState;
use super::extension_management::VersionKind;
use super::themes::ThemeType;
use super::input_box_view::InputView;
use super::view_panes::{MINIMUM_BODY_SIZE, PaneContainer};
use crate::commands::Outcome;
use config::configuration::Overrides;
use crate::extension_recommendations as recommendations;
use crate::extension_enablement::{Enablement, EnablementInput, EnablementState, Identifier};
use crate::extensions_model::{self as model, Extension, ExtensionState, Query, SortBy};
use crate::input_box::InputBox;
use crate::notifications::Severity;

/// `VIEWLET_ID`.
pub const VIEWLET_ID: &str = "workbench.view.extensions";
/// extensionsWorkbenchService.ts `UpdatesCheckInterval`: 12 hours.
const UPDATES_CHECK_INTERVAL: Duration = Duration::from_secs(12 * 60 * 60);
/// Static registries fetch a whole signed index. Keep automatic queries out of startup.
pub(super) const REGISTRY_DELAY: Duration = Duration::from_secs(120);

#[derive(Clone, Copy)]
enum UpdateScope {
    All,
    Immediate,
    Deferred,
}

/// The gallery pager's page size (`queryGallery` `pageSize`).
const PAGE_SIZE: usize = 50;
/// extensionsViewlet.ts `layout`: the search box's 20px and its 21px margin.
pub(super) const SEARCH_HEADER_HEIGHT: f32 = 41.;

/// One view of the container: its id, its title and the query it shows.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ViewDescriptor {
    pub id: &'static str,
    pub title: std::borrow::Cow<'static, str>,
    /// The query `show(query)` turns the search into; `None` shows the search itself.
    kind: ViewKind,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ViewKind {
    /// `ExtensionsListView`: the search as typed.
    Search,
    /// `ServerInstalledExtensionsView`.
    Installed,
    /// `DefaultPopularExtensionsView`: the gallery sorted by installs.
    Popular,
    /// `DefaultRecommendedExtensionsView`.
    DefaultRecommended,
    /// `OutdatedExtensionsView`.
    Outdated,
    /// `RecentlyUpdatedExtensionsView`.
    RecentlyUpdated,
    /// `StaticQueryExtensionsView` with its query.
    Static(&'static str),
    /// `WorkspaceRecommendedExtensionsView`.
    WorkspaceRecommended,
    /// `RecommendedExtensionsView`.
    OtherRecommended,
    /// `VirtualWorkspaceUnsupportedExtensionsView` and `VirtualWorkspacePartiallySupportedExtensionsView` with their
    /// qualifier.
    WorkspaceUnsupported(&'static str),
    /// The views that show nothing in this product: workspace trust is off.
    Empty,
}

impl ViewDescriptor {
    fn new(id: &'static str, title: std::borrow::Cow<'static, str>, kind: ViewKind) -> ViewDescriptor {
        ViewDescriptor { id, title, kind }
    }

    /// A view whose `show` lists nothing: an `Empty` one, or one whose query `view_query` left empty.
    fn lists_nothing(&self, view_query: &str) -> bool {
        self.kind == ViewKind::Empty || (view_query.is_empty() && matches!(self.kind, ViewKind::WorkspaceUnsupported(_)))
    }

    /// The query this view's `show` runs for the container's `query`.
    fn view_query(&self, query: &str) -> String {
        match self.kind {
            ViewKind::Search => query.to_owned(),
            ViewKind::Installed => {
                let query = if query.is_empty() { "@installed".to_owned() } else { query.to_owned() };
                match !model::is_local_extensions_query(&query, "") || model::is_sort_installed_extensions_query(&query, "") {
                    true => format!("{query} @installed").trim().to_owned(),
                    false => query,
                }
            }
            ViewKind::Popular => String::new(),
            ViewKind::DefaultRecommended => "@recommended:all".into(),
            ViewKind::Outdated => if query.is_empty() { "@outdated".into() } else { query.replace("@updates", "@outdated") },
            ViewKind::RecentlyUpdated => if query.is_empty() { "@recentlyUpdated".into() } else { query.replace("@updates", "@recentlyUpdated") },
            ViewKind::Static(static_query) => static_query.to_owned(),
            ViewKind::WorkspaceRecommended => "@recommended:workspace".into(),
            ViewKind::OtherRecommended => "@recommended".into(),
            ViewKind::WorkspaceUnsupported(qualifier) => model::to_specific_workspace_unsupported_query(query, qualifier).unwrap_or_default(),
            ViewKind::Empty => String::new(),
        }
    }
}

/// The ids of every view `visible_views` can show.
pub const VIEW_IDS: [&str; 21] = [
    "workbench.views.extensions.installed",
    "workbench.views.extensions.popular",
    "extensions.recommendedList",
    "workbench.views.extensions.marketplace",
    "workbench.views.extensions.searchInstalled",
    "workbench.views.extensions.searchOutdated",
    "workbench.views.extensions.searchRecentlyUpdated",
    "workbench.views.extensions.searchEnabled",
    "workbench.views.extensions.searchDisabled",
    "workbench.views.extensions.searchBuiltin",
    "workbench.views.extensions.untrustedUnsupportedExtensions",
    "workbench.views.extensions.untrustedPartiallySupportedExtensions",
    "workbench.views.extensions.virtualUnsupportedExtensions",
    "workbench.views.extensions.virtualPartiallySupportedExtensions",
    "workbench.views.extensions.workspaceRecommendations",
    "workbench.views.extensions.otherRecommendations",
    "workbench.views.extensions.builtinFeatureExtensions",
    "workbench.views.extensions.builtinThemeExtensions",
    "workbench.views.extensions.builtinProgrammingLanguageExtensions",
    "workbench.views.extensions.deprecatedExtensions",
    "workbench.views.extensions.restartRequired",
];

/// The views of extensionsViewlet.ts `registerViews` the search `value` shows, in their order, with
/// `has_installed` (`hasInstalledExtensions`), `has_workspace` (`WorkbenchStateContext` not empty) and
/// `virtual_workspace` (`VirtualWorkspaceContext`).
pub fn visible_views(value: &str, has_installed: bool, has_workspace: bool, virtual_workspace: bool) -> Vec<ViewDescriptor> {
    let query = Query::parse(value);
    let default_views = value.is_empty() || model::is_sort_installed_extensions_query(&query.value, &query.sort_by);
    let recommended = model::is_recommended_extensions_query(value);
    let mut views = Vec::new();
    if default_views {
        views.push(ViewDescriptor::new("workbench.views.extensions.installed", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#installed"), "Installed"), ViewKind::Installed));
        if !has_installed {
            views.push(ViewDescriptor::new("workbench.views.extensions.popular", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#popularExtensions"), "Popular"), ViewKind::Popular));
        }
        if !model::is_sort_update_date_query(value) {
            views.push(ViewDescriptor::new("extensions.recommendedList", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#recommendedExtensions"), "Recommended"), ViewKind::DefaultRecommended));
        }
        return views;
    }
    let marketplace = !model::is_local_extensions_query(value, "") && !recommended && !value.to_lowercase().contains("@mcp") && !value.to_lowercase().contains("@agentplugins");
    if marketplace {
        views.push(ViewDescriptor::new("workbench.views.extensions.marketplace", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#marketPlace"), "Marketplace"), ViewKind::Search));
    }
    if model::is_installed_extensions_query(value) || model::is_search_installed_extensions_query(value) {
        views.push(ViewDescriptor::new("workbench.views.extensions.searchInstalled", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#installed"), "Installed"), ViewKind::Search));
    }
    let updates = model::is_search_extension_updates_query(value);
    if updates || (model::is_outdated_extensions_query(value) && !updates) {
        views.push(ViewDescriptor::new("workbench.views.extensions.searchOutdated", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#availableUpdates"), "Available Updates"), ViewKind::Outdated));
    }
    if updates || model::is_search_recently_updated_query(value) {
        views.push(ViewDescriptor::new("workbench.views.extensions.searchRecentlyUpdated", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#recently updated"), "Recently Updated"), ViewKind::RecentlyUpdated));
    }
    if model::is_enabled_extensions_query(value) {
        views.push(ViewDescriptor::new("workbench.views.extensions.searchEnabled", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#enabled"), "Enabled"), ViewKind::Search));
    }
    if model::is_disabled_extensions_query(value) {
        views.push(ViewDescriptor::new("workbench.views.extensions.searchDisabled", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#disabled"), "Disabled"), ViewKind::Search));
    }
    if model::is_search_built_in_extensions_query(value) {
        views.push(ViewDescriptor::new("workbench.views.extensions.searchBuiltin", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#builtin"), "Builtin"), ViewKind::Search));
    }
    if model::is_search_workspace_unsupported_extensions_query(value) {
        views.push(ViewDescriptor::new("workbench.views.extensions.untrustedUnsupportedExtensions", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#untrustedUnsupportedExtensions"), "Disabled in Restricted Mode"), ViewKind::Empty));
        views.push(ViewDescriptor::new("workbench.views.extensions.untrustedPartiallySupportedExtensions", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#untrustedPartiallySupportedExtensions"), "Limited in Restricted Mode"), ViewKind::Empty));
        if virtual_workspace {
            views.push(ViewDescriptor::new("workbench.views.extensions.virtualUnsupportedExtensions", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#virtualUnsupportedExtensions"), "Disabled in Virtual Workspaces"), ViewKind::WorkspaceUnsupported("virtual")));
            views.push(ViewDescriptor::new("workbench.views.extensions.virtualPartiallySupportedExtensions", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#virtualPartiallySupportedExtensions"), "Limited in Virtual Workspaces"), ViewKind::WorkspaceUnsupported("virtualPartial")));
        }
    }
    if recommended {
        if has_workspace {
            views.push(ViewDescriptor::new("workbench.views.extensions.workspaceRecommendations", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#workspaceRecommendedExtensions"), "Workspace Recommendations"), ViewKind::WorkspaceRecommended));
        }
        views.push(ViewDescriptor::new("workbench.views.extensions.otherRecommendations", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#otherRecommendedExtensions"), "Other Recommendations"), ViewKind::OtherRecommended));
    }
    if model::is_built_in_extensions_query(value) {
        views.push(ViewDescriptor::new("workbench.views.extensions.builtinFeatureExtensions", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#builtinFeatureExtensions"), "Features"), ViewKind::Static(BUILTIN_FEATURES_QUERY)));
        views.push(ViewDescriptor::new("workbench.views.extensions.builtinThemeExtensions", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#builtInThemesExtensions"), "Themes"), ViewKind::Static("@builtin category:themes")));
        views.push(ViewDescriptor::new("workbench.views.extensions.builtinProgrammingLanguageExtensions", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#builtinProgrammingLanguageExtensions"), "Programming Languages"), ViewKind::Static("@builtin category:\"programming languages\"")));
    }
    if model::is_search_deprecated_extensions_query(value) {
        views.push(ViewDescriptor::new("workbench.views.extensions.deprecatedExtensions", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#deprecated"), "Deprecated"), ViewKind::Search));
    }
    if model::is_restart_required_query(value) {
        views.push(ViewDescriptor::new("workbench.views.extensions.restartRequired", localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViewlet#restart required"), "Restart Required"), ViewKind::Search));
    }
    views
}

/// extensionsViewlet.ts `registerViews`: the views made with `flexibleHeight`.
fn is_flexible_view(id: &str) -> bool {
    matches!(id, "workbench.views.extensions.installed" | "extensions.recommendedList")
}

/// extensionsViewlet.ts `otherCategoriesQuery`: every category but themes and programming languages, and none.
const BUILTIN_FEATURES_QUERY: &str = "@builtin category:none category:\"ai\" category:\"azure\" category:\"chat\" category:\"data science\" category:\"debuggers\" category:\"extension packs\" category:\"education\" category:\"formatters\" category:\"keymaps\" category:\"language packs\" category:\"linters\" category:\"machine learning\" category:\"notebooks\" category:\"scm providers\" category:\"snippets\" category:\"testing\" category:\"visualization\" category:\"other\"";

/// A view of the container with its model.
pub struct Pane {
    pub descriptor: ViewDescriptor,
    pub query: String,
    pub extensions: Vec<Extension>,
    /// The gallery's total for a gallery query, the pages after the first load on scroll.
    pub total: usize,
    pub loading: bool,
    /// The message of an empty or failed result (`IMessage`).
    pub message: Option<(Severity, String)>,
    /// A `setExpanded` waiting for the view's pane to be laid out.
    expand: Option<bool>,
    pub scroll: UniformListScrollHandle,
    /// The gallery results behind `extensions`, merged again with the installed ones on each change.
    gallery: Option<Vec<GalleryExtension>>,
    /// The paging of each store a gallery query asks, in the setting's order.
    pub stores: Vec<StorePaging>,
    /// A gallery query with no store enabled: the message offers Manage Stores.
    pub no_stores: bool,
    /// The viewlet's number of the last gallery query sent for the view; an answer to any other is dropped.
    request: usize,
}

impl Pane {
    /// A store still has results the list has not loaded.
    fn has_more(&self) -> bool {
        self.stores.iter().any(StorePaging::has_more)
    }

    fn has_store_errors(&self) -> bool {
        self.stores.iter().any(|store| store.error.is_some())
    }

    /// The message of a list that shows nothing: none while a store's error row stands in for it.
    fn empty_message(&self) -> Option<(Severity, String)> {
        match () {
            _ if self.no_stores => Some((Severity::Info, NO_STORES.into())),
            _ if !self.extensions.is_empty() || self.has_store_errors() => None,
            _ => Some((Severity::Info, localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViews#no extensions found"), "No extensions found.").into())),
        }
    }
}

/// The message of a gallery view while every store is disabled.
pub const NO_STORES: &str = "No stores are enabled.";

/// One store's share of a gallery view: the pages it answered, the results and total it reported, or its failure.
#[derive(Clone, Debug, PartialEq)]
pub struct StorePaging {
    pub snapshot: Option<exthost::stores::PageSnapshot>,
    pub store: String,
    pub pages_loaded: usize,
    pub total: usize,
    pub error: Option<String>,
}

impl StorePaging {
    fn new(store: String) -> StorePaging {
        StorePaging { store, snapshot: None, pages_loaded: 0, total: 0, error: None }
    }

    /// A store reports its total before it drops the results the port cannot use, so the pages asked, not the rows
    /// kept, tell whether there are more.
    fn has_more(&self) -> bool {
        self.error.is_none() && self.pages_loaded * PAGE_SIZE < self.total
    }
}

pub struct ExtensionsViewlet {
    pub search: InputBox,
    pub search_view: InputView,
    pub search_focus: FocusHandle,
    pub list_focus: FocusHandle,
    pub panes: Vec<Pane>,
    /// The built-in extensions and the user extensions folder, scanned again after each change.
    pub builtins: Vec<ScannedExtension>,
    pub user: Option<UserExtensions>,
    /// Every installed extension, the user copy replacing the built-in one.
    pub installed: Vec<ScannedExtension>,
    /// The gallery entry of each installed extension, by lowercase id, from the last update check.
    pub gallery: HashMap<String, GalleryExtension>,
    pub installing: Vec<String>,
    pub uninstalling: Vec<String>,
    /// The `--disable-extension` ids and `--disable-extensions`.
    pub disabled_in_env: Vec<String>,
    pub disable_all_in_env: bool,
    /// The extension under development (`--extensionDevelopmentPath`).
    pub development: Vec<String>,
    /// The extension bisect this window started in, read once as `ExtensionBisectService` does.
    pub bisect: Option<BisectState>,
    /// Downloaded gallery icons by URL; `None` while loading or after a failure.
    pub icons: HashMap<String, Option<Arc<Image>>>,
    /// The focused and the selected row: pane index and row.
    pub focused: Option<(usize, usize)>,
    pub selected: Option<(usize, usize)>,
    pub(super) search_task: Option<Task<()>>,
    pub(super) update_check: Option<Task<()>>,
    registry_ready_at: Instant,
    /// extensionsWatcher.ts: the folder of the profile's `extensions.json`, and the read 100 ms after its last change.
    pub(super) profile_watcher: Option<files::watcher::Watcher>,
    pub(super) profile_change: Option<Task<()>>,
    /// The gallery queries sent for any view, counted across rebuilds of the views.
    pub(super) requests: usize,
    /// The extension a manage menu was opened on, whose Install asks the store of that row: id and store.
    pub(super) menu_store: Option<(String, String)>,
}

impl ExtensionsViewlet {
    pub fn new(cx: &mut Context<Workbench>) -> ExtensionsViewlet {
        ExtensionsViewlet {
            search: InputBox::default(),
            search_view: InputView::default(),
            search_focus: cx.focus_handle().tab_stop(true),
            list_focus: cx.focus_handle().tab_stop(true),
            panes: Vec::new(),
            builtins: Vec::new(),
            user: None,
            installed: Vec::new(),
            gallery: HashMap::new(),
            installing: Vec::new(),
            uninstalling: Vec::new(),
            disabled_in_env: Vec::new(),
            disable_all_in_env: false,
            development: Vec::new(),
            bisect: None,
            icons: HashMap::new(),
            focused: None,
            selected: None,
            search_task: None,
            update_check: None,
            registry_ready_at: cx.background_executor().now() + REGISTRY_DELAY,
            profile_watcher: None,
            profile_change: None,
            requests: 0,
            menu_store: None,
        }
    }

    /// Numbers the next gallery query of the view at `index`, which drops the answers to its earlier ones.
    fn start_request(&mut self, index: usize) -> usize {
        self.requests += 1;
        self.panes[index].request = self.requests;
        self.requests
    }

    /// The view a gallery answer is for: the one showing its query whose last query it answers.
    fn answered_pane(&self, query: &str, request: usize) -> Option<usize> {
        self.panes.iter().position(|pane| pane.query == query && pane.request == request)
    }

    /// `hasInstalledExtensions`: a user extension is installed.
    pub fn has_installed(&self) -> bool {
        self.installed.iter().any(|extension| extension.description["isBuiltin"] != true)
    }
}

/// The ids main.rs leaves out of the host at startup: what the user disabled, globally or in this workspace, what the
/// window's command line disabled (`disable_all_in_env` for `--disable-extensions`, which spares the built-in
/// extensions, and `disabled_in_env` for each `--disable-extension <id>`, which does not), what a running extension
/// bisect disables, and in a virtual workspace (`virtual_workspace`, the `extensions.supportVirtualWorkspaces` value)
/// what does not support it.
pub fn disabled_at_startup(
    extensions: &[ScannedExtension],
    profile: &mut storage::Storage,
    workspace: Option<&mut storage::Storage>,
    disabled_in_env: &[String],
    disable_all_in_env: bool,
    development: &[String],
    bisect: Option<&BisectState>,
    virtual_workspace: Option<&Value>,
) -> Vec<String> {
    let enablement = Enablement { profile, workspace, virtual_workspace: virtual_workspace.is_some() };
    let inputs = enablement_inputs(extensions, disabled_in_env, disable_all_in_env, development, bisect, virtual_workspace);
    (0..inputs.len()).filter(|&index| !enablement.state(&inputs, index).is_enabled()).map(|index| extensions[index].id.clone()).collect()
}

fn enablement_inputs<'a>(extensions: &'a [ScannedExtension], disabled_in_env: &[String], disable_all: bool, development: &[String], bisect: Option<&BisectState>, virtual_workspace: Option<&Value>) -> Vec<EnablementInput<'a>> {
    let configured = virtual_workspace.cloned().unwrap_or_default();
    extensions
        .iter()
        .map(|extension| {
            let id = &extension.id;
            let is_builtin = extension.description["isBuiltin"] == true;
            // `isDisabledByBisect` gives the same DisabledByEnvironment state.
            let disabled_by_bisect = bisect.is_some_and(|bisect| bisect.is_disabled(id));
            EnablementInput {
                identifier: identifier(extension),
                manifest: &extension.description,
                disabled_in_env: disabled_by_bisect || disabled_in_env.iter().any(|disabled| disabled.eq_ignore_ascii_case(id)) || (disable_all && !is_builtin),
                enabled_in_env: development.iter().any(|developed| developed.eq_ignore_ascii_case(id)),
                is_valid: true,
                virtual_workspace_support: crate::extension_enablement::virtual_workspace_support(id, &extension.description, &configured),
            }
        })
        .collect()
}

fn identifier(extension: &ScannedExtension) -> Identifier {
    Identifier { id: extension.id.clone(), uuid: extension.description["uuid"].as_str().map(str::to_owned) }
}

impl Workbench {
    /// Startup: the built-ins and the user folder the window scanned, then the first update check.
    pub fn set_installed_extensions(&mut self, builtins: Vec<ScannedExtension>, user: UserExtensions, development: Vec<String>, cx: &mut Context<Self>) {
        let viewlet = &mut self.extensions_viewlet;
        viewlet.builtins = builtins;
        viewlet.user = Some(user);
        viewlet.development = development;
        viewlet.bisect = BisectState::read(&self.application_storage.lock().unwrap());
        self.rescan_installed_extensions();
        self.show_extension_bisect_prompt();
        self.eventually_check_for_updates(UpdateScope::Immediate, cx);
        self.schedule_workspace_recommendations_prompt(cx);
    }

    /// Answers whether the user extensions were read; without them only the built-ins are installed.
    pub(super) fn rescan_installed_extensions(&mut self) -> bool {
        let viewlet = &mut self.extensions_viewlet;
        let mut installed = viewlet.builtins.clone();
        let user = viewlet.user.as_ref().map(|user| user.scan()).transpose();
        let scanned = user.is_ok();
        match user {
            Ok(user) => add_user_extensions(&mut installed, user.unwrap_or_default()),
            Err(error) => eprintln!("[extensions] scanning the user extensions: {error:#}"),
        }
        exthost::zed_manifest::resolve_language_ids(&mut installed, &[]);
        self.extensions_viewlet.installed = installed;
        self.sync_language_packs();
        scanned
    }

    /// extensionsWorkbenchService.ts `toggleApplyExtensionToAllProfiles`: the extension and its pack members, except
    /// language packs and built-ins, change scope with it.
    fn toggle_apply_extension_to_all_profiles(&mut self, id: &str) -> anyhow::Result<()> {
        let local = self.local_extensions();
        let Some(extension) = local.iter().find(|extension| extension.identifier().id.eq_ignore_ascii_case(id)) else { return Ok(()) };
        let mut ids = vec![extension.identifier().id];
        let mut index = 0;
        // `getAllPackedExtensions`: the pack members, theirs, and so on.
        while index < ids.len() {
            let packed = local.iter().find(|extension| extension.identifier().id.eq_ignore_ascii_case(&ids[index])).and_then(|extension| extension.local.as_ref());
            for member in packed.map(|scanned| crate::cli_process::string_list(&scanned.description["extensionPack"])).unwrap_or_default() {
                if !ids.iter().any(|id| id.eq_ignore_ascii_case(&member)) {
                    ids.push(member);
                }
            }
            index += 1;
        }
        let user = self.extensions_viewlet.user.as_ref().context("The user extensions are not read.")?;
        for id in &ids {
            let Some(extension) = local.iter().find(|extension| extension.identifier().id.eq_ignore_ascii_case(id)) else { continue };
            if extension.local.is_none() || extension.is_language_pack() || extension.is_builtin() {
                continue;
            }
            user.toggle_application_scope(id)?;
        }
        self.rescan_installed_extensions();
        Ok(())
    }

    /// The `Extension`s of the installed list (`extensionsWorkbenchService.local`) with their enablement and runtime state.
    pub fn local_extensions(&self) -> Vec<Extension> {
        self.local_extensions_where(|_| true)
    }

    /// The installed extensions `keep` accepts, as `local_extensions` models them.
    pub(super) fn local_extensions_where(&self, keep: impl Fn(&ScannedExtension) -> bool) -> Vec<Extension> {
        let viewlet = &self.extensions_viewlet;
        let virtual_workspace = self.virtual_workspace_configuration();
        let inputs = enablement_inputs(&viewlet.installed, &viewlet.disabled_in_env, viewlet.disable_all_in_env, &viewlet.development, viewlet.bisect.as_ref(), virtual_workspace.as_ref());
        let mut profile = self.profile_storage.lock().unwrap();
        let mut workspace = self.workspace_storage.lock().unwrap();
        let enablement = Enablement { profile: &mut profile, workspace: self.folder.is_some().then_some(&mut *workspace), virtual_workspace: virtual_workspace.is_some() };
        viewlet
            .installed
            .iter()
            .enumerate()
            .filter(|(_, local)| keep(local))
            .map(|(index, local)| {
                let state = enablement.state(&inputs, index);
                let running = self.extensions.iter().find(|running| running.id.eq_ignore_ascii_case(&local.id));
                let restart_required = match running {
                    Some(running) => !state.is_enabled() || running.location != local.location,
                    None => state.is_enabled(),
                };
                let lower = local.id.to_lowercase();
                let extension_state = match () {
                    _ if viewlet.uninstalling.contains(&lower) => ExtensionState::Uninstalling,
                    _ if viewlet.installing.contains(&lower) => ExtensionState::Installing,
                    _ => ExtensionState::Installed,
                };
                Extension {
                    local: Some(local.clone()),
                    gallery: viewlet.gallery.get(&lower).cloned(),
                    state: extension_state,
                    enablement: state,
                    running: running.is_some(),
                    restart_required,
                }
            })
            .collect()
    }

    /// The `extensions.supportVirtualWorkspaces` value in a virtual workspace, `None` in any other.
    pub(crate) fn virtual_workspace_configuration(&self) -> Option<Value> {
        self.workspace().filter(|workspace| workspace.is_virtual())?;
        Some(self.settings.lock().unwrap().get_value(Some("extensions.supportVirtualWorkspaces"), &Overrides::default()).unwrap_or_default())
    }

    /// `canChangeEnablement` of an installed extension.
    pub(crate) fn can_change_enablement(&self, id: &str) -> bool {
        let viewlet = &self.extensions_viewlet;
        let Some(index) = viewlet.installed.iter().position(|extension| extension.id.eq_ignore_ascii_case(id)) else { return false };
        let virtual_workspace = self.virtual_workspace_configuration();
        let inputs = enablement_inputs(&viewlet.installed, &viewlet.disabled_in_env, viewlet.disable_all_in_env, &viewlet.development, viewlet.bisect.as_ref(), virtual_workspace.as_ref());
        let mut profile = self.profile_storage.lock().unwrap();
        let mut workspace = self.workspace_storage.lock().unwrap();
        let enablement = Enablement { profile: &mut profile, workspace: self.folder.is_some().then_some(&mut *workspace), virtual_workspace: virtual_workspace.is_some() };
        enablement.cannot_change(&inputs, index).is_none()
    }

    /// `isDisabledGlobally`: the profile's disabled list names the extension, whatever the workspace says.
    pub(crate) fn is_disabled_globally(&self, identifier: &Identifier) -> bool {
        let mut profile = self.profile_storage.lock().unwrap();
        Enablement { profile: &mut profile, workspace: None, virtual_workspace: false }.is_disabled_globally(identifier)
    }

    /// A gallery result as the view shows it: the installed copy's state when it is installed.
    pub(super) fn gallery_extension(&self, gallery: &GalleryExtension, local: &[Extension]) -> Extension {
        let lower = gallery.id.to_lowercase();
        if let Some(installed) = local.iter().find(|extension| extension.identifier().id.eq_ignore_ascii_case(&gallery.id)) {
            return Extension { gallery: Some(gallery.clone()), ..installed.clone() };
        }
        let state = if self.extensions_viewlet.installing.contains(&lower) { ExtensionState::Installing } else { ExtensionState::Uninstalled };
        Extension { local: None, gallery: Some(gallery.clone()), state, enablement: EnablementState::EnabledGlobally, running: false, restart_required: false }
    }

    /// The extension the view or the editor shows, by id: installed, else from a gallery result.
    pub fn find_extension(&self, id: &str) -> Option<Extension> {
        let local = self.local_extensions();
        if let Some(extension) = local.iter().find(|extension| extension.identifier().id.eq_ignore_ascii_case(id)) {
            return Some(extension.clone());
        }
        let viewlet = &self.extensions_viewlet;
        let from_panes = viewlet.panes.iter().flat_map(|pane| pane.gallery.iter().flatten());
        let from_editor = self.extension_editors.iter().filter_map(|editor| editor.gallery.as_ref());
        from_panes.chain(from_editor).find(|gallery| gallery.id.eq_ignore_ascii_case(id)).map(|gallery| self.gallery_extension(gallery, &local))
    }

    pub(super) fn register_extensions_view_commands(&mut self) {
        self.commands.register(VIEWLET_ID, |workbench, _, window, cx| {
            workbench.open_extensions_viewlet(window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.extensions.action.focusExtensionsView", |workbench, _, window, cx| {
            workbench.open_extensions_viewlet(window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.extensions.search", |workbench, args, window, cx| {
            let query = args.first().and_then(Value::as_str).unwrap_or_default().to_owned();
            workbench.search_extensions(&query, window, cx);
            Outcome::done()
        });
        let searches = [
            ("workbench.extensions.action.installExtensions", ""),
            ("workbench.extensions.action.showRecommendedExtensions", "@recommended "),
            ("workbench.extensions.action.showRecommendedKeymapExtensions", "@recommended:keymaps "),
            ("workbench.extensions.action.showLanguageExtensions", "@recommended:languages "),
            ("workbench.extensions.action.showPopularExtensions", "@popular "),
            ("workbench.extensions.action.recentlyPublishedExtensions", "@recentlyPublished "),
            ("workbench.extensions.action.installedExtensions", "@installed "),
            ("workbench.extensions.action.listBuiltInExtensions", "@builtin "),
            ("workbench.extensions.action.extensionUpdates", "@updates"),
            ("workbench.extensions.action.listWorkspaceUnsupportedExtensions", "@workspaceUnsupported"),
            ("workbench.extensions.action.showEnabledExtensions", "@enabled "),
            ("workbench.extensions.action.showDisabledExtensions", "@disabled "),
        ];
        for (id, query) in searches {
            self.commands.register(id, move |workbench, _, window, cx| {
                workbench.search_extensions(query, window, cx);
                Outcome::done()
            });
        }
        self.commands.register("extensions.filter.featured", |workbench, _, window, cx| {
            workbench.search_extensions("@featured ", window, cx);
            Outcome::done()
        });
        for category in model::CATEGORIES {
            self.commands.register(format!("extensions.actions.searchByCategory.{category}"), move |workbench, _, window, cx| {
                workbench.search_extensions(&format!("@category:\"{}\"", category.to_lowercase()), window, cx);
                Outcome::done()
            });
        }
        for (sort, _) in super::extensions_list_view::SORTS {
            // The Sort By actions keep the query and replace its `@sort:`.
            self.commands.register(format!("extensions.sort.{sort}"), move |workbench, _, window, cx| {
                let query = Query { sort_by: sort.into(), ..Query::parse(&workbench.extensions_viewlet.search.value) };
                workbench.search_extensions(&query.to_string(), window, cx);
                Outcome::done()
            });
        }
        self.commands.register("workbench.extensions.action.clearExtensionsSearchResults", |workbench, _, window, cx| {
            workbench.search_extensions("", window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.extensions.action.refreshExtension", |workbench, _, _, cx| {
            workbench.rescan_installed_extensions();
            workbench.refresh_extension_changelogs();
            workbench.check_for_updates(cx);
            workbench.show_extensions_views(true, cx);
            Outcome::done()
        });
        self.commands.register("workbench.extensions.action.checkForUpdates", |workbench, _, _, cx| {
            workbench.check_for_updates_and_notify(cx);
            Outcome::done()
        });
        self.commands.register("workbench.extensions.action.updateAllExtensions", |workbench, _, _, cx| {
            let outdated: Vec<Extension> = workbench.outdated_extensions().into_iter().filter(|extension| extension.enablement.is_enabled()).collect();
            for extension in outdated {
                drop(workbench.update_extension(&extension, cx));
            }
            Outcome::done()
        });
        self.commands.register("workbench.extensions.action.enableAutoUpdate", |workbench, _, _, cx| workbench.write_user_setting_value("extensions.autoUpdate", json!(true), cx));
        self.commands.register("workbench.extensions.action.disableAutoUpdate", |workbench, _, _, cx| workbench.write_user_setting_value("extensions.autoUpdate", json!(false), cx));
        let all = [
            ("workbench.extensions.action.enableAll", EnablementState::EnabledGlobally),
            ("workbench.extensions.action.enableAllWorkspace", EnablementState::EnabledWorkspace),
            ("workbench.extensions.action.disableAll", EnablementState::DisabledGlobally),
            ("workbench.extensions.action.disableAllWorkspace", EnablementState::DisabledWorkspace),
        ];
        for (id, state) in all {
            self.commands.register(id, move |workbench, _, _, cx| workbench.set_all_enablement(state, cx));
        }
        let single = [
            ("extensions.enableGlobally", EnablementState::EnabledGlobally),
            ("extensions.enableForWorkspace", EnablementState::EnabledWorkspace),
            ("extensions.disableGlobally", EnablementState::DisabledGlobally),
            ("extensions.disableForWorkspace", EnablementState::DisabledWorkspace),
        ];
        for (id, state) in single {
            self.commands.register(id, move |workbench, args, _, cx| {
                let Some(id) = args.first().and_then(Value::as_str) else { return Outcome::error(localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#id required"), "Extension id required.")) };
                workbench.set_extension_enablement(&[id.to_owned()], state, cx)
            });
        }
        self.commands.register("extensions.uninstall", |workbench, args, window, cx| {
            let id = args.first().and_then(Value::as_str).unwrap_or_default().to_owned();
            workbench.execute_command("workbench.extensions.uninstallExtension", vec![json!(id)], window, cx)
        });
        for (command, pre_release) in [("extensions.install", None), ("extensions.installPreRelease", Some(true))] {
            self.commands.register(command, move |workbench, args, _, cx| {
                let id = args.first().and_then(Value::as_str).unwrap_or_default().to_owned();
                if id.is_empty() {
                    return Outcome::error(localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#id required"), "Extension id required."));
                }
                let pre_release = pre_release.unwrap_or(args.get(1) == Some(&Value::Bool(true)));
                let menu_store = workbench.extensions_viewlet.menu_store.take().filter(|(menu_id, _)| menu_id.eq_ignore_ascii_case(&id)).map(|(_, store)| store);
                let store = args.get(2).and_then(Value::as_str).map(str::to_owned).or(menu_store).or_else(|| workbench.find_extension(&id)?.store().map(str::to_owned));
                workbench.install_from_gallery(id, None, pre_release, store, cx)
            });
        }
        self.commands.register("extensions.update", |workbench, args, _, cx| {
            let id = args.first().and_then(Value::as_str).unwrap_or_default();
            match workbench.find_extension(id) {
                Some(extension) => workbench.update_extension(&extension, cx),
                None => Outcome::error(crate::nls::localize_args("vs/platform/extensionManagement/common/extensionManagementCLI#notInstalled", "Extension '{0}' is not installed.", &[id])),
            }
        });
        self.commands.register("extension.open", |workbench, args, window, cx| {
            let Some(id) = args.first().and_then(Value::as_str) else { return Outcome::error(localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#id required"), "Extension id required.")) };
            match workbench.find_extension(id) {
                Some(extension) => {
                    workbench.open_extension_editor(extension, false, window, cx);
                    Outcome::done()
                }
                None => {
                    let id = id.to_owned();
                    workbench.open_gallery_extension_editor(id, window, cx);
                    Outcome::done()
                }
            }
        });
        // extensions.contribution.ts `MANAGE_EXTENSION_COMMAND_ID`: an installed extension only.
        self.commands.register("_extensions.manage", |workbench, args, window, cx| {
            let id = args.first().and_then(Value::as_str).unwrap_or_default();
            match workbench.find_extension(id) {
                Some(extension) => {
                    workbench.open_extension_editor(extension, false, window, cx);
                    Outcome::done()
                }
                None => Outcome::error(crate::nls::localize_args("vs/workbench/contrib/extensions/browser/extensions.contribution#notFound", "Extension '{0}' not found.", &[id])),
            }
        });
        self.commands.register("workbench.extensions.action.install.anotherVersion", |workbench, args, window, cx| {
            if let Some(extension) = args.first().and_then(Value::as_str).and_then(|id| workbench.find_extension(id)) {
                workbench.install_another_version(&extension, window, cx);
            }
            Outcome::done()
        });
        self.commands.register("workbench.extensions.action.installUnsigned", |workbench, args, window, cx| {
            if let Some(extension) = args.first().and_then(Value::as_str).and_then(|id| workbench.find_extension(id)) {
                workbench.install_unsigned(&extension, window, cx);
            }
            Outcome::done()
        });
        let downloads = [
            ("workbench.extensions.action.download", VersionKind::Release),
            ("workbench.extensions.action.downloadPreRelease", VersionKind::Prerelease),
            ("workbench.extensions.action.downloadSpecificVersion", VersionKind::Any),
        ];
        for (command, version_kind) in downloads {
            self.commands.register(command, move |workbench, args, window, cx| {
                let Some(id) = args.first().and_then(Value::as_str) else { return Outcome::error(localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#id required"), "Extension id required.")) };
                let menu_store = workbench.extensions_viewlet.menu_store.take().filter(|(menu_id, _)| menu_id.eq_ignore_ascii_case(id)).map(|(_, store)| store);
                let store = args.get(2).and_then(Value::as_str).map(str::to_owned).or(menu_store).or_else(|| workbench.find_extension(id)?.store().map(str::to_owned));
                workbench.download_vsix(id.to_owned(), store, version_kind, window, cx);
                Outcome::done()
            });
        }
        // `TogglePreReleaseExtensionAction.run`: opens the extension and installs it with the other kind.
        for (command, pre_release) in [("workbench.extensions.action.switchToPreRlease", true), ("workbench.extensions.action.switchToRelease", false)] {
            self.commands.register(command, move |workbench, args, window, cx| {
                let Some(extension) = args.first().and_then(Value::as_str).and_then(|id| workbench.find_extension(id)) else { return Outcome::done() };
                let id = extension.identifier().id;
                let store = extension.store().map(str::to_owned);
                workbench.open_extension_editor(extension, true, window, cx);
                workbench.install_from_gallery(id, None, pre_release, store, cx)
            });
        }
        for (command, ignore) in [("workbench.extensions.action.ignoreRecommendation", true), ("workbench.extensions.action.undoIgnoredRecommendation", false)] {
            self.commands.register(command, move |workbench, args, _, cx| {
                let id = args.first().and_then(Value::as_str).unwrap_or_default();
                workbench.toggle_global_ignored_recommendation(id, ignore, cx);
                Outcome::done()
            });
        }
        for command in ["workbench.extensions.action.addExtensionToWorkspaceRecommendations", "workbench.extensions.action.removeExtensionFromWorkspaceRecommendations"] {
            self.commands.register(command, |workbench, args, window, cx| {
                let id = args.first().and_then(Value::as_str).unwrap_or_default();
                workbench.toggle_workspace_recommendation(id, window, cx);
                Outcome::done()
            });
        }
        self.commands.register("workbench.extensions.action.copyExtension", |workbench, args, _, cx| {
            let Some(extension) = args.first().and_then(Value::as_str).and_then(|id| workbench.find_extension(id)) else { return Outcome::done() };
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_text(&workbench.stores, &extension)));
            Outcome::done()
        });
        self.commands.register("workbench.extensions.action.copyExtensionId", |_, args, _, cx| {
            if let Some(id) = args.first().and_then(Value::as_str) {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(id.to_owned()));
            }
            Outcome::done()
        });
        self.commands.register("workbench.extensions.action.copyLink", |workbench, args, _, cx| {
            let extension = args.first().and_then(Value::as_str).and_then(|id| workbench.find_extension(id));
            if let Some(link) = extension.as_ref().and_then(gallery_link) {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(link.to_owned()));
            }
            Outcome::done()
        });
        self.commands.register("workbench.extensions.action.configure", |workbench, args, window, cx| {
            let id = args.first().and_then(Value::as_str).unwrap_or_default();
            workbench.execute_command("workbench.action.openSettings", vec![json!(format!("@ext:{id}"))], window, cx)
        });
        self.commands.register("workbench.extensions.action.configureKeybindings", |workbench, args, window, cx| {
            let id = args.first().and_then(Value::as_str).unwrap_or_default();
            workbench.execute_command("workbench.action.openGlobalKeybindings", vec![json!(format!("@ext:{id}"))], window, cx)
        });
        self.commands.register("workbench.extensions.action.toggleApplyToAllProfiles", |workbench, args, _, _| {
            let id = args.first().and_then(Value::as_str).unwrap_or_default();
            match workbench.toggle_apply_extension_to_all_profiles(id) {
                Ok(()) => Outcome::done(),
                Err(error) => Outcome::error(format!("{error:#}")),
            }
        });
        let theme_actions = [
            ("workbench.extensions.action.setColorTheme", ThemeType::Color),
            ("workbench.extensions.action.setFileIconTheme", ThemeType::FileIcon),
            ("workbench.extensions.action.setProductIconTheme", ThemeType::ProductIcon),
        ];
        for (command, theme_type) in theme_actions {
            self.commands.register(command, move |workbench, args, window, cx| {
                let id = args.first().and_then(Value::as_str).unwrap_or_default();
                // `computeEnablement`: an installed and enabled extension; the picker answers nothing without its themes.
                let local = workbench.local_extensions().into_iter().find(|extension| extension.identifier().id.eq_ignore_ascii_case(id));
                if let Some(extension) = local.filter(|extension| extension.state == ExtensionState::Installed && extension.enablement.is_enabled()) {
                    workbench.show_extension_theme_picker(theme_type, &extension.identifier().id, window, cx);
                }
                Outcome::done()
            });
        }
        self.commands.register("workbench.extensions.action.toggleAutoUpdateForExtension", |workbench, args, _, cx| {
            let id = args.first().and_then(Value::as_str).unwrap_or_default();
            if let Some(extension) = workbench.find_extension(id) {
                workbench.toggle_auto_update_for(&extension, cx);
            }
            Outcome::done()
        });
        self.commands.register("workbench.extensions.action.toggleAutoUpdatesForPublisher", |workbench, args, _, cx| {
            let id = args.first().and_then(Value::as_str).unwrap_or_default();
            if let Some(extension) = workbench.local_extensions().into_iter().find(|extension| extension.identifier().id.eq_ignore_ascii_case(id)) {
                workbench.toggle_auto_update_for_publisher(extension.publisher(), cx);
            }
            Outcome::done()
        });
        // The list commands act on the focused list: the extensions list here, else whoever registered before.
        let moves: [(&str, isize); 6] = [("list.focusDown", 1), ("list.focusUp", -1), ("list.focusPageDown", 10), ("list.focusPageUp", -10), ("list.focusFirst", isize::MIN), ("list.focusLast", isize::MAX)];
        for (id, delta) in moves {
            let previous = self.commands.get(id);
            self.commands.register(id, move |workbench, args, window, cx| {
                if workbench.extensions_viewlet.list_focus.is_focused(window) {
                    workbench.move_extensions_focus(delta, window, cx);
                    return Outcome::done();
                }
                previous.as_ref().map_or_else(Outcome::done, |previous| previous(workbench, args, window, cx))
            });
        }
        // Enter opens the focused extension pinned.
        let previous = self.commands.get("list.select");
        self.commands.register("list.select", move |workbench, args, window, cx| {
            if workbench.extensions_viewlet.list_focus.is_focused(window) {
                if let Some(extension) = workbench.extensions_viewlet.focused.and_then(|(pane, row)| workbench.extensions_viewlet.panes.get(pane)?.extensions.get(row).cloned()) {
                    workbench.open_extension_editor(extension, false, window, cx);
                }
                return Outcome::done();
            }
            previous.as_ref().map_or_else(Outcome::done, |previous| previous(workbench, args, window, cx))
        });
    }

    /// The view's context keys: `activeViewlet` and `sideBarFocus` in the side bar, `extensionsSearchValue`, the list's `listFocus`, the box's `inputFocus`.
    pub(super) fn extensions_context(&self, in_side_bar: bool, window: &Window, context: &mut crate::contextkey::KeyContext) {
        let viewlet = &self.extensions_viewlet;
        let input = viewlet.search_focus.is_focused(window);
        let list = viewlet.list_focus.is_focused(window);
        if in_side_bar {
            context.insert("activeViewlet".into(), json!(VIEWLET_ID));
            context.insert("sideBarFocus".into(), json!(input || list));
        }
        context.insert("extensionsSearchValue".into(), json!(viewlet.search.value));
        context.insert("hasInstalledExtensions".into(), json!(viewlet.has_installed()));
        if input {
            context.insert("inputFocus".into(), json!(true));
            context.insert("inputBoxFocus".into(), json!(true));
        }
        if list {
            context.insert("listFocus".into(), json!(true));
        }
    }

    /// `openExtensionsViewlet`: the view shows and its search box takes the focus.
    pub(super) fn open_extensions_viewlet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let first_open = self.extensions_viewlet.panes.is_empty();
        self.show_view_container(VIEWLET_ID, cx);
        if first_open {
            self.show_extensions_views(false, cx);
        }
        window.focus(&self.extensions_viewlet.search_focus.clone(), cx);
        cx.notify();
    }

    /// `search(value)`: the box takes the text and the views show it at once.
    pub(super) fn search_extensions(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.show_view_container(VIEWLET_ID, cx);
        self.extensions_viewlet.search.set_value(value.to_owned());
        self.extensions_viewlet.search.select(value.chars().count(), value.chars().count());
        window.focus(&self.extensions_viewlet.search_focus.clone(), cx);
        self.show_extensions_views(true, cx);
    }

    /// The search box changed: `triggerSearch` waits 500 ms while the box has text, an empty box shows at once.
    pub(super) fn edit_extensions_search(&mut self, edit: impl FnOnce(&mut InputBox), window: &mut Window, cx: &mut Context<Self>) {
        let before = self.extensions_viewlet.search.value.clone();
        edit(&mut self.extensions_viewlet.search);
        cx.notify();
        if self.extensions_viewlet.search.value == before {
            return;
        }
        if self.extensions_viewlet.search.value.trim().is_empty() {
            return self.show_extensions_views(true, cx);
        }
        self.extensions_viewlet.search_task = Some(cx.spawn_in(window, async move |workbench, cx| {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            let _ = workbench.update(cx, |workbench, cx| workbench.show_extensions_views(true, cx));
        }));
    }

    /// `doSearch`: the views of the normalized query, each with its model.
    pub(super) fn show_extensions_views(&mut self, refresh: bool, cx: &mut Context<Self>) {
        // suggestEnabledInput.ts:197: the search box's `createModel('', null)` is a plaintext model.
        self.host.request_rich_language_features("plaintext");
        let value = model::normalized_query(&self.extensions_viewlet.search.value);
        let descriptors = visible_views(&value, self.extensions_viewlet.has_installed(), self.folder.is_some(), self.workspace().is_some_and(|workspace| workspace.is_virtual()));
        let unchanged = !refresh && self.extensions_viewlet.panes.iter().map(|pane| &pane.descriptor).eq(descriptors.iter());
        if unchanged {
            return;
        }
        self.extensions_viewlet.focused = None;
        self.extensions_viewlet.selected = None;
        self.extensions_viewlet.panes = descriptors
            .into_iter()
            .map(|descriptor| Pane {
                query: descriptor.view_query(&value),
                descriptor,
                extensions: Vec::new(),
                total: 0,
                loading: false,
                message: None,
                expand: None,
                scroll: UniformListScrollHandle::new(),
                gallery: None,
                stores: Vec::new(),
                no_stores: false,
                request: 0,
            })
            .collect();
        for index in 0..self.extensions_viewlet.panes.len() {
            self.load_pane(index, cx);
        }
        cx.notify();
    }

    /// `extensions.stores` changed: every view loads again from the stores now enabled.
    pub(super) fn reload_extensions_panes(&mut self, cx: &mut Context<Self>) {
        for index in 0..self.extensions_viewlet.panes.len() {
            let pane = &mut self.extensions_viewlet.panes[index];
            pane.extensions.clear();
            pane.gallery = None;
            pane.stores.clear();
            pane.no_stores = false;
            pane.message = None;
            pane.total = 0;
            self.load_pane(index, cx);
        }
        cx.notify();
    }

    /// `Query.parse` with `@store:` read as the id of the store it names by id or name, the id an install records.
    fn parse_query(&self, value: &str) -> Query {
        let mut query = Query::parse(value);
        if let Some(store) = self.stores.find(&query.store) {
            query.store = store.id.clone();
        }
        query
    }

    /// `ExtensionsListView.show(query)`: local queries filter the installed extensions, the others ask the gallery.
    fn load_pane(&mut self, index: usize, cx: &mut Context<Self>) {
        let pane = &self.extensions_viewlet.panes[index];
        let query = self.parse_query(&pane.query);
        let descriptor = &pane.descriptor;
        if descriptor.lists_nothing(&pane.query) {
            return;
        }
        if model::is_recommendations_query(&query.value) {
            return self.load_recommendations_pane(index, cx);
        }
        let is_local = model::is_local_extensions_query(&query.value, &query.sort_by);
        if is_local && !query.value.starts_with("@id:") {
            let local = self.local_extensions();
            let virtual_workspace = self.virtual_workspace_configuration();
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as u64);
            let extensions: Vec<Extension> = model::filter_local(&local, &query, SortBy::parse(&query.sort_by), now, virtual_workspace.as_ref()).into_iter().cloned().collect();
            let pane = &mut self.extensions_viewlet.panes[index];
            pane.total = extensions.len();
            pane.extensions = extensions;
            pane.message = pane.empty_message();
            return self.extensions_pane_updated(index, true, cx);
        }
        self.load_gallery(index, cx);
    }

    /// `updateBody` after a view's model changes, `shown` after its `show`: `updateSize` stores the count of a
    /// `flexibleHeight` view, `OutdatedExtensionsView` expands while it lists any, and on `show`
    /// `WorkspaceRecommendedExtensionsView` and, without installed extensions, `DefaultRecommendedExtensionsView` do.
    fn extensions_pane_updated(&mut self, index: usize, shown: bool, cx: &mut Context<Self>) {
        let has_installed = self.extensions_viewlet.has_installed();
        let pane = &mut self.extensions_viewlet.panes[index];
        let count = pane.extensions.len();
        if is_flexible_view(pane.descriptor.id) {
            self.profile_storage.lock().unwrap().set(&format!("{}.size", pane.descriptor.id), count.to_string());
        }
        let expands = match pane.descriptor.kind {
            ViewKind::Outdated => true,
            ViewKind::WorkspaceRecommended => shown,
            ViewKind::DefaultRecommended => shown && !has_installed,
            _ => false,
        };
        if expands {
            pane.expand = Some(count > 0);
        }
        self.update_extensions_panes(cx);
    }

    /// extensionsViewlet.ts `layout`: the views as panes under the search header.
    pub(super) fn layout_extensions_panes(&mut self, height: f32, cx: &mut Context<Self>) {
        let views: Vec<_> = self.extensions_viewlet.panes.iter().map(|pane| (pane.descriptor.id, false)).collect();
        if views.is_empty() {
            return;
        }
        self.layout_panes(PaneContainer::Extensions, height - SEARCH_HEADER_HEIGHT, views, false, cx);
        self.update_extensions_panes(cx);
    }

    /// The laid out panes take their views' waiting `setExpanded` and `maximumBodySize`: a `flexibleHeight` view's
    /// body is 0 while its stored count is, as `updateSize` and the constructor set it.
    fn update_extensions_panes(&mut self, cx: &mut Context<Self>) {
        if !self.panes_laid_out(PaneContainer::Extensions) {
            return;
        }
        let Some(view) = self.panes(PaneContainer::Extensions).view.as_ref() else { return };
        let ids = view.ids().to_vec();
        for (index, id) in ids.into_iter().enumerate() {
            let Some(pane) = self.extensions_viewlet.panes.iter_mut().find(|pane| pane.descriptor.id == id) else { continue };
            let expand = pane.expand.take();
            let stored = self.profile_storage.lock().unwrap().get(&format!("{id}.size")).and_then(|size| size.parse::<f64>().ok()).unwrap_or(0.);
            let maximum = if is_flexible_view(id) && stored == 0. { 0. } else { f32::INFINITY };
            // numbers.ts `clamp` lets the maximum win over the minimum; the pane view's `f32::clamp` needs minimum <= maximum.
            let view = self.panes_mut(PaneContainer::Extensions).view.as_mut().expect("checked above");
            view.set_body_limits(index, MINIMUM_BODY_SIZE.min(maximum), maximum);
            if let Some(expanded) = expand {
                self.set_pane_expanded(PaneContainer::Extensions, index, expanded, cx);
            }
        }
    }

    /// `queryGallery` across the stores: the first page of every enabled store, or of the `@store:` store; `@id:` looks
    /// the ids up instead.
    fn load_gallery(&mut self, index: usize, cx: &mut Context<Self>) {
        let pane = &mut self.extensions_viewlet.panes[index];
        let query = Query::parse(&pane.query);
        let stores = if query.store.is_empty() { self.stores.clone() } else { self.stores.only(&query.store) };
        let ids: Vec<String> = stores.enabled().map(|store| store.id.clone()).collect();
        if ids.is_empty() {
            pane.no_stores = query.store.is_empty();
            pane.gallery = Some(Vec::new());
            pane.message = pane.empty_message();
            return self.extensions_pane_updated(index, true, cx);
        }
        let extension_ids: Vec<String> = gallery_options(&query).text.split_whitespace().filter_map(|word| word.strip_prefix("@id:")).map(str::to_owned).collect();
        if extension_ids.is_empty() {
            pane.stores = ids.iter().cloned().map(StorePaging::new).collect();
            return self.query_stores(index, ids.into_iter().map(|id| (id, 1)).collect(), cx);
        }
        pane.loading = true;
        let pane_query = pane.query.clone();
        let request = self.extensions_viewlet.start_request(index);
        let pre_release = !crate::product::is_stable();
        let fetch = cx.background_executor().spawn(async move {
            let infos: Vec<ExtensionInfo> = extension_ids.iter().map(|id| ExtensionInfo { id: id.clone(), uuid: None, version: None, pre_release }).collect();
            stores.get_extensions(&infos, false)
        });
        cx.spawn(async move |workbench, cx| {
            let result = fetch.await;
            let _ = workbench.update(cx, |workbench, cx| {
                let local = workbench.local_extensions();
                let Some(index) = workbench.extensions_viewlet.answered_pane(&pane_query, request) else { return };
                let merged: Vec<Extension> = result.as_ref().map(|found| found.iter().map(|gallery| workbench.gallery_extension(gallery, &local)).collect()).unwrap_or_default();
                let pane = &mut workbench.extensions_viewlet.panes[index];
                pane.loading = false;
                match result {
                    Ok(found) => {
                        pane.total = found.len();
                        pane.gallery = Some(found);
                        pane.extensions = merged;
                        pane.message = pane.empty_message();
                    }
                    // extensionsViews.ts `getMessage`: a failed gallery request reads as offline.
                    Err(error) => {
                        eprintln!("[extensions] gallery query failed: {error:#}");
                        pane.message = Some((Severity::Warning, localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViews#offline error"), "Unable to search the Marketplace when offline, please check your network connection.").into()));
                    }
                }
                workbench.extensions_pane_updated(index, true, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The next page of each named store at once, merged after what the view lists (`model::merge_store_pages`); a
    /// store that fails keeps its error for its row, the others' results still show.
    fn query_stores(&mut self, index: usize, pages: Vec<(String, usize)>, cx: &mut Context<Self>) {
        let stores = self.stores.clone();
        let pane = &mut self.extensions_viewlet.panes[index];
        let query = Query::parse(&pane.query);
        let options = gallery_options(&query);
        let order = merge_order(&options);
        pane.loading = true;
        let pane_query = pane.query.clone();
        let snapshots: Vec<_> = pane.stores.iter().filter_map(|s| Some((s.store.clone(), s.snapshot.clone()?))).collect();
        let first = pages.iter().all(|(_, page)| *page == 1) && pane.gallery.is_none();
        let request = self.extensions_viewlet.start_request(index);
        let fetch = cx.background_executor().spawn(async move { stores.search_pages_with_snapshots(&pages, &options, &snapshots).into_iter().zip(pages).collect::<Vec<_>>() });
        cx.spawn(async move |workbench, cx| {
            let answers = fetch.await;
            let _ = workbench.update(cx, |workbench, cx| {
                let local = workbench.local_extensions();
                let Some(index) = workbench.extensions_viewlet.answered_pane(&pane_query, request) else { return };
                let pane = &mut workbench.extensions_viewlet.panes[index];
                let mut found = Vec::new();
                for (answer, (_, page)) in answers {
                    let Some(paging) = pane.stores.iter_mut().find(|paging| paging.store == answer.store) else { continue };
                    match answer.result {
                        Ok((extensions, total)) => {
                            paging.snapshot = answer.snapshot;
                            paging.pages_loaded = page;
                            paging.total = total;
                            paging.error = None;
                            found.push(extensions);
                        }
                        Err(error) => {
                            eprintln!("[extensions] store query failed: {}: {error}", answer.store);
                            paging.error = Some(error);
                        }
                    }
                }
                let found = model::merge_store_pages(found, order);
                let merged: Vec<Extension> = found.iter().map(|gallery| workbench.gallery_extension(gallery, &local)).collect();
                let pane = &mut workbench.extensions_viewlet.panes[index];
                pane.loading = false;
                pane.total = pane.stores.iter().filter(|paging| paging.error.is_none()).map(|paging| paging.total).sum();
                pane.gallery.get_or_insert_with(Vec::new).extend(found);
                pane.extensions.extend(merged);
                pane.message = pane.empty_message();
                workbench.extensions_pane_updated(index, first, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The pager: the next page of every store with more results once the list scrolls near its end.
    pub(super) fn load_next_extensions_page(&mut self, index: usize, cx: &mut Context<Self>) {
        let pane = &self.extensions_viewlet.panes[index];
        if pane.loading || pane.gallery.is_none() || !pane.has_more() {
            return;
        }
        let pages = pane.stores.iter().filter(|paging| paging.has_more()).map(|paging| (paging.store.clone(), paging.pages_loaded + 1)).collect();
        self.query_stores(index, pages, cx);
    }

    /// The Retry of a store's error row: that store alone is asked again for the page it failed.
    pub(super) fn retry_store(&mut self, index: usize, store: &str, cx: &mut Context<Self>) {
        let Some(pane) = self.extensions_viewlet.panes.get_mut(index) else { return };
        let Some(paging) = pane.stores.iter_mut().find(|paging| paging.store == store && paging.error.is_some()) else { return };
        if pane.loading {
            return;
        }
        paging.error = None;
        let page = paging.pages_loaded + 1;
        self.query_stores(index, vec![(store.to_owned(), page)], cx);
        cx.notify();
    }

    /// `queryRecommendations`: the ids a recommendations query shows, in order. Code - OSS's product.json has no
    /// `extensionRecommendations`, `keymapExtensionTips`, `languageExtensionTips`, `exeBasedExtensionTips` or
    /// `configBasedExtensionTips`, so only the workspace's own recommendations exist.
    fn recommendations_for(&self, query: &str) -> Vec<String> {
        let lower = query.to_lowercase();
        if lower.contains("@recommended:workspace") {
            return self.workspace_recommendations();
        }
        if lower.contains("@recommended:all") {
            let local = self.local_extensions();
            return self.workspace_recommendations().into_iter().filter(|id| !local.iter().any(|extension| extension.identifier().id.eq_ignore_ascii_case(id))).collect();
        }
        if model::is_search_recommended_extensions_query(query) {
            let value = query.replace("@recommended", "").trim().to_lowercase();
            return self.workspace_recommendations().into_iter().filter(|id| id.contains(&value)).collect();
        }
        Vec::new()
    }

    /// `getWorkspaceRecommendations`: the folders' and the workspace file's extensions.json, minus the ignored ids.
    pub(super) fn workspace_recommendations(&self) -> Vec<String> {
        let configs = self.extensions_configs();
        let ignored = recommendations::parse_ignored(self.profile_storage.lock().unwrap().get(recommendations::IGNORED_RECOMMENDATIONS_KEY));
        recommendations::allowed_recommendations(&recommendations::workspace_recommendations(&configs), &ignored)
    }

    /// extensionIgnoredRecommendationsService.ts `toggleGlobalIgnoredRecommendation`, then the recommendation views
    /// load again (`onDidChangeRecommendations`).
    fn toggle_global_ignored_recommendation(&mut self, id: &str, ignore: bool, cx: &mut Context<Self>) {
        let id = id.to_lowercase();
        let mut storage = self.profile_storage.lock().unwrap();
        let mut ignored = recommendations::parse_ignored(storage.get(recommendations::IGNORED_RECOMMENDATIONS_KEY));
        if ignored.contains(&id) == ignore {
            return;
        }
        match ignore {
            true => ignored.push(id),
            false => ignored.retain(|ignored| *ignored != id),
        }
        storage.set(recommendations::IGNORED_RECOMMENDATIONS_KEY, json!(ignored).to_string());
        drop(storage);
        for index in 0..self.extensions_viewlet.panes.len() {
            if model::is_recommendations_query(&Query::parse(&self.extensions_viewlet.panes[index].query).value) {
                self.load_recommendations_pane(index, cx);
            }
        }
        cx.notify();
    }

    /// `getExtensionsConfigs`: the workspace file's first, then each folder's.
    pub(super) fn extensions_configs(&self) -> Vec<recommendations::ExtensionsConfig> {
        let settings = self.settings.lock().unwrap();
        let Some(workspace) = &settings.workspace else { return Vec::new() };
        let mut configs: Vec<_> = workspace.file.as_deref().and_then(recommendations::read_workspace_file_config).into_iter().collect();
        configs.extend(workspace.folders.iter().filter_map(|folder| folder.local_path()).map(recommendations::read_folder_config));
        configs
    }

    /// The recommendation views: the recommended ids looked up in the stores, in the recommendations' order.
    fn load_recommendations_pane(&mut self, index: usize, cx: &mut Context<Self>) {
        let query = self.extensions_viewlet.panes[index].query.clone();
        let ids = self.recommendations_for(&query);
        if ids.is_empty() {
            self.extensions_viewlet.panes[index].message = Some((Severity::Info, localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViews#no extensions found"), "No extensions found.").into()));
            return self.extensions_pane_updated(index, true, cx);
        }
        let pane = &mut self.extensions_viewlet.panes[index];
        pane.loading = true;
        let pane_query = pane.query.clone();
        let request = self.extensions_viewlet.start_request(index);
        let pre_release = !crate::product::is_stable();
        let store = self.parse_query(&pane_query).store;
        let stores = if store.is_empty() { self.stores.clone() } else { self.stores.only(&store) };
        let fetch = cx.background_executor().spawn(async move {
            let infos: Vec<ExtensionInfo> = ids.iter().map(|id| ExtensionInfo { id: id.clone(), uuid: None, version: None, pre_release }).collect();
            let found = stores.get_extensions(&infos, true)?;
            // The view lists them in the recommendations' order.
            Ok::<_, anyhow::Error>(ids.iter().filter_map(|id| found.iter().find(|extension| extension.id.eq_ignore_ascii_case(id)).cloned()).collect::<Vec<_>>())
        });
        cx.spawn(async move |workbench, cx| {
            let result = fetch.await;
            let _ = workbench.update(cx, |workbench, cx| {
                let local = workbench.local_extensions();
                let Some(index) = workbench.extensions_viewlet.answered_pane(&pane_query, request) else { return };
                let found = result.unwrap_or_else(|error| {
                    eprintln!("[extensions] recommendations query failed: {error:#}");
                    Vec::new()
                });
                let mut found = found;
                // `getAllRecommendationsModel` shows at most 8.
                if pane_query.to_lowercase().contains("@recommended:all") {
                    found.truncate(8);
                }
                let merged = found.iter().map(|gallery| workbench.gallery_extension(gallery, &local)).collect();
                let pane = &mut workbench.extensions_viewlet.panes[index];
                pane.loading = false;
                pane.total = found.len();
                pane.gallery = Some(found);
                pane.extensions = merged;
                pane.message = pane.extensions.is_empty().then(|| (Severity::Info, localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsViews#no extensions found"), "No extensions found.").into()));
                workbench.extensions_pane_updated(index, true, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// After an install, uninstall or enablement change: the local views filter again, the gallery views merge
    /// their results with the new installed state (`onDidChangeModel`).
    pub(super) fn refresh_extensions_views(&mut self, cx: &mut Context<Self>) {
        self.rescan_installed_extensions();
        let local = self.local_extensions();
        let virtual_workspace = self.virtual_workspace_configuration();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as u64);
        for index in 0..self.extensions_viewlet.panes.len() {
            let pane = &self.extensions_viewlet.panes[index];
            let extensions: Vec<Extension> = match &pane.gallery {
                Some(gallery) => gallery.iter().map(|gallery| self.gallery_extension(gallery, &local)).collect(),
                None if pane.descriptor.lists_nothing(&pane.query) => Vec::new(),
                None => {
                    let query = self.parse_query(&pane.query);
                    model::filter_local(&local, &query, SortBy::parse(&query.sort_by), now, virtual_workspace.as_ref()).into_iter().cloned().collect()
                }
            };
            let pane = &mut self.extensions_viewlet.panes[index];
            pane.total = pane.total.max(extensions.len());
            pane.extensions = extensions;
            pane.message = pane.empty_message();
            self.extensions_pane_updated(index, false, cx);
        }
        self.refresh_extension_editors();
        cx.notify();
    }

    /// `setEnablement` and the extension service's delta: enabled extensions start, disabled ones stop unless they
    /// already activated.
    pub(crate) fn set_extension_enablement(&mut self, ids: &[String], state: EnablementState, cx: &mut Context<Self>) -> Outcome {
        let viewlet = &self.extensions_viewlet;
        let virtual_workspace = self.virtual_workspace_configuration();
        let inputs = enablement_inputs(&viewlet.installed, &viewlet.disabled_in_env, viewlet.disable_all_in_env, &viewlet.development, viewlet.bisect.as_ref(), virtual_workspace.as_ref());
        let changed: Result<Vec<usize>, String> = {
            let mut profile = self.profile_storage.lock().unwrap();
            let mut workspace = self.workspace_storage.lock().unwrap();
            let mut enablement = Enablement { profile: &mut profile, workspace: self.folder.is_some().then_some(&mut *workspace), virtual_workspace: virtual_workspace.is_some() };
            let mut changed = Vec::new();
            let mut result = Ok(());
            for id in ids {
                let Some(index) = viewlet.installed.iter().position(|extension| extension.id.eq_ignore_ascii_case(id)) else {
                    result = Err(crate::nls::localize_args("vs/platform/extensionManagement/common/extensionManagementCLI#notInstalled", "Extension '{0}' is not installed.", &[id]));
                    break;
                };
                match enablement.set_enablement(&inputs, index, state) {
                    Ok(indexes) => changed.extend(indexes),
                    Err(error) => {
                        result = Err(error);
                        break;
                    }
                }
            }
            result.map(|()| changed)
        };
        let changed = match changed {
            Ok(changed) => changed,
            Err(error) => {
                self.notify_error(error.clone());
                return Outcome::error(error);
            }
        };
        if changed.is_empty() {
            return Outcome::done();
        }
        self.apply_enablement(cx)
    }

    /// Starts what is enabled and not running, stops what runs and is disabled.
    fn apply_enablement(&mut self, cx: &mut Context<Self>) -> Outcome {
        // Knox starts and ends with the window.
        let local = self.local_extensions_where(|extension| !super::knox::is_extension(&extension.id));
        let to_add: Vec<ScannedExtension> = local.iter().filter(|extension| extension.enablement.is_enabled() && !extension.running).filter_map(|extension| extension.local.clone()).collect();
        let to_remove: Vec<String> = local.iter().filter(|extension| !extension.enablement.is_enabled() && extension.running).map(|extension| extension.identifier().id).collect();
        self.refresh_extensions_views(cx);
        if to_add.is_empty() && to_remove.is_empty() {
            return Outcome::done();
        }
        self.run_extension_jobs(vec![Job::Delta(to_add, to_remove)], None, cx, |error| error)
    }

    /// `_onDidUninstallExtension`: the uninstalled extension leaves the enablement lists.
    pub(super) fn reset_extension_enablement(&mut self, id: &str) {
        let mut profile = self.profile_storage.lock().unwrap();
        let mut workspace = self.workspace_storage.lock().unwrap();
        let mut enablement = Enablement { profile: &mut profile, workspace: self.folder.is_some().then_some(&mut *workspace), virtual_workspace: false };
        enablement.reset(&Identifier { id: id.to_owned(), uuid: None });
    }

    fn set_all_enablement(&mut self, state: EnablementState, cx: &mut Context<Self>) -> Outcome {
        let ids: Vec<String> = self.local_extensions().iter().filter(|extension| !extension.is_builtin() && !extension.is_language_pack()).map(|extension| extension.identifier().id).collect();
        self.set_extension_enablement(&ids, state, cx)
    }

    /// `extensionsWorkbenchService.outdated`.
    pub fn outdated_extensions(&self) -> Vec<Extension> {
        self.local_extensions().into_iter().filter(|extension| extension.outdated()).collect()
    }

    /// `install(extension)` of the gallery's latest version over the installed one.
    pub(super) fn update_extension(&mut self, extension: &Extension, cx: &mut Context<Self>) -> Outcome {
        let pre_release = extension.pre_release();
        let id = extension.identifier().id;
        self.install_from_gallery(id, None, pre_release, None, cx)
    }

    pub(crate) fn registry_startup_delay(&self, cx: &App) -> Duration {
        if self.stores.enabled().any(|store| store.kind == StoreKind::Static) {
            self.extensions_viewlet.registry_ready_at.saturating_duration_since(cx.background_executor().now())
        } else {
            Duration::ZERO
        }
    }

    /// extensionsWorkbenchService.ts eventuallyCheckForUpdates. Only the first check
    /// splits when there is a static registry. Re-read settings and installs after the wait.
    fn eventually_check_for_updates(&mut self, scope: UpdateScope, cx: &mut Context<Self>) {
        let delay = match scope {
            UpdateScope::Immediate => Duration::ZERO,
            UpdateScope::Deferred => self.registry_startup_delay(cx),
            UpdateScope::All => UPDATES_CHECK_INTERVAL,
        };
        self.extensions_viewlet.update_check = Some(cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(delay).await;
            let _ = workbench.update(cx, |workbench, cx| {
                let (check, next) = match scope {
                    UpdateScope::Immediate if !workbench.registry_startup_delay(cx).is_zero() => (UpdateScope::Immediate, UpdateScope::Deferred),
                    UpdateScope::Deferred => (UpdateScope::Deferred, UpdateScope::All),
                    _ => (UpdateScope::All, UpdateScope::All),
                };
                if workbench.setting("extensions.autoCheckUpdates") != false {
                    workbench.check_for_updates_task(check, cx).detach();
                }
                workbench.eventually_check_for_updates(next, cx);
            });
        }));
    }

    /// `checkForUpdates`: the latest compatible version of each installed user extension in its store; then
    /// `autoUpdateExtensions` when `extensions.autoUpdate` is on.
    pub(super) fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        self.check_for_updates_task(UpdateScope::All, cx).detach();
    }

    fn check_for_updates_task(&mut self, scope: UpdateScope, cx: &mut Context<Self>) -> Task<()> {
        let installed: Vec<_> = self.extensions_viewlet.installed.iter()
            .filter(|extension| extension.description["isBuiltin"] != true)
            .filter(|extension| {
                // A local VSIX has no recorded store. Keep the whole ordered lookup
                // together so a later gallery cannot win by answering first.
                let gallery = || extension.description[exthost::stores::STORE_KEY].as_str()
                    .and_then(|id| self.stores.get(id)).is_some_and(|store| store.kind != StoreKind::Static);
                match scope {
                    UpdateScope::All => true,
                    UpdateScope::Immediate => gallery(),
                    UpdateScope::Deferred => !gallery(),
                }
            })
            .map(exthost::stores::update_query)
            .collect();
        if installed.is_empty() {
            return Task::ready(());
        }
        let stores = self.stores.clone();
        let fetch = cx.background_executor().spawn(async move { stores.updates(&installed) });
        cx.spawn(async move |workbench, cx| {
            let found = match fetch.await {
                Ok(found) => found,
                Err(error) => return eprintln!("[extensions] checking for updates: {error:#}"),
            };
            let _ = workbench.update(cx, |workbench, cx| {
                let mut checked = std::collections::HashSet::with_capacity(found.len());
                for gallery in found {
                    let id = gallery.id.to_lowercase();
                    checked.insert(id.clone());
                    workbench.extensions_viewlet.gallery.insert(id, gallery);
                }
                workbench.refresh_extensions_views(cx);
                workbench.auto_update_extensions(&checked, cx);
            });
        })
    }

    /// `CheckForUpdatesAction`: the check, then a notification of what it found.
    fn check_for_updates_and_notify(&mut self, cx: &mut Context<Self>) {
        let check = self.check_for_updates_task(UpdateScope::All, cx);
        cx.spawn(async move |workbench, cx| {
            check.await;
            let _ = workbench.update(cx, |workbench, cx| {
                let outdated = workbench.outdated_extensions();
                let message = match outdated.len() {
                    0 => localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#noUpdatesAvailable"), "All extensions are up to date.").into(),
                    1 => "1 extension has an update available.".to_owned(),
                    count => format!("{count} extensions have updates available."),
                };
                drop(workbench.prompt_notification(Severity::Info, message, &[]));
                cx.notify();
            });
        })
        .detach();
    }

    /// `autoUpdateExtensions`: `shouldAutoUpdateExtension` with `extensions.autoUpdate`, the per extension choice,
    /// and `extensions.autoUpdateDelay` hours after the gallery published the version.
    fn auto_update_extensions(&mut self, checked: &std::collections::HashSet<String>, cx: &mut Context<Self>) {
        let on = self.auto_update_on();
        let selected = self.auto_update_selection();
        let delay_hours = self.setting("extensions.autoUpdateDelay").as_f64().unwrap_or(12.);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0., |elapsed| elapsed.as_millis() as f64);
        for extension in self.outdated_extensions() {
            let id = extension.identifier().id.to_lowercase();
            if !checked.contains(&id) || self.extensions_viewlet.installing.contains(&id) {
                continue;
            }
            let wanted = match on {
                true => !selected.contains(&format!("-{id}")) && !matches!(extension.enablement, EnablementState::DisabledGlobally | EnablementState::DisabledWorkspace),
                false => auto_updated_while_off(&selected, &extension),
            };
            let published = extension.gallery.as_ref().and_then(|gallery| iso_millis(&gallery.last_updated)).unwrap_or(0.);
            let delayed = published > 0. && now - published < delay_hours * 3_600_000.;
            if wanted && !delayed {
                drop(self.update_extension(&extension, cx));
            }
        }
    }

    /// The stored per extension choices (`extensions.autoUpdate` storage key): ids to update, `-id` to skip.
    fn auto_update_selection(&self) -> Vec<String> {
        let storage = self.profile_storage.lock().unwrap();
        storage.get("extensions.autoUpdate").and_then(|text| serde_json::from_str::<Vec<String>>(text).ok()).unwrap_or_default()
    }

    /// `ToggleAutoUpdateForExtensionAction` (`updateAutoUpdateEnablementFor(extension)`): with auto update on, `-id`
    /// marks it skipped; off, `id` marks it updated and `-id` skips it while its publisher is auto updated.
    fn toggle_auto_update_for(&mut self, extension: &Extension, cx: &mut Context<Self>) {
        let mut selected = self.auto_update_selection();
        let id = extension.identifier().id.to_lowercase();
        let skip = format!("-{id}");
        let remove = |selected: &mut Vec<String>, entry: &str| selected.retain(|selected| selected != entry);
        if self.auto_update_on() {
            match selected.contains(&skip) {
                true => remove(&mut selected, &skip),
                false => selected.push(skip),
            }
        } else {
            let enable = !auto_updated_while_off(&selected, extension);
            let publisher = selected.contains(&extension.publisher().to_lowercase());
            remove(&mut selected, &id);
            remove(&mut selected, &skip);
            match (enable, publisher) {
                (true, false) => selected.push(id),
                (false, true) => selected.push(skip),
                _ => {}
            }
        }
        self.write_auto_update_selection(selected, cx);
    }

    /// `ToggleAutoUpdatesForPublisherAction` (`updateAutoUpdateEnablementFor(publisher)`), run while auto update is off.
    fn toggle_auto_update_for_publisher(&mut self, publisher: &str, cx: &mut Context<Self>) {
        let mut selected = self.auto_update_selection();
        let publisher = publisher.to_lowercase();
        match selected.contains(&publisher) {
            true => selected.retain(|selected| *selected != publisher),
            false => selected.push(publisher),
        }
        self.write_auto_update_selection(selected, cx);
    }

    fn write_auto_update_selection(&mut self, selected: Vec<String>, cx: &mut Context<Self>) {
        let mut storage = self.profile_storage.lock().unwrap();
        match selected.is_empty() {
            true => storage.delete("extensions.autoUpdate"),
            false => storage.set("extensions.autoUpdate", json!(selected).to_string()),
        }
        drop(storage);
        cx.notify();
    }

    /// `isAutoUpdateEnabled`: `extensions.autoUpdate` is neither false, "off" nor "onlySelectedExtensions".
    pub(super) fn auto_update_on(&self) -> bool {
        let auto_update = self.setting("extensions.autoUpdate");
        !matches!(auto_update.as_str(), Some("off") | Some("onlySelectedExtensions")) && auto_update != false
    }

    /// `isAutoUpdateEnabledFor(extension)`.
    pub(super) fn is_auto_update_enabled_for(&self, extension: &Extension) -> bool {
        let id = extension.identifier().id.to_lowercase();
        let selected = self.auto_update_selection();
        match self.auto_update_on() {
            true => !selected.contains(&format!("-{id}")),
            false => auto_updated_while_off(&selected, extension),
        }
    }

    /// StatusUpdater: the outdated enabled extensions plus those needing a restart, and its hover text.
    pub(super) fn extensions_badge(&self) -> Option<(usize, String)> {
        // A built-in extension is never outdated nor counted as needing a restart; cloning the ~100 built-in
        // manifests on every frame cost 6% of an editor frame.
        let local = self.local_extensions_where(|local| local.description["isBuiltin"] != true);
        let auto_restart = self.setting("extensions.autoRestart") == true;
        let action_required = if auto_restart { 0 } else { local.iter().filter(|extension| extension.restart_required && !extension.is_builtin()).count() };
        let outdated = local.iter().filter(|extension| extension.outdated() && extension.enablement.is_enabled() && !extension.restart_required).count();
        let count = outdated + action_required;
        if count == 0 {
            return None;
        }
        let mut message = String::new();
        if outdated > 0 {
            message += &if outdated == 1 { crate::nls::localize_args("vs/workbench/contrib/extensions/browser/extensionsViewlet#extensionToUpdate", "{0} requires update", &[&outdated.to_string()]) } else { crate::nls::localize_args("vs/workbench/contrib/extensions/browser/extensionsViewlet#extensionsToUpdate", "{0} require update", &[&outdated.to_string()]) };
        }
        if outdated > 0 && action_required > 0 {
            message += ", ";
        }
        if action_required > 0 {
            message += &if action_required == 1 { crate::nls::localize_args("vs/workbench/contrib/extensions/browser/extensionsViewlet#extensionToReload", "{0} requires restart", &[&action_required.to_string()]) } else { crate::nls::localize_args("vs/workbench/contrib/extensions/browser/extensionsViewlet#extensionsToReload", "{0} require restart", &[&action_required.to_string()]) };
        }
        Some((count, message))
    }

    /// Downloads a gallery icon once; the row shows it when it arrives, drawn again by `view`.
    pub(super) fn request_extension_icon(&mut self, url: &str, view: gpui::EntityId, cx: &mut Context<Self>) {
        if self.extensions_viewlet.icons.contains_key(url) {
            return;
        }
        self.extensions_viewlet.icons.insert(url.to_owned(), None);
        let url = url.to_owned();
        let fetch = {
            let url = url.clone();
            cx.background_executor().spawn(async move {
                let response = exthost::request::request(&exthost::request::Request { url: &url, method: "GET", headers: &[], body: None, timeout: Duration::from_secs(30) })?;
                anyhow::ensure!(response.status == 200, "status {}", response.status);
                Ok(response.body)
            })
        };
        cx.spawn(async move |workbench, cx| {
            let bytes: anyhow::Result<Vec<u8>> = fetch.await;
            let _ = workbench.update(cx, |workbench, cx| {
                let image = bytes.ok().and_then(|bytes| image_format(&bytes).map(|format| Arc::new(Image::from_bytes(format, bytes))));
                workbench.extensions_viewlet.icons.insert(url, image);
                App::notify(cx, view);
            });
        })
        .detach();
    }

    /// Writes a user setting from a command (the auto update actions).
    fn write_user_setting_value(&mut self, key: &str, value: Value, cx: &mut Context<Self>) -> Outcome {
        let mut settings = self.settings.lock().unwrap();
        match settings.update_value_derived(key, Some(&value)) {
            Ok(change) if !change.is_empty() => self.host.send_configuration_change(&settings, &change),
            Ok(_) => {}
            Err(error) => return Outcome::error(error.to_string()),
        }
        drop(settings);
        cx.notify();
        Outcome::done()
    }
}

/// `queryGallery`'s options of a query, but its page: `@sort:` and the install count order of `@popular` as upstream,
/// with the query text as the stores get it.
fn gallery_options(query: &Query) -> QueryOptions {
    let mut text = query.value.clone();
    let mut sort_by = match query.sort_by.as_str() {
        "installs" => Some(exthost::stores::SortBy::InstallCount),
        "rating" => Some(exthost::stores::SortBy::WeightedRating),
        "name" => Some(exthost::stores::SortBy::Title),
        "publishedDate" => Some(exthost::stores::SortBy::PublishedDate),
        "updateDate" => Some(exthost::stores::SortBy::LastUpdatedDate),
        _ => None,
    };
    if model::is_search_popular_query(&text) {
        text = text.replace("@popular", "");
        sort_by = sort_by.or(Some(exthost::stores::SortBy::InstallCount));
    }
    if model::is_search_recently_published_query(&text) {
        text = text.replace("@recentlyPublished", "");
        sort_by = sort_by.or(Some(exthost::stores::SortBy::PublishedDate));
    }
    QueryOptions { text: text.trim().chars().take(350).collect(), page_size: Some(PAGE_SIZE), page_number: 1, sort_by, sort_order: None, include_pre_release: !crate::product::is_stable() }
}

/// The order the stores' pages merge in: the query's sort, else install count for a query without text, which the
/// stores rank so; none keeps each store's relevance.
fn merge_order(options: &QueryOptions) -> Option<exthost::stores::SortBy> {
    options.sort_by.or(options.text.is_empty().then_some(exthost::stores::SortBy::InstallCount))
}

/// The image format by its magic bytes; gallery icons are PNG, JPEG or SVG.
fn image_format(bytes: &[u8]) -> Option<ImageFormat> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some(ImageFormat::Png),
        [0xFF, 0xD8, ..] => Some(ImageFormat::Jpeg),
        [b'G', b'I', b'F', ..] => Some(ImageFormat::Gif),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some(ImageFormat::Webp),
        _ if String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).contains("<svg") => Some(ImageFormat::Svg),
        _ => None,
    }
}

/// `shouldAutoUpdateExtension` with auto update off: the extension is selected, or its publisher is and it is not skipped.
fn auto_updated_while_off(selected: &[String], extension: &Extension) -> bool {
    let id = extension.identifier().id.to_lowercase();
    selected.contains(&id) || (selected.contains(&extension.publisher().to_lowercase()) && !selected.contains(&format!("-{id}")))
}

/// `Date.parse` of the gallery's ISO 8601 UTC dates (`2024-01-31T12:00:00.000Z`), in milliseconds.
pub fn iso_millis(date: &str) -> Option<f64> {
    let (day, time) = date.split_once('T')?;
    let mut day_parts = day.split('-').map(|part| part.parse::<i64>().ok());
    let (year, month, day) = (day_parts.next()??, day_parts.next()??, day_parts.next()??);
    let time = time.trim_end_matches('Z');
    let mut time_parts = time.split(':');
    let hours: f64 = time_parts.next()?.parse().ok()?;
    let minutes: f64 = time_parts.next()?.parse().ok()?;
    let seconds: f64 = time_parts.next().unwrap_or("0").parse().ok()?;
    // Days from civil (Howard Hinnant's algorithm).
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146097 + day_of_era - 719468;
    Some(days as f64 * 86_400_000. + hours * 3_600_000. + minutes * 60_000. + seconds * 1000.)
}

/// `extension.url`: the page of a gallery extension in its store; none when the store has no item URL.
fn gallery_link(extension: &Extension) -> Option<&str> {
    extension.gallery.as_ref().map(|gallery| gallery.detail_link.as_str()).filter(|link| !link.is_empty())
}

/// `CopyExtensionAction`: name, id, description, version, publisher and, when it has one, the link of its store's page.
fn copy_text(stores: &exthost::stores::Stores, extension: &Extension) -> String {
    let mut lines = vec![
        crate::nls::localize_args("vs/workbench/contrib/extensions/browser/extensionsCopyActions#extensionInfoName", "Name: {0}", &[extension.display_name()]),
        crate::nls::localize_args("vs/workbench/contrib/extensions/browser/extensionsCopyActions#extensionInfoId", "Id: {0}", &[&extension.identifier().id]),
        crate::nls::localize_args("vs/workbench/contrib/extensions/browser/extensionsCopyActions#extensionInfoDescription", "Description: {0}", &[extension.description()]),
        crate::nls::localize_args("vs/workbench/contrib/extensions/browser/extensionsCopyActions#extensionInfoVersion", "Version: {0}", &[extension.version()]),
        crate::nls::localize_args("vs/workbench/contrib/extensions/browser/extensionsCopyActions#extensionInfoPublisher", "Publisher: {0}", &[extension.publisher_display_name()]),
    ];
    if let Some(link) = gallery_link(extension) {
        let store = extension.store().unwrap_or_default();
        let store = stores.get(store).map_or(store, |store| store.name.as_str());
        lines.push(format!("{store} Link: {link}"));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests;
