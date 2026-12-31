use std::path::Path;

use exthost::scan::scan_extension;
use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::json;

use super::{TemplateValue, default_title, template};
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::theme::load_theme;
use crate::workbench::Workbench;

fn apply(text: &str, pairs: &[(&'static str, &str)], separator: Option<&str>) -> String {
    template(text, |name| match name {
        "separator" => separator.map(|separator| TemplateValue::Separator(separator.to_owned())),
        _ => pairs.iter().find(|(pair, _)| *pair == name).map(|(_, value)| TemplateValue::Text(value.to_string())),
    })
}

// labels.test.ts `template`.
#[test]
fn template_fills_variables_and_keeps_a_separator_only_between_values() {
    assert_eq!(apply("Foo Bar", &[], None), "Foo Bar");
    assert_eq!(apply("Foo${}Bar", &[], None), "FooBar");
    assert_eq!(apply("$FooBar", &[], None), "");
    assert_eq!(apply("}FooBar", &[], None), "}FooBar");
    assert_eq!(apply("Foo ${one} Bar", &[("one", "value")], None), "Foo value Bar");
    assert_eq!(apply("Foo ${one} Bar ${two}", &[("one", "value"), ("two", "other value")], None), "Foo value Bar other value");

    assert_eq!(apply("Foo${separator}Bar", &[], None), "FooBar");
    assert_eq!(apply("Foo${separator}Bar", &[], Some(" - ")), "Foo - Bar");
    assert_eq!(apply("${separator}Foo${separator}Bar", &[("value", "something")], Some(" - ")), "Foo - Bar");
    assert_eq!(apply("${value} Foo${separator}Bar", &[("value", "something")], Some(" - ")), "something Foo - Bar");

    let mac = "${activeEditorShort}${separator}${rootName}";
    assert_eq!(apply(mac, &[("activeEditorShort", ""), ("rootName", "")], Some(" - ")), "");
    assert_eq!(apply(mac, &[("activeEditorShort", ""), ("rootName", "root")], Some(" - ")), "root");
    assert_eq!(apply(mac, &[("activeEditorShort", "markdown.txt"), ("rootName", "root")], Some(" - ")), "markdown.txt - root");

    let other = "${dirty}${activeEditorShort}${separator}${rootName}${separator}${appName}";
    let app = "Visual Studio Code";
    assert_eq!(apply(other, &[("dirty", ""), ("activeEditorShort", ""), ("rootName", ""), ("appName", "")], Some(" - ")), "");
    assert_eq!(apply(other, &[("dirty", ""), ("activeEditorShort", ""), ("rootName", ""), ("appName", app)], Some(" - ")), app);
    assert_eq!(apply(other, &[("dirty", ""), ("activeEditorShort", "Untitled-1"), ("rootName", ""), ("appName", app)], Some(" - ")), "Untitled-1 - Visual Studio Code");
    assert_eq!(apply(other, &[("dirty", ""), ("activeEditorShort", ""), ("rootName", "monaco"), ("appName", app)], Some(" - ")), "monaco - Visual Studio Code");
    assert_eq!(apply(other, &[("dirty", ""), ("activeEditorShort", "somefile.txt"), ("rootName", "monaco"), ("appName", app)], Some(" - ")), "somefile.txt - monaco - Visual Studio Code");
    assert_eq!(apply(other, &[("dirty", "* "), ("activeEditorShort", "somefile.txt"), ("rootName", "monaco"), ("appName", app)], Some(" - ")), "* somefile.txt - monaco - Visual Studio Code");

    let short = "${dirty}${activeEditorShort}${separator}${rootNameShort}${separator}${appName}";
    let values = [("dirty", ""), ("activeEditorShort", ""), ("rootName", "monaco (Workspace)"), ("rootNameShort", "monaco"), ("appName", app)];
    assert_eq!(apply(short, &values, Some(" - ")), "monaco - Visual Studio Code");
}

fn workbench<'a>(file: &Path, cx: &'a mut TestAppContext) -> (Entity<Workbench>, &'a mut VisualTestContext) {
    workbench_with(config::registry::Registry::with_extensions(&[]), file, cx)
}

fn workbench_with<'a>(registry: config::registry::Registry, file: &Path, cx: &'a mut TestAppContext) -> (Entity<Workbench>, &'a mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    // A fresh writable User folder, so the test can write the settings.
    let user = std::env::temp_dir().join(format!("code-gpui-window-title-user-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&user);
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(user.join("settings.json"), "{}").unwrap();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(registry, user, None)));
    cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.open_file(file.to_path_buf(), true, window, cx);
        workbench
    })
}

fn set(workbench: &Entity<Workbench>, cx: &mut VisualTestContext, key: &str, value: serde_json::Value) {
    workbench.update(cx, |workbench, _| {
        workbench.settings.lock().unwrap().update_value(key, Some(&value), config::service::Target::User, None, &[]).unwrap();
    });
}

#[gpui::test]
fn the_window_title_follows_window_title_and_its_separator(cx: &mut TestAppContext) {
    let file = std::env::temp_dir().join(format!("code-gpui-window-title-{}.txt", std::process::id()));
    std::fs::write(&file, "a").unwrap();
    let name = file.file_name().unwrap().to_string_lossy().into_owned();
    let (workbench, cx) = workbench(&file, cx);
    let title = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.window_title());

    assert_eq!(title(cx), default_title(&name), "the registered default: the file, no folder");

    // The title is read on every render, so a changed setting shows without reopening the window.
    set(&workbench, cx, "window.title", json!("MyTitle"));
    assert_eq!(title(cx), "MyTitle");

    set(&workbench, cx, "window.title", json!("${dirty}${activeEditorShort}${separator}${appName}"));
    set(&workbench, cx, "window.titleSeparator", json!(" | "));
    assert_eq!(title(cx), format!("{name} | KnoxCoder"));
    std::fs::remove_file(&file).unwrap();
}

/// windowTitle.ts `getCommandCenterLabel` and `isCustomTitleFormat`: a configured title or separator replaces the
/// workspace's name, "Search" when it is empty, with a sign for each line break.
#[gpui::test]
fn the_command_center_shows_a_configured_window_title(cx: &mut TestAppContext) {
    let file = std::env::temp_dir().join(format!("code-gpui-command-center-title-{}.txt", std::process::id()));
    std::fs::write(&file, "a").unwrap();
    let name = file.file_name().unwrap().to_string_lossy().into_owned();
    let (workbench, cx) = workbench(&file, cx);
    let label = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.command_center_label());

    assert_eq!(label(cx), "Search", "no workspace, nothing configured");
    set(&workbench, cx, "window.titleSeparator", json!(" | "));
    assert!(label(cx).contains(&name), "a separator alone is a custom format");
    set(&workbench, cx, "window.title", json!("MyTitle"));
    assert_eq!(label(cx), "MyTitle");
    set(&workbench, cx, "window.title", json!("a\r\nb\nc"));
    assert_eq!(label(cx), "a\u{23ce}b\u{23ce}c");
    set(&workbench, cx, "window.title", json!(""));
    assert_eq!(label(cx), "Search");
    std::fs::remove_file(&file).unwrap();
}

/// windowTitle.ts `isCustomTitleFormat`: an extension's `configurationDefaults` also makes the title custom.
#[gpui::test]
fn the_command_center_shows_a_title_an_extension_sets_as_the_default(cx: &mut TestAppContext) {
    let file = std::env::temp_dir().join(format!("code-gpui-title-default-{}.txt", std::process::id()));
    std::fs::write(&file, "a").unwrap();
    for (key, label) in [("window.title", "MyTitle"), ("window.titleSeparator", "Search")] {
        let extension = json!({ "contributes": { "configurationDefaults": { key: "MyTitle" } } });
        let (workbench, cx) = workbench_with(config::registry::Registry::with_extensions(&[("test.title", &extension)]), &file, cx);
        assert_eq!(workbench.read_with(cx, |workbench, _| workbench.command_center_label()), label, "{key}");
    }
    std::fs::remove_file(&file).unwrap();
}

/// EditorResourceAccessor `getOriginalUri`: a custom editor's title variables come from its file, not its webview panel.
#[gpui::test]
fn the_window_title_has_the_file_of_a_custom_editor(cx: &mut TestAppContext) {
    let file = std::env::temp_dir().join(format!("code-gpui-title-custom-{}.txt", std::process::id()));
    std::fs::write(&file, "a").unwrap();
    let (workbench, cx) = workbench(&file, cx);
    let long = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.window_title_variable("activeEditorLong"));
    let expected = long(cx);
    workbench.update(cx, |workbench, _| {
        let custom = crate::workbench::custom_editors::CustomEditor {
            resource: exthost::scan::file_uri(&file),
            resolved: true,
            backup_id: None,
            navigation: crate::workbench::custom_editors::Navigation::None,
            outline: None,
            diff: None,
        };
        workbench.add_custom_document_editor("test.preview", "Preview".into(), &json!({}), false, Some(custom), false);
    });
    assert_eq!(long(cx), expected);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.window_title_variable("activeEditorLanguageId")), None, "no code editor");
    std::fs::remove_file(&file).unwrap();
}

/// A workspace's settings.json reaches Wayland's `set_title`: a NUL panics there, and a request over 4096 bytes ends the
/// connection.
#[gpui::test]
fn the_window_title_has_no_nul_and_fits_a_wayland_request(cx: &mut TestAppContext) {
    let file = std::env::temp_dir().join(format!("code-gpui-window-title-limits-{}.txt", std::process::id()));
    std::fs::write(&file, "a").unwrap();
    let (workbench, cx) = workbench(&file, cx);
    let title = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.window_title());

    set(&workbench, cx, "window.title", json!("a\u{0}b\tc"));
    assert_eq!(title(cx), "a b c");
    set(&workbench, cx, "window.title", json!("\u{1f600}".repeat(5000)));
    assert_eq!(title(cx).len(), 4000);
    std::fs::remove_file(&file).unwrap();
}
