//! The workbench's view of one extension (extensionsWorkbenchService.ts `Extension`): its installed copy, its
//! gallery entry, its enablement and runtime state; and the queries of the Extensions view over them
//! (extensionQuery.ts `Query`, extensionsViews.ts `filterLocal` and its `is*Query` tests).

use std::cmp::Ordering;
use std::sync::LazyLock;

use exthost::stores::GalleryExtension;
use exthost::scan::ScannedExtension;
use regex::Regex;
use serde_json::Value;

use crate::command_palette::locale_compare;
use crate::extension_enablement::{EnablementState, Identifier, VirtualWorkspaceSupport, virtual_workspace_support};

/// `ExtensionState`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExtensionState {
    Installing,
    Installed,
    Uninstalling,
    Uninstalled,
}

#[derive(Clone, Debug)]
pub struct Extension {
    pub local: Option<ScannedExtension>,
    pub gallery: Option<GalleryExtension>,
    pub state: ExtensionState,
    pub enablement: EnablementState,
    /// The host runs it (`extensionService.extensions` has it).
    pub running: bool,
    /// `runtimeState`: installed, removed or changed while the host runs an older copy, so a restart applies it.
    pub restart_required: bool,
}

impl Extension {
    fn manifest(&self) -> Option<&Value> {
        self.local.as_ref().map(|local| &*local.description)
    }

    fn manifest_str(&self, key: &str) -> Option<&str> {
        self.manifest().and_then(|manifest| manifest[key].as_str())
    }

    pub fn identifier(&self) -> Identifier {
        if let Some(gallery) = &self.gallery {
            return Identifier { id: gallery.id.clone(), uuid: (!gallery.uuid.is_empty()).then(|| gallery.uuid.clone()) };
        }
        let local = self.local.as_ref().expect("an extension is installed or from the gallery");
        Identifier { id: local.id.clone(), uuid: local.description["uuid"].as_str().map(str::to_owned) }
    }

    pub fn is_builtin(&self) -> bool {
        self.manifest().is_some_and(|manifest| manifest["isBuiltin"] == true)
    }

    pub fn name(&self) -> &str {
        match &self.gallery {
            Some(gallery) => &gallery.name,
            None => self.manifest_str("name").unwrap_or_default(),
        }
    }

    pub fn display_name(&self) -> &str {
        match &self.gallery {
            Some(gallery) if !gallery.display_name.is_empty() => &gallery.display_name,
            Some(gallery) => &gallery.name,
            None => self.manifest_str("displayName").unwrap_or(self.name()),
        }
    }

    pub fn publisher(&self) -> &str {
        match &self.gallery {
            Some(gallery) => &gallery.publisher,
            None => self.manifest_str("publisher").unwrap_or_default(),
        }
    }

    pub fn publisher_display_name(&self) -> &str {
        match &self.gallery {
            Some(gallery) if !gallery.publisher_display_name.is_empty() => &gallery.publisher_display_name,
            Some(gallery) => &gallery.publisher,
            None => self.manifest_str("publisherDisplayName").unwrap_or(self.publisher()),
        }
    }

    pub fn description(&self) -> &str {
        match &self.gallery {
            Some(gallery) => &gallery.description,
            None => self.manifest_str("description").unwrap_or_default(),
        }
    }

    /// The installed version, else the gallery's.
    pub fn version(&self) -> &str {
        self.manifest_str("version").unwrap_or_else(|| self.latest_version())
    }

    pub fn latest_version(&self) -> &str {
        match &self.gallery {
            Some(gallery) => &gallery.version,
            None => self.manifest_str("version").unwrap_or_default(),
        }
    }

    pub fn install_count(&self) -> Option<f64> {
        self.gallery.as_ref().map(|gallery| gallery.install_count)
    }

    pub fn rating(&self) -> Option<f64> {
        self.gallery.as_ref().map(|gallery| gallery.rating)
    }

    pub fn rating_count(&self) -> Option<f64> {
        self.gallery.as_ref().map(|gallery| gallery.rating_count)
    }

    pub fn installed_timestamp(&self) -> Option<u64> {
        self.manifest().and_then(|manifest| manifest["__metadata"]["installedTimestamp"].as_u64().or(manifest["installedTimestamp"].as_u64()))
    }

    pub fn updated(&self) -> bool {
        self.manifest().is_some_and(|manifest| manifest["__metadata"]["updated"] == true)
    }

    pub fn pre_release(&self) -> bool {
        self.manifest().is_some_and(|manifest| manifest["preRelease"] == true)
    }

    /// `outdated`: a newer gallery version of an installed user extension (built-ins update with the product).
    pub fn outdated(&self) -> bool {
        let (Some(gallery), Some(local)) = (&self.gallery, &self.local) else { return false };
        if self.is_builtin() || (!self.pre_release() && gallery.is_pre_release_version) {
            return false;
        }
        let local_version = local.description["version"].as_str().and_then(|version| semver::Version::parse(version).ok());
        let latest = semver::Version::parse(&gallery.version).ok();
        if let (Some(latest), Some(local_version)) = (&latest, &local_version)
            && latest > local_version
        {
            return true;
        }
        // `outdatedTargetPlatform`.
        let target = local.description["targetPlatform"].as_str().unwrap_or("undefined");
        !["undefined", "web"].contains(&target) && gallery.target_platform != "web" && target != gallery.target_platform && latest == local_version
    }

    /// `categories`: the installed manifest's unless outdated, else the gallery's.
    pub fn categories(&self) -> Vec<String> {
        if let Some(categories) = self.manifest().and_then(|manifest| manifest["categories"].as_array()).filter(|_| !self.outdated()) {
            return categories.iter().filter_map(Value::as_str).map(str::to_owned).collect();
        }
        self.gallery.as_ref().map(|gallery| gallery.categories.clone()).unwrap_or_default()
    }

    pub fn is_language_pack(&self) -> bool {
        self.manifest().is_some_and(|manifest| manifest["contributes"]["localizations"].as_array().is_some_and(|items| !items.is_empty()))
    }

    /// The store it comes from: its gallery entry's, else the one its install recorded.
    pub fn store(&self) -> Option<&str> {
        match &self.gallery {
            Some(gallery) => Some(gallery.store.as_str()),
            None => self.manifest_str(exthost::stores::STORE_KEY),
        }
    }

    fn matches_name(&self, value: &str) -> bool {
        self.name().to_lowercase().contains(value) || self.display_name().to_lowercase().contains(value)
    }
}

/// extensionQuery.ts `Query`: the text, the `@sort:` it names, and the port's `@store:`, the store the results come
/// from by its id or name (`@store:"Open VSX"` or `@store:open-vsx`); empty for every store.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Query {
    pub value: String,
    pub sort_by: String,
    pub store: String,
}

static SORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"@sort:(\w+)(-\w*)?").unwrap());
static STORE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)@store:(?:"([^"]*)"|([^\s"]+))"#).unwrap());

impl Query {
    pub fn new(value: &str, sort_by: &str) -> Query {
        Query { value: value.trim().to_owned(), sort_by: sort_by.to_owned(), store: String::new() }
    }

    /// `Query.parse`: the last `@sort:` and the last `@store:` win and leave the text.
    pub fn parse(value: &str) -> Query {
        let sort_by = SORT.captures_iter(value).last().map(|captures| captures[1].to_owned()).unwrap_or_default();
        let store = STORE.captures_iter(value).last().and_then(|captures| captures.get(1).or(captures.get(2))).map_or("", |store| store.as_str()).trim().to_owned();
        let value = STORE.replace_all(&SORT.replace_all(value, ""), "").into_owned();
        Query { store, ..Query::new(&value, &sort_by) }
    }
}

/// The `@store:` filter of a store, quoted as the Filter menu types it.
pub fn store_filter(name: &str) -> String {
    format!("@store:\"{name}\"")
}

impl std::fmt::Display for Query {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts: Vec<String> = Vec::new();
        if !self.value.is_empty() {
            parts.push(self.value.clone());
        }
        if !self.store.is_empty() {
            parts.push(store_filter(&self.store));
        }
        if !self.sort_by.is_empty() {
            parts.push(format!("@sort:{}", self.sort_by));
        }
        write!(formatter, "{}", parts.join(" "))
    }
}

/// One load of a search across stores: the stores' pages taken in turns in the setting's order, then, from more than
/// one store, stable-sorted by `order`, as each store sorted its own page.
pub fn merge_store_pages(pages: Vec<Vec<GalleryExtension>>, order: Option<exthost::stores::SortBy>) -> Vec<GalleryExtension> {
    let several = pages.len() > 1;
    let mut pages: Vec<std::vec::IntoIter<GalleryExtension>> = pages.into_iter().map(Vec::into_iter).collect();
    let mut merged = Vec::new();
    loop {
        let before = merged.len();
        merged.extend(pages.iter_mut().filter_map(Iterator::next));
        if merged.len() == before {
            break;
        }
    }
    if several {
        sort_store_results(&mut merged, order);
    }
    merged
}

fn sort_store_results(results: &mut [GalleryExtension], order: Option<exthost::stores::SortBy>) {
    use exthost::stores::SortBy;
    let descending = |a: f64, b: f64| b.partial_cmp(&a).unwrap_or(Ordering::Equal);
    match order {
        None | Some(SortBy::NoneOrRelevance) => {}
        Some(SortBy::InstallCount) => results.sort_by(|a, b| descending(a.install_count, b.install_count)),
        Some(SortBy::AverageRating | SortBy::WeightedRating) => results.sort_by(|a, b| descending(a.rating, b.rating)),
        Some(SortBy::Title) => results.sort_by_key(|extension| extension.display_name_or_id().to_lowercase()),
        Some(SortBy::PublisherName) => results.sort_by_key(|extension| extension.publisher_display_name.to_lowercase()),
        Some(SortBy::PublishedDate) => results.sort_by(|a, b| b.release_date.cmp(&a.release_date)),
        Some(SortBy::LastUpdatedDate) => results.sort_by(|a, b| b.last_updated.cmp(&a.last_updated)),
    }
}

/// `EXTENSION_CATEGORIES`.
pub const CATEGORIES: [&str; 20] = [
    "AI", "Azure", "Chat", "Data Science", "Debuggers", "Extension Packs", "Education", "Formatters", "Keymaps", "Language Packs", "Linters", "Machine Learning", "Notebooks", "Programming Languages", "SCM Providers", "Snippets", "Testing",
    "Themes", "Visualization", "Other",
];

/// The ids of the extension features registry (extensionFeaturesTab.ts and the contributions that register a
/// renderer), in registration order.
pub const FEATURES: [&str; 14] = ["activationEvents", "authentication", "commands", "configuration", "customEditors", "debuggers", "grammars", "iconThemes", "jsonValidation", "keybindings", "languages", "productIconThemes", "themes", "views"];

/// `NONE_CATEGORY`.
const NONE_CATEGORY: &str = "none";

/// The sort a view's query asks for (`IQueryOptions.sortBy` of `show`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortBy {
    InstallCount,
    WeightedRating,
    Title,
    PublishedDate,
    UpdateDate,
}

impl SortBy {
    pub fn parse(sort_by: &str) -> Option<SortBy> {
        match sort_by {
            "installs" => Some(SortBy::InstallCount),
            "rating" => Some(SortBy::WeightedRating),
            "name" => Some(SortBy::Title),
            "publishedDate" => Some(SortBy::PublishedDate),
            "updateDate" => Some(SortBy::UpdateDate),
            _ => None,
        }
    }
}

fn test(pattern: &str, text: &str) -> bool {
    Regex::new(pattern).expect("a query pattern").is_match(text)
}

pub fn is_local_extensions_query(query: &str, sort_by: &str) -> bool {
    is_installed_extensions_query(query)
        || is_search_installed_extensions_query(query)
        || is_outdated_extensions_query(query)
        || is_enabled_extensions_query(query)
        || is_disabled_extensions_query(query)
        || is_built_in_extensions_query(query)
        || is_search_built_in_extensions_query(query)
        || test(r"(?i)^@builtin:.+$", query.trim())
        || is_search_deprecated_extensions_query(query)
        || is_search_workspace_unsupported_extensions_query(query)
        || is_search_recently_updated_query(query)
        || is_restart_required_query(query)
        || is_search_extension_updates_query(query)
        || is_sort_installed_extensions_query(query, sort_by)
        || is_feature_extensions_query(query)
}

pub fn is_search_built_in_extensions_query(query: &str) -> bool {
    test(r"(?i)@builtin\s.+|.+\s@builtin", query)
}

pub fn is_built_in_extensions_query(query: &str) -> bool {
    test(r"(?i)^@builtin$", query.trim())
}

pub fn is_search_workspace_unsupported_extensions_query(query: &str) -> bool {
    test(r"(?i)^\s*@workspaceUnsupported(:(untrusted|virtual)(Partial)?)?(\s|$)", query)
}

pub fn is_installed_extensions_query(query: &str) -> bool {
    test(r"(?i)@installed$", query) && !test(r"(?i)@mcp|@agentPlugins", query)
}

pub fn is_search_installed_extensions_query(query: &str) -> bool {
    (test(r"(?i)@installed\s.", query) && !test(r"(?i)@mcp|@agentPlugins", query)) || is_feature_extensions_query(query)
}

pub fn is_outdated_extensions_query(query: &str) -> bool {
    test(r"(?i)@outdated", query)
}

pub fn is_enabled_extensions_query(query: &str) -> bool {
    test(r"(?i)@enabled", query) && !test(r"(?i)@builtin", query)
}

pub fn is_disabled_extensions_query(query: &str) -> bool {
    test(r"(?i)@disabled", query) && !test(r"(?i)@builtin", query)
}

pub fn is_search_deprecated_extensions_query(query: &str) -> bool {
    test(r"(?i)@deprecated", query)
}

pub fn is_recommended_extensions_query(query: &str) -> bool {
    test(r"(?i)^@recommended$", query.trim())
}

pub fn is_search_recommended_extensions_query(query: &str) -> bool {
    test(r"(?i)@recommended\s.+", query)
}

pub fn is_sort_installed_extensions_query(query: &str, sort_by: &str) -> bool {
    (!sort_by.is_empty() && query.is_empty()) || (sort_by.is_empty() && test(r"(?i)^@sort:\S*$", query))
}

pub fn is_search_popular_query(query: &str) -> bool {
    test(r"(?i)@popular", query)
}

pub fn is_search_recently_published_query(query: &str) -> bool {
    test(r"(?i)@recentlyPublished", query)
}

pub fn is_search_recently_updated_query(query: &str) -> bool {
    test(r"(?i)@recentlyUpdated", query)
}

pub fn is_restart_required_query(query: &str) -> bool {
    test(r"(?i)@restartrequired", query)
}

pub fn is_search_extension_updates_query(query: &str) -> bool {
    test(r"(?i)@updates", query)
}

pub fn is_sort_update_date_query(query: &str) -> bool {
    test(r"(?i)@sort:updateDate", query)
}

pub fn is_feature_extensions_query(query: &str) -> bool {
    test(r"(?i)@contribute:", query)
}

/// `isRecommendationsQuery`.
pub fn is_recommendations_query(query: &str) -> bool {
    test(r"(?i)@recommended:(workspace|keymaps|languages|remotes|all)|@exe:.+", query) || is_search_recommended_extensions_query(query) || is_recommended_extensions_query(query)
}

/// `normalizedQuery` of the viewlet's search box.
pub fn normalized_query(value: &str) -> String {
    value.trim().replace("@category", "category").replace("@tag:", "tag:").replace("@ext:", "ext:").replace("@featured", "featured")
}

/// `RECENT_UPDATE_DURATION`: 7 days.
const RECENT_UPDATE_DURATION: u64 = 7 * 24 * 60 * 60 * 1000;

/// `parseCategories`: `category:x` and `category:"x y"` taken out of the text; a `-` prefix excludes.
fn parse_categories(value: &str) -> (String, Vec<String>, Vec<String>) {
    static CATEGORY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\bcategory:("([^"]*)"|([^"]\S*))(\s+|\b|$)"#).unwrap());
    let (mut included, mut excluded) = (Vec::new(), Vec::new());
    for captures in CATEGORY.captures_iter(value) {
        let entry = captures.get(3).or(captures.get(2)).map_or("", |m| m.as_str()).to_lowercase();
        let list = if entry.starts_with('-') { &mut excluded } else { &mut included };
        if !list.contains(&entry) {
            list.push(entry);
        }
    }
    (CATEGORY.replace_all(value, "").into_owned(), included, excluded)
}

fn matches_categories(extension: &Extension, included: &[String], excluded: &[String]) -> bool {
    if included.is_empty() && excluded.is_empty() {
        return true;
    }
    let categories: Vec<String> = extension.categories().iter().map(|category| category.to_lowercase()).collect();
    if categories.is_empty() {
        return included.iter().any(|category| category == NONE_CATEGORY);
    }
    if categories.iter().any(|category| excluded.contains(category)) {
        return false;
    }
    categories.iter().any(|category| included.contains(category))
}

/// `filterWorkspaceUnsupported` without the untrusted half: workspace trust is off in these views.
fn filter_workspace_unsupported<'a>(local: &'a [Extension], value: &str, virtual_workspace: Option<&Value>) -> Vec<&'a Extension> {
    static UNSUPPORTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*@workspaceUnsupported(?::(untrusted|virtual)(Partial)?)?(?:\s+([^\s]*))?").expect("the query pattern"));
    let Some(found) = UNSUPPORTED.captures(value) else { return Vec::new() };
    let kind = found.get(1).map(|kind| kind.as_str().to_lowercase());
    let wanted = if found.get(2).is_some() { VirtualWorkspaceSupport::Limited } else { VirtualWorkspaceSupport::Unsupported };
    let name_filter = found.get(3).map(|name| name.as_str().to_lowercase());
    let Some(configured) = virtual_workspace.filter(|_| kind.as_deref() != Some("untrusted")) else { return Vec::new() };
    let support = |extension: &Extension| extension.local.as_ref().map(|local| virtual_workspace_support(&local.id, &local.description, configured));
    local
        .iter()
        .filter(|extension| name_filter.as_ref().is_none_or(|name| extension.name().to_lowercase().contains(name) || extension.display_name().to_lowercase().contains(name)))
        .filter(|extension| match kind {
            Some(_) => support(extension) == Some(wanted),
            None => support(extension) != Some(VirtualWorkspaceSupport::Supported),
        })
        .collect()
}

/// extensionsViews.ts `toSpecificWorkspaceUnsupportedQuery`: `None` for a query of another qualifier.
pub fn to_specific_workspace_unsupported_query(query: &str, qualifier: &str) -> Option<String> {
    if query.is_empty() {
        return Some(format!("@workspaceUnsupported:{qualifier}"));
    }
    let specific = Regex::new(&format!(r"(?i)@workspaceUnsupported(:{qualifier})?(\s|$)")).expect("the qualifier pattern");
    let found = specific.captures(query)?;
    match found.get(1) {
        Some(_) => Some(query.to_owned()),
        None => Some(Regex::new("(?i)@workspaceUnsupported").expect("a query pattern").replace_all(query, format!("@workspaceUnsupported:{qualifier}")).into_owned()),
    }
}

fn strip(value: &str, pattern: &str) -> String {
    let value = Regex::new(pattern).expect("a query pattern").replace_all(value, "");
    SORT.replace_all(&value, "").trim().to_lowercase()
}

/// `filterLocal`: the installed extensions a local query shows, in its order, those of the `@store:` store only. `now` is
/// `Date.now()`, `virtual_workspace` the `extensions.supportVirtualWorkspaces` value in a virtual workspace.
pub fn filter_local<'a>(local: &'a [Extension], query: &Query, sort_by: Option<SortBy>, now: u64, virtual_workspace: Option<&Value>) -> Vec<&'a Extension> {
    let mut result = filter_local_of_every_store(local, query, sort_by, now, virtual_workspace);
    if !query.store.is_empty() {
        result.retain(|extension| extension.store() == Some(query.store.as_str()));
    }
    result
}

fn filter_local_of_every_store<'a>(local: &'a [Extension], query: &Query, sort_by: Option<SortBy>, now: u64, virtual_workspace: Option<&Value>) -> Vec<&'a Extension> {
    let value = query.value.as_str();
    let include_builtin = test(r"(?i)@builtin", value);
    let (text, included, excluded) = parse_categories(value);
    let in_categories = |extension: &Extension| matches_categories(extension, &included, &excluded);
    let by_display_name = |a: &&Extension, b: &&Extension| locale_compare(a.display_name(), b.display_name());
    let mut result: Vec<&Extension>;
    if test(r"(?i)@installed", value) {
        let text = strip(&text, "@installed");
        let matching = |extension: &Extension| (extension.matches_name(&text) || extension.description().to_lowercase().contains(&text)) && in_categories(extension);
        if sort_by.is_some() {
            result = local.iter().filter(|extension| !extension.is_builtin() && matching(extension)).collect();
            return sort_extensions(result, sort_by);
        }
        result = local.iter().filter(|extension| (!extension.is_builtin() || extension.outdated() || extension.restart_required) && matching(extension)).collect();
        return installed_order(result);
    }
    if test(r"(?i)@outdated", value) {
        let text = strip(&text, "@outdated");
        result = local.iter().filter(|extension| extension.outdated() && extension.matches_name(&text) && in_categories(extension)).collect();
        result.sort_by(by_display_name);
        return sort_extensions(result, sort_by);
    }
    if test(r"(?i)@disabled", value) {
        let text = strip(&text, "(?i)@disabled|@builtin");
        result = local.iter().filter(|extension| (!include_builtin || extension.is_builtin()) && !extension.running && extension.matches_name(&text) && in_categories(extension)).collect();
        result.sort_by(by_display_name);
        return sort_extensions(result, sort_by);
    }
    if test(r"(?i)@enabled", value) {
        let text = strip(&text, "(?i)@enabled|@builtin");
        result = local.iter().filter(|extension| extension.is_builtin() == include_builtin && extension.running && extension.matches_name(&text) && in_categories(extension)).collect();
        result.sort_by(by_display_name);
        return sort_extensions(result, sort_by);
    }
    if test(r"(?i)@workspaceUnsupported", value) {
        return sort_extensions(filter_workspace_unsupported(local, value, virtual_workspace), sort_by);
    }
    // Open VSX serves no deprecation list (the control manifest), so this list is empty as upstream's is then.
    if test(r"(?i)@deprecated", value) {
        return Vec::new();
    }
    if test(r"(?i)@recentlyUpdated", value) {
        let text = strip(&text, "@recentlyUpdated");
        result = local
            .iter()
            .filter(|extension| !extension.is_builtin() && !extension.outdated() && extension.updated() && extension.installed_timestamp().is_some_and(|installed| now.saturating_sub(installed) < RECENT_UPDATE_DURATION))
            .filter(|extension| extension.matches_name(&text) && in_categories(extension))
            .collect();
        return sort_extensions(result, sort_by.or(Some(SortBy::UpdateDate)));
    }
    if test(r"(?i)@restartrequired", value) {
        let text = strip(&text, "(?i)@restartrequired");
        result = local.iter().filter(|extension| extension.restart_required && extension.matches_name(&text) && in_categories(extension)).collect();
        return sort_extensions(result, sort_by);
    }
    if test(r"(?i)@contribute:", value) {
        let feature = value.replace("@contribute:", "");
        let feature = feature.trim().split(' ').next().unwrap_or_default();
        if !FEATURES.contains(&feature) {
            return Vec::new();
        }
        return local.iter().filter(|extension| extension.local.as_ref().is_some_and(|local| contributes(&local.description, feature))).collect();
    }
    if include_builtin {
        let text = strip(&text, "(?i)@builtin");
        result = local.iter().filter(|extension| extension.is_builtin() && extension.matches_name(&text) && in_categories(extension)).collect();
        return sort_extensions(result, sort_by);
    }
    Vec::new()
}

/// The feature renderer's `shouldRender`: the manifest contributes it (activation events: has any).
pub fn contributes(manifest: &Value, feature: &str) -> bool {
    let value = match feature {
        "activationEvents" => &manifest["activationEvents"],
        _ => &manifest["contributes"][feature],
    };
    match value {
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
        Value::Null => false,
        _ => true,
    }
}

/// `filterInstalledExtensions` default order: incompatible, outdated, restart required, the rest; in each group
/// the running ones and language packs first, then the rest; each by name.
fn installed_order(extensions: Vec<&Extension>) -> Vec<&Extension> {
    let default_sort = |a: &&Extension, b: &&Extension| -> Ordering {
        let a_active = a.running || a.is_language_pack();
        let b_active = b.running || b.is_language_pack();
        b_active.cmp(&a_active).then_with(|| locale_compare(a.display_name(), b.display_name()))
    };
    let group = |extension: &Extension| match () {
        _ if extension.enablement == EnablementState::DisabledByInvalidExtension => 0,
        _ if extension.outdated() && extension.enablement.is_enabled() => 2,
        _ if extension.restart_required => 3,
        _ => 4,
    };
    let mut groups: [Vec<&Extension>; 5] = Default::default();
    for extension in extensions {
        groups[group(extension)].push(extension);
    }
    groups.into_iter().flat_map(|mut group| {
        group.sort_by(default_sort);
        group
    }).collect()
}

/// `sortExtensions`: installs and rating descending, update date newest first, else by name.
pub fn sort_extensions(mut extensions: Vec<&Extension>, sort_by: Option<SortBy>) -> Vec<&Extension> {
    match sort_by {
        Some(SortBy::InstallCount) => extensions.sort_by(|a, b| b.install_count().partial_cmp(&a.install_count()).unwrap_or(Ordering::Equal)),
        Some(SortBy::WeightedRating) => extensions.sort_by(|a, b| b.rating().partial_cmp(&a.rating()).unwrap_or(Ordering::Equal)),
        Some(SortBy::UpdateDate) => extensions.sort_by(|a, b| match (a.installed_timestamp(), b.installed_timestamp()) {
            (Some(a), Some(b)) => b.cmp(&a),
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (None, None) => Ordering::Equal,
        }),
        _ => extensions.sort_by(|a, b| locale_compare(a.display_name(), b.display_name())),
    }
    extensions
}

#[cfg(test)]
mod tests;
