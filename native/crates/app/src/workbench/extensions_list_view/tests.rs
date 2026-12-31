use std::path::Path;

use exthost::scan::{ScannedExtension, scan_extension};
use gpui::TestAppContext;
use serde_json::json;

use crate::extension_enablement::EnablementState;
use crate::extensions_model::{Extension, ExtensionState};
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::menus::MenuAction;
use crate::theme::load_theme;
use crate::workbench::Workbench;

#[test]
fn only_a_stable_build_installs_the_release_version_first() {
    let install = |quality| {
        let _quality = crate::product::test_quality::set(quality);
        let button = super::install_dropdown("pub.ext".into(), true, Some("Open VSX"));
        assert_eq!(button.args, [json!("pub.ext"), json!(false), json!("Open VSX")], "the button and its dropdown install from the row's store");
        let [MenuAction::Command { id, title, .. }] = button.dropdown.as_slice() else { panic!("one dropdown command") };
        (button.label, button.command, id.clone(), title.clone())
    };
    assert_eq!(install(Some("stable")), ("Install".into(), "extensions.install", "extensions.installPreRelease".into(), "Install Pre-Release Version".into()));
    for quality in [Some("insider"), None] {
        assert_eq!(install(quality), ("Install Pre-Release".into(), "extensions.installPreRelease", "extensions.install".into(), "Install Release Version".into()));
    }
    assert_eq!(super::install_dropdown("pub.ext".into(), false, None).args[2], serde_json::Value::Null, "no store without one");
}

/// extensionsActions.ts `ManageExtensionAction.getActionGroups`: after enablement, auto update and uninstall come the
/// `MenuId.ExtensionContext` groups, the workbench's Copy and Settings items with an extension's `extension/context`
/// item read with the extension's keys.
#[gpui::test]
fn the_manage_menu_lists_the_extension_context_menu(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx));
    let contributor = ScannedExtension {
        id: "test.contributor".into(),
        location: app_root.clone(),
        description: json!({ "contributes": {
            "commands": [{ "command": "c.report", "title": "Report Extension" }, { "command": "c.other", "title": "Other Extension" }],
            "menus": { "extension/context": [
                { "command": "c.report", "group": "4_port", "when": "extension == test.configured && extensionStatus == installed" },
                { "command": "c.other", "group": "4_port", "when": "extension == test.other" }
            ] }
        } }).into(),
    };
    let configured = Extension {
        local: Some(ScannedExtension { id: "test.configured".into(), location: app_root.clone(), description: json!({ "contributes": { "configuration": {} } }).into() }),
        gallery: None,
        state: ExtensionState::Installed,
        enablement: EnablementState::EnabledGlobally,
        running: true,
        restart_required: false,
    };
    let builtin = Extension { local: Some(ScannedExtension { id: "vscode.emmet".into(), location: app_root.clone(), description: json!({ "isBuiltin": true }).into() }), ..configured.clone() };
    workbench.update(cx, |workbench, _| {
        workbench.menus.extend(crate::menus::extension_menus(&[contributor]));
        workbench.extensions_viewlet.installed = vec![configured.local.clone().unwrap(), builtin.local.clone().unwrap()];
    });
    let mut menu = |extension: &Extension| {
        let actions = workbench.update_in(cx, |workbench, window, _| workbench.manage_extension_actions(extension, false, window));
        actions.iter().map(|action| match action {
            MenuAction::Command { title, enabled: true, .. } => title.clone(),
            MenuAction::Command { title, enabled: false, .. } => format!("{title} (disabled)"),
            MenuAction::Separator => "---".into(),
            MenuAction::Submenu { title, .. } => title.clone(),
        }).collect::<Vec<_>>()
    };
    let enablement = ["Enable (disabled)", "Enable (Workspace) (disabled)", "---", "Disable", "Disable (Workspace) (disabled)", "---"];
    let context = ["---", "Copy", "Copy Extension ID", "---", "Settings", "Apply Extension to all Profiles"];
    assert_eq!(menu(&configured), [&enablement[..], &["Auto Update", "Auto Update (Publisher) (disabled)", "---", "Install Specific Version... (disabled)", "Uninstall"], &context[..], &["---", "Report Extension"]].concat());
    assert_eq!(menu(&builtin), [&enablement[..], &["Install Specific Version... (disabled)", "Uninstall (disabled)", "---", "Copy", "Copy Extension ID"]].concat());
    let language_pack = Extension { local: Some(ScannedExtension { id: "test.pack".into(), location: app_root.clone(), description: json!({ "contributes": { "localizations": [{ "languageId": "de" }] } }).into() }), ..configured.clone() };
    assert!(!menu(&language_pack).contains(&"Apply Extension to all Profiles".to_owned()), "a language pack is always application scoped");
    let scoped = Extension { local: Some(ScannedExtension { id: "test.scoped".into(), location: app_root.clone(), description: json!({ "isApplicationScoped": true }).into() }), ..configured.clone() };
    let actions = workbench.update_in(cx, |workbench, window, _| workbench.manage_extension_actions(&scoped, false, window));
    assert!(actions.iter().any(|action| matches!(action, MenuAction::Command { id, checked: true, .. } if id == "workbench.extensions.action.toggleApplyToAllProfiles")));
}

/// extensions.contribution.ts `SetColorThemeAction` and `SetFileIconThemeAction` items: shown for an installed
/// extension with themes of the kind, outside the extension editor, and picking from that extension's themes only.
#[gpui::test]
fn the_manage_menu_sets_a_theme_of_the_extension(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let extensions: Vec<ScannedExtension> = ["theme-defaults", "theme-monokai", "theme-seti"].iter().map(|name| scan_extension(&app_root.join("extensions").join(name), true).unwrap()).collect();
    let theme = load_theme(&extensions, "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), "/nonexistent/User/keybindings.json".into());
        workbench.color_themes = crate::theme::color_themes(&extensions).unwrap();
        workbench.extensions = extensions.clone();
        workbench.extensions_viewlet.installed = extensions.clone();
        workbench
    });
    let first_group = |id: &str, in_editor: bool, cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, _| {
            let extension = workbench.find_extension(id).unwrap();
            let actions = workbench.manage_extension_actions(&extension, in_editor, window);
            actions.into_iter().take_while(|action| !matches!(action, MenuAction::Separator)).map(|action| match action {
                MenuAction::Command { title, .. } => title,
                _ => String::new(),
            }).collect::<Vec<_>>()
        })
    };
    assert_eq!(first_group("vscode.theme-monokai", false, cx), ["Set Color Theme"]);
    assert_eq!(first_group("vscode.vscode-theme-seti", false, cx), ["Set File Icon Theme"]);
    assert_eq!(first_group("vscode.theme-monokai", true, cx), ["Enable", "Enable (Workspace)"], "the extension editor has no theme items");

    let picks = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| {
        let input = workbench.quick_inputs.current().expect("a visible quick input");
        (input.placeholder.clone().unwrap_or_default(), input.order.iter().map(|row| input.rows[*row].item.label.clone()).collect::<Vec<_>>())
    });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.extensions.action.setColorTheme", vec![json!("vscode.theme-monokai")], window, cx)));
    assert_eq!(picks(cx), ("Select Color Theme".to_string(), vec!["Monokai".to_string()]));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.theme.settings_id.clone()), "Monokai");
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.extensions.action.setFileIconTheme", vec![json!("vscode.vscode-theme-seti")], window, cx)));
    assert_eq!(picks(cx), ("Select File Icon Theme".to_string(), vec!["Seti (Visual Studio Code)".to_string()]));
}

/// extensions.contribution.ts: an uninstalled gallery extension offers Install (unsigned when its gallery entry has no
/// signature), Install Specific Version... and the Download VSIX items, and the Ignore Recommendation pair toggles the
/// profile's globally ignored recommendations.
#[gpui::test]
fn the_manage_menu_installs_a_version_and_toggles_an_ignored_recommendation(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx));
    let gallery = exthost::stores::GalleryExtension { id: "pub.ext".into(), uuid: "uuid-pub.ext".into(), is_signed: true, detail_link: "https://open-vsx.org/extension/pub/ext".into(), store: "open-vsx".into(), ..Default::default() };
    let extension = Extension { local: None, gallery: Some(gallery), state: ExtensionState::Uninstalled, enablement: EnablementState::EnabledGlobally, running: false, restart_required: false };
    let ids = |extension: &Extension, cx: &mut gpui::VisualTestContext| {
        let actions = workbench.update_in(cx, |workbench, window, _| workbench.manage_extension_actions(extension, false, window));
        actions.into_iter().filter_map(|action| match action {
            MenuAction::Command { id, .. } => Some(id.trim_start_matches("workbench.extensions.action.").to_owned()),
            _ => None,
        }).collect::<Vec<_>>()
    };
    assert_eq!(ids(&extension, cx), ["extensions.install", "install.anotherVersion", "copyExtension", "copyExtensionId", "copyLink", "download", "downloadSpecificVersion"]);
    let unsigned_gallery = exthost::stores::GalleryExtension { is_signed: false, ..extension.gallery.clone().unwrap() };
    let unsigned = Extension { gallery: Some(unsigned_gallery), ..extension.clone() };
    assert_eq!(ids(&unsigned, cx)[..2], ["installUnsigned", "install.anotherVersion"]);
    // extensionsCopyActions.ts 1.148: Copy Link shows when the extension has a url (`extensionHasGalleryLink`).
    let linkless = Extension { gallery: Some(exthost::stores::GalleryExtension { detail_link: String::new(), ..extension.gallery.clone().unwrap() }), ..extension.clone() };
    assert!(!ids(&linkless, cx).contains(&"copyLink".to_owned()));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.extensions.action.ignoreRecommendation", vec![json!("Pub.Ext")], window, cx)));
    let stored = workbench.read_with(cx, |workbench, _| workbench.profile_storage.lock().unwrap().get(crate::extension_recommendations::IGNORED_RECOMMENDATIONS_KEY).map(str::to_owned));
    assert_eq!(stored.as_deref(), Some(r#"["pub.ext"]"#));
    assert!(ids(&extension, cx).contains(&"undoIgnoredRecommendation".to_owned()));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.extensions.action.undoIgnoredRecommendation", vec![json!("pub.ext")], window, cx)));
    assert!(!ids(&extension, cx).contains(&"undoIgnoredRecommendation".to_owned()));

    let gallery = exthost::stores::GalleryExtension { id: "pub.ext".into(), uuid: "uuid-pub.ext".into(), has_pre_release_version: true, ..Default::default() };
    let switch = |pre_release: bool, cx: &mut gpui::VisualTestContext| {
        let local = ScannedExtension { id: "pub.ext".into(), location: app_root.clone(), description: json!({ "preRelease": pre_release }).into() };
        let installed = Extension { local: Some(local), gallery: Some(gallery.clone()), state: ExtensionState::Installed, ..extension.clone() };
        let actions = workbench.update_in(cx, |workbench, window, _| workbench.manage_extension_actions(&installed, false, window));
        actions.into_iter().filter_map(|action| match action {
            MenuAction::Command { title, .. } if title.starts_with("Switch") => Some(title),
            _ => None,
        }).collect::<Vec<_>>()
    };
    assert_eq!(switch(false, cx), ["Switch to Pre-Release Version"]);
    assert_eq!(switch(true, cx), ["Switch to Release Version"]);
}

/// extensionsWidgets.ts `ExtensionRuntimeStatusWidget`: an activated extension's row shows its code loading plus
/// activate call time.
#[gpui::test]
fn an_activated_extensions_row_shows_its_activation_time(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
        workbench
    });
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    let local = ScannedExtension { id: "test.timed".into(), location: app_root.clone(), description: json!({ "name": "timed", "displayName": "Timed" }).into() };
    workbench.update(cx, |workbench, _| workbench.extensions_viewlet.installed = vec![local]);
    crate::perf::extension_activated(&[json!({ "value": "test.timed" }), json!(30), json!(3), json!(5), json!({ "startup": false, "activationEvent": "*" })]);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.extensions.search", vec![json!("@installed")], window, cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("activation-time test.timed 33ms").is_some());
}

/// extensions.contribution.ts: with auto update off, Auto Update (Publisher) selects the publisher in
/// `extensions.autoUpdate`'s storage; in a folder workspace, Add to and Remove from Workspace Recommendations write the
/// folder's extensions.json (workspaceExtensionsConfig.ts `toggleRecommendation`).
#[gpui::test]
fn the_manage_menu_auto_updates_a_publisher_and_toggles_a_workspace_recommendation(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-workspace-recommendation-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let folder = config::workspace::Workspace::folder(dir.clone());
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), Some(folder.clone()));
    let settings = std::sync::Arc::new(std::sync::Mutex::new(settings));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(folder), Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    let local = ScannedExtension { id: "pub.ext".into(), location: app_root.clone(), description: json!({ "publisher": "Pub" }).into() };
    workbench.update(cx, |workbench, _| {
        workbench.extensions_viewlet.installed = vec![local];
        workbench.update_setting("extensions.autoUpdate", json!("off"));
    });
    let menu = |cx: &mut gpui::VisualTestContext| {
        let extension = workbench.read_with(cx, |workbench, _| workbench.find_extension("pub.ext").unwrap());
        let actions = workbench.update_in(cx, |workbench, window, _| workbench.manage_extension_actions(&extension, false, window));
        actions.into_iter().filter_map(|action| match action {
            MenuAction::Command { id, enabled: true, .. } => Some(id.trim_start_matches("workbench.extensions.action.").to_owned()),
            _ => None,
        }).collect::<Vec<_>>()
    };
    let run = |command: &str, cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(&format!("workbench.extensions.action.{command}"), vec![json!("pub.ext")], window, cx)));
        cx.run_until_parked();
    };
    assert!(menu(cx).contains(&"toggleAutoUpdatesForPublisher".to_owned()));
    run("toggleAutoUpdatesForPublisher", cx);
    let auto_updated = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.is_auto_update_enabled_for(&workbench.find_extension("pub.ext").unwrap()));
    assert!(auto_updated(cx));
    run("toggleAutoUpdatesForPublisher", cx);
    assert!(!auto_updated(cx));

    let recommendations = || serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(dir.join(".vscode/extensions.json")).unwrap()).unwrap()["recommendations"].clone();
    assert!(!menu(cx).contains(&"removeExtensionFromWorkspaceRecommendations".to_owned()));
    run("addExtensionToWorkspaceRecommendations", cx);
    assert_eq!(recommendations(), json!(["pub.ext"]));
    assert!(menu(cx).contains(&"removeExtensionFromWorkspaceRecommendations".to_owned()));
    assert!(!menu(cx).contains(&"addExtensionToWorkspaceRecommendations".to_owned()));
    run("removeExtensionFromWorkspaceRecommendations", cx);
    assert_eq!(recommendations(), json!([]));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// An unsigned extension asks for Install Anyway only in a store whose `verify` signs its repository.
#[test]
fn only_a_signing_store_offers_install_anyway() {
    let signing = exthost::stores::test_support::vscode_store("signing", "https://signing.example");
    let unverified = exthost::stores::Store { verify: exthost::stores::Verify::None, ..exthost::stores::test_support::vscode_store("unverified", "https://unverified.example") };
    let stores = exthost::stores::Stores::new(vec![signing, unverified], &crate::VERSION);
    let unsigned = |store: &str| exthost::stores::GalleryExtension { is_signed: false, store: store.into(), ..exthost::stores::GalleryExtension::default() };
    assert!(super::needs_install_anyway(&stores, &unsigned("signing")));
    assert!(!super::needs_install_anyway(&stores, &unsigned("unverified")));
}

#[gpui::test]
fn update_buttons_keep_the_extension_id_and_version(cx: &mut TestAppContext) {
    let _pack = crate::nls::test_pack::set(json!({
        "vs/workbench/contrib/extensions/browser/extensionsActions": {"update": "Aktualizuj", "update to": "Zainstaluj wersję {0}"}
    }));
    let root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx));
    let extension = Extension {
        local: Some(ScannedExtension { id: "test.pack".into(), location: root, description: json!({"version": "1.0.0"}).into() }),
        gallery: Some(exthost::stores::GalleryExtension { id: "test.pack".into(), version: "2.0.0".into(), ..Default::default() }),
        state: ExtensionState::Installed,
        enablement: EnablementState::EnabledGlobally,
        running: true,
        restart_required: false,
    };
    for (editor, expected) in [(false, "Aktualizuj"), (true, "Zainstaluj wersję 2.0.0")] {
        let buttons = workbench.read_with(cx, |workbench, _| workbench.extension_buttons(&extension, editor));
        assert_eq!(buttons[0].command, "extensions.update");
        assert_eq!(buttons[0].args, [json!("test.pack")]);
        assert_eq!(buttons[0].label, expected);
    }
}
