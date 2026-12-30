//! extensionQuery.test.ts and the local query cases of extensionsViews.test.ts.

use exthost::scan::ScannedExtension;
use serde_json::{Value, json};

use super::*;

#[test]
fn parse() {
    let cases = [
        ("", "", ""),
        ("hello", "hello", ""),
        ("   hello world ", "hello world", ""),
        ("@sort", "@sort", ""),
        ("@sort:", "@sort:", ""),
        ("  @sort:  ", "@sort:", ""),
        ("@sort:installs", "", "installs"),
        ("   @sort:installs   ", "", "installs"),
        ("@sort:installs-", "", "installs"),
        ("@sort:installs-foo", "", "installs"),
        ("vs @sort:installs", "vs", "installs"),
        ("vs @sort:installs code", "vs  code", "installs"),
        ("@sort:installs @sort:ratings", "", "ratings"),
    ];
    for (input, value, sort_by) in cases {
        assert_eq!(Query::parse(input), Query::new(value, sort_by), "{input:?}");
    }
}

#[test]
fn to_string() {
    assert_eq!(Query::new("hello", "").to_string(), "hello");
    assert_eq!(Query::new("  hello    ", "").to_string(), "hello");
    assert_eq!(Query::new("", "installs").to_string(), "@sort:installs");
    assert_eq!(Query::new("  hello      ", "installs").to_string(), "hello @sort:installs");
}

#[test]
fn query_types() {
    assert!(is_built_in_extensions_query("@builtin"));
    for query in ["@installed", "@enabled", "@disabled", "@outdated", "@updates", "@sort:name", "@sort:updateDate", "@installed searchText", "@enabled searchText", "@disabled searchText", "@outdated searchText", "@updates searchText"] {
        assert!(is_local_extensions_query(query, ""), "{query}");
    }
    for query in ["@agentPlugins @installed", "@agentPlugins @installed searchText", "@mcp @installed", "@mcp @installed searchText"] {
        assert!(!is_local_extensions_query(query, ""), "{query}");
    }
}

fn local(name: &str, manifest: Value, builtin: bool, installed: u64, running: bool) -> Extension {
    let mut description = json!({ "name": name, "publisher": "pub", "version": "1.0.0", "isBuiltin": builtin, "__metadata": { "installedTimestamp": installed } });
    for (key, value) in manifest.as_object().unwrap() {
        description[key] = value.clone();
    }
    let local = ScannedExtension { id: format!("pub.{name}"), location: Default::default(), description: description.into() };
    let enablement = if running { EnablementState::EnabledGlobally } else { EnablementState::DisabledGlobally };
    Extension { local: Some(local), gallery: None, state: ExtensionState::Installed, enablement, running, restart_required: false }
}

const NOW: u64 = 1_000_000_000_000;

/// The installed extensions of extensionsViews.test.ts.
fn fixture() -> Vec<Extension> {
    vec![
        local("first-enabled-extension", json!({ "categories": ["Themes", "random"] }), false, 123456, true),
        local("second-enabled-extension", json!({ "categories": ["Programming languages"] }), false, NOW, true),
        local("random-enabled-extension", json!({ "categories": ["random"] }), false, 345678, true),
        local("first-disabled-extension", json!({ "categories": ["themes"] }), false, 234567, false),
        local("second-disabled-extension", json!({ "categories": ["programming languages"], "__metadata": { "installedTimestamp": NOW - 50000, "updated": true } }), false, 0, false),
        local("my-theme", json!({ "categories": ["Themes"], "contributes": { "themes": ["my-theme"] } }), true, 222, true),
        local("my-lang", json!({ "categories": ["Programming Languages"], "contributes": { "grammars": [{ "language": "my-language" }] } }), true, 666666, true),
    ]
}

fn names(query: &str) -> Vec<String> {
    let extensions = fixture();
    let query = Query::parse(query);
    filter_local(&extensions, &query, SortBy::parse(&query.sort_by), NOW, None).iter().map(|extension| extension.name().to_owned()).collect()
}

#[test]
fn installed_query_results() {
    assert_eq!(names("@installed"), ["first-enabled-extension", "random-enabled-extension", "second-enabled-extension", "first-disabled-extension", "second-disabled-extension"]);
    assert_eq!(names("@installed first"), ["first-enabled-extension", "first-disabled-extension"]);
    assert_eq!(names("@disabled"), ["first-disabled-extension", "second-disabled-extension"]);
    assert_eq!(names("@enabled"), ["first-enabled-extension", "random-enabled-extension", "second-enabled-extension"]);
    assert_eq!(names("@builtin category:themes"), ["my-theme"]);
    assert_eq!(names("@builtin category:\"programming languages\""), ["my-lang"]);
    assert_eq!(names("@builtin"), ["my-lang", "my-theme"]);
    assert_eq!(names("@builtin my-theme"), ["my-theme"]);
}

#[test]
fn installed_query_with_category() {
    assert_eq!(names("@installed category:themes"), ["first-enabled-extension", "first-disabled-extension"]);
    assert_eq!(names("@installed category:\"themes\""), ["first-enabled-extension", "first-disabled-extension"]);
    assert_eq!(names("@installed category:\"programming languages\""), ["second-enabled-extension", "second-disabled-extension"]);
    assert_eq!(names("@installed category:themes category:random"), ["first-enabled-extension", "random-enabled-extension", "first-disabled-extension"]);
    assert_eq!(names("@enabled category:themes"), ["first-enabled-extension"]);
    assert_eq!(names("@enabled category:\"programming languages\""), ["second-enabled-extension"]);
    assert_eq!(names("@disabled category:themes"), ["first-disabled-extension"]);
    assert_eq!(names("@disabled category:\"programming languages\""), ["second-disabled-extension"]);
}

#[test]
fn local_query_with_sorting_order() {
    assert_eq!(names("@recentlyUpdated"), ["second-disabled-extension"]);
    assert_eq!(names("@installed @sort:updateDate"), ["second-enabled-extension", "second-disabled-extension", "random-enabled-extension", "first-disabled-extension", "first-enabled-extension"]);
}

#[test]
fn contribute_lists_extensions_with_the_feature() {
    assert_eq!(names("@contribute:themes"), ["my-theme"]);
    assert!(names("@contribute:unknown").is_empty());
}

#[test]
fn workspace_unsupported_lists_the_virtual_workspace_support_in_a_virtual_workspace() {
    let extensions = [
        local("git", json!({ "capabilities": { "virtualWorkspaces": false } }), true, 0, false),
        local("search", json!({ "capabilities": { "virtualWorkspaces": { "supported": "limited" } } }), false, 0, true),
        local("theme", json!({}), false, 0, true),
    ];
    let names = |query: &str, virtual_workspace: Option<&Value>| -> Vec<String> {
        let query = Query::parse(query);
        filter_local(&extensions, &query, None, NOW, virtual_workspace).iter().map(|extension| extension.name().to_owned()).collect()
    };
    let configured = json!({ "pub.theme": false });
    assert_eq!(names("@workspaceUnsupported", Some(&configured)), ["git", "search", "theme"]);
    assert_eq!(names("@workspaceUnsupported:virtual", Some(&configured)), ["git", "theme"]);
    assert_eq!(names("@workspaceUnsupported:virtualPartial", Some(&configured)), ["search"]);
    assert_eq!(names("@workspaceUnsupported:virtual gi", Some(&configured)), ["git"]);
    assert!(names("@workspaceUnsupported:untrusted", Some(&configured)).is_empty());
    assert!(names("@workspaceUnsupported", None).is_empty(), "not a virtual workspace");
}

#[test]
fn a_workspace_unsupported_query_turns_specific_per_view() {
    assert_eq!(to_specific_workspace_unsupported_query("", "virtual").as_deref(), Some("@workspaceUnsupported:virtual"));
    assert_eq!(to_specific_workspace_unsupported_query("@workspaceUnsupported git", "virtualPartial").as_deref(), Some("@workspaceUnsupported:virtualPartial git"));
    assert_eq!(to_specific_workspace_unsupported_query("@workspaceUnsupported:virtual", "virtual").as_deref(), Some("@workspaceUnsupported:virtual"));
    assert_eq!(to_specific_workspace_unsupported_query("@workspaceUnsupported:virtualPartial", "virtual"), None);
}

#[test]
fn a_store_filter_leaves_the_text_and_survives_a_sort_change() {
    let query = Query::parse("@store:\"My Gallery\" toml @sort:installs");
    assert_eq!((query.value.as_str(), query.store.as_str(), query.sort_by.as_str()), ("toml", "My Gallery", "installs"));
    assert_eq!(query.to_string(), "toml @store:\"My Gallery\" @sort:installs");
    assert_eq!(Query::parse("@STORE:mine yaml").store, "mine");
    assert_eq!(Query::parse(&store_filter("Open VSX")).store, "Open VSX");
}

/// The workbench reads `@store:` as the id an install records (`Workbench::parse_query`).
#[test]
fn an_installed_query_with_a_store_lists_the_extensions_installed_from_it() {
    let extensions = vec![
        local("toml", json!({ "store": "mine" }), false, 1, true),
        local("yaml", json!({ "store": "open-vsx" }), false, 2, true),
        local("vsix", json!({}), false, 3, true),
    ];
    let names = |text: &str| {
        let query = Query::parse(text);
        filter_local(&extensions, &query, None, NOW, None).iter().map(|extension| extension.name().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(names("@installed @store:mine"), ["toml"]);
    assert_eq!(names("@installed @store:Nowhere"), Vec::<String>::new());
    assert_eq!(names("@installed").len(), 3);
}

#[test]
fn store_pages_merge_in_turns_or_by_install_count() {
    let gallery = |id: &str, installs: f64| GalleryExtension { id: id.into(), install_count: installs, ..GalleryExtension::default() };
    let pages = || vec![vec![gallery("a.one", 5.), gallery("a.two", 50.)], vec![gallery("c.one", 20.)], vec![gallery("b.one", 20.), gallery("b.two", 1.)]];
    let ids = |merged: Vec<GalleryExtension>| merged.into_iter().map(|extension| extension.id).collect::<Vec<_>>();
    assert_eq!(ids(merge_store_pages(pages(), None)), ["a.one", "c.one", "b.one", "a.two", "b.two"]);
    assert_eq!(ids(merge_store_pages(pages(), Some(exthost::stores::SortBy::InstallCount))), ["a.two", "c.one", "b.one", "a.one", "b.two"]);
    assert_eq!(ids(merge_store_pages(pages(), Some(exthost::stores::SortBy::Title))), ["a.one", "a.two", "b.one", "b.two", "c.one"], "each store sorted its page by name");
    let one_store = vec![vec![gallery("b.one", 1.), gallery("a.one", 2.)]];
    assert_eq!(ids(merge_store_pages(one_store, Some(exthost::stores::SortBy::Title))), ["b.one", "a.one"], "one store's order is the store's");
}

#[test]
fn installed_order_sorts_multiple_language_packs_without_panicking() {
    let language_pack = |name: &str| local(name, json!({ "contributes": { "localizations": [{ "languageId": name }] } }), false, 0, false);
    let mut extensions = vec![
        local("disabled-extension", json!({}), false, 0, false),
        language_pack("lang-zh"),
        local("enabled-extension", json!({}), false, 0, true),
        language_pack("lang-de"),
        language_pack("lang-fr"),
    ];
    let query = Query::parse("@installed");
    let ordered: Vec<String> = filter_local(&extensions, &query, None, NOW, None).iter().map(|extension| extension.name().to_owned()).collect();
    assert_eq!(ordered, ["enabled-extension", "lang-de", "lang-fr", "lang-zh", "disabled-extension"]);

    // More than 20 entries in one group reaches driftsort's total-order check.
    extensions.extend((0..25).rev().map(|index| language_pack(&format!("pack-{index:02}"))));
    let ordered = filter_local(&extensions, &query, None, NOW, None);
    assert_eq!(ordered.last().map(|extension| extension.name()), Some("disabled-extension"));
    assert_eq!(ordered.len(), extensions.len());
}
