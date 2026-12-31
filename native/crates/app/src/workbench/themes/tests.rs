use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use config::registry::Registry;
use config::service::Settings;
use exthost::scan::scan_extension;
use gpui::TestAppContext;
use serde_json::{Value, json};

use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::theme::{color_themes, load_theme};
use crate::workbench::Workbench;

fn rows(workbench: &Workbench, _: &gpui::App) -> Vec<String> {
    let input = workbench.quick_inputs.current().expect("a visible quick input");
    let mut rows = Vec::new();
    for row in input.order.iter().map(|row| &input.rows[*row]) {
        let separator = row.separator.as_ref().map(|label| format!("--{label}--")).unwrap_or_default();
        let description = row.item.description.as_ref().map(|description| format!(" ({description})")).unwrap_or_default();
        rows.push(format!("{separator}{}{description}", row.item.label));
    }
    rows
}

#[gpui::test]
fn the_picker_previews_the_focused_theme_writes_the_accepted_one_and_escape_restores(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let mut extensions = Vec::new();
    for entry in std::fs::read_dir(app_root.join("extensions")).unwrap() {
        let path = entry.unwrap().path();
        if path.file_name().unwrap().to_string_lossy().starts_with("theme-") {
            extensions.push(scan_extension(&path, true).unwrap());
        }
    }
    extensions.push(scan_extension(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../extensions/builtin/knoxcoder-theme"), true).unwrap());
    let theme = load_theme(&extensions, "Dark").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (sender, messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(sender), cx);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), dir.join("User/keybindings.json"));
        workbench.color_themes = color_themes(&extensions).unwrap();
        workbench
    });
    cx.run_until_parked();
    let theme_id = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.theme.settings_id.clone());
    let sent = || messages.try_iter().filter(|message| !["$activateByEvent", "$initializeIsConnectionMetered"].contains(&message.method)).map(|message| (message.method, message.args)).collect::<Vec<(&str, Vec<Value>)>>();
    let user_settings = || std::fs::read_to_string(dir.join("User/settings.json")).ok();

    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k secondary-t"));
    assert_eq!(
        workbench.read_with(cx, rows),
        [
            "--light themes--Light (Default Light)",
            "Light (Visual Studio) (Visual Studio Light)",
            "Light 2026",
            "Light Modern",
            "Light+",
            "Quiet Light",
            "Solarized Light",
            "--dark themes--Dark (Default Dark)",
            "Abyss",
            "Dark (Visual Studio) (Visual Studio Dark)",
            "Dark 2026",
            "Dark Modern",
            "Dark+",
            "Kimbie Dark",
            "Monokai",
            "Monokai Dimmed",
            "Red",
            "Solarized Dark",
            "Tomorrow Night Blue",
            "--high contrast themes--Dark High Contrast (Default High Contrast)",
            "Light High Contrast (Default High Contrast Light)",
        ]
    );
    let (placeholder, active) = workbench.read_with(cx, |workbench, _| {
        let input = workbench.quick_inputs.current().unwrap();
        (input.placeholder.clone(), input.active_handles())
    });
    assert_eq!(placeholder.as_deref(), Some("Select Color Theme (detect system color mode disabled)"));
    assert_eq!(active, [7], "the current theme is focused");

    cx.simulate_keystrokes("down");
    cx.executor().advance_clock(Duration::from_millis(199));
    cx.run_until_parked();
    assert_eq!(theme_id(cx), "Dark", "the preview waits 200ms");
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    assert_eq!(theme_id(cx), "Abyss");
    assert_eq!(sent(), [("$onColorThemeChange", vec![json!("dark")]), ("$acceptSyntaxHighlightingThemeChanged", vec![])]);
    assert_eq!(user_settings(), None, "a preview writes nothing");

    cx.simulate_keystrokes("escape");
    assert_eq!(theme_id(cx), "Dark");
    assert_eq!(sent(), [("$onColorThemeChange", vec![json!("dark")]), ("$acceptSyntaxHighlightingThemeChanged", vec![])]);
    assert_eq!(user_settings(), None, "restoring the current theme writes nothing");

    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k secondary-t"));
    cx.simulate_input("quiet");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(theme_id(cx), "Quiet Light");
    assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().is_none()));
    let written: Value = serde_json::from_str(&user_settings().unwrap()).unwrap();
    assert_eq!(written, json!({ "workbench.colorTheme": "Quiet Light" }));
    let methods: Vec<&str> = sent().into_iter().map(|(method, _)| method).collect();
    assert_eq!(methods, ["$onColorThemeChange", "$acceptSyntaxHighlightingThemeChanged", "$acceptConfigurationChanged"]);

    // A translated description must still select the same settings id and remove the user value.
    let _pack = crate::nls::test_pack::set(json!({
        "vs/workbench/contrib/themes/browser/themes.contribution": {
            "themes.category.dark": "mørke temaer",
            "defaultDark": "Standard mørkt",
            "themes.selectTheme.default": "Velg fargetema"
        }
    }));
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k secondary-t"));
    assert!(workbench.read_with(cx, rows).iter().any(|row| row == "--mørke temaer--Dark (Standard mørkt)"));
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.quick_inputs.current().unwrap().placeholder.as_deref(), Some("Velg fargetema")));
    cx.simulate_input("dark");
    cx.simulate_keystrokes("enter");
    assert_eq!(theme_id(cx), "Dark");
    assert_eq!(serde_json::from_str::<Value>(&user_settings().unwrap()).unwrap(), json!({}));
}

/// themes.contribution.ts `SelectFileIconThemeCommandId`: None and the installed file icon themes, previews that
/// Escape undoes, and the accepted theme written to `workbench.iconTheme` (`null` for None).
#[gpui::test]
fn the_file_icon_theme_picker_previews_writes_and_restores(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let extensions: Vec<_> = ["theme-seti", "theme-defaults", "theme-modern-icons"].iter().map(|name| scan_extension(&app_root.join("extensions").join(name), true).unwrap()).collect();
    let theme = load_theme(&extensions, "Dark 2026").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-icon-themes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), dir.join("User/keybindings.json"));
        workbench.file_icons = crate::file_icons::FileIconTheme::load(&extensions, "vs-seti").ok();
        workbench.extensions = extensions.clone();
        workbench
    });
    cx.run_until_parked();
    let icon_theme = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.file_icons.as_ref().map(|theme| theme.id.clone()));
    let user_settings = || std::fs::read_to_string(dir.join("User/settings.json")).ok();
    let run = |cx: &mut gpui::VisualTestContext| workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.selectIconTheme", Vec::new(), window, cx)));

    run(cx);
    let rows = workbench.read_with(cx, rows);
    assert_eq!(rows[..2], ["--file icon themes--None (Disable File Icons)".to_string(), "Minimal (Visual Studio Code) (vs-minimal)".into()]);
    assert!(rows.contains(&"Seti (Visual Studio Code) (vs-seti)".to_string()), "{rows:?}");
    let active = workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().unwrap().active_handles());
    let seti = rows.iter().position(|row| row.starts_with("Seti")).unwrap() as i64;
    assert_eq!(active, [seti], "the current theme is focused");

    cx.simulate_keystrokes(&vec!["up"; seti as usize].join(" "));
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    assert_eq!(icon_theme(cx), None, "None previews without icons");
    cx.simulate_keystrokes("escape");
    assert_eq!(icon_theme(cx).as_deref(), Some("vs-seti"));
    assert_eq!(user_settings(), None);

    run(cx);
    cx.simulate_input("minimal");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(icon_theme(cx).as_deref(), Some("vs-minimal"), "a commented theme file loads");
    assert_eq!(serde_json::from_str::<Value>(&user_settings().unwrap()).unwrap(), json!({ "workbench.iconTheme": "vs-minimal" }));

    run(cx);
    cx.simulate_input("none");
    cx.simulate_keystrokes("enter");
    assert_eq!(icon_theme(cx), None);
    assert_eq!(serde_json::from_str::<Value>(&user_settings().unwrap()).unwrap(), json!({ "workbench.iconTheme": null }));
}

/// themes.contribution.ts `SelectProductIconThemeCommandId`: Default and the installed product icon themes; the
/// accepted theme is written to `workbench.productIconTheme` and draws its glyphs.
#[gpui::test]
fn the_product_icon_theme_picker_writes_the_accepted_theme(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let extensions = vec![scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap(), scan_extension(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/extensions/product-icons"), false).unwrap()];
    let theme = load_theme(&extensions, "Dark 2026").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-product-icon-themes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), dir.join("User/keybindings.json"));
        workbench.extensions = extensions.clone();
        workbench
    });
    cx.run_until_parked();
    let product_icons = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.product_icons.as_ref().map(|theme| theme.settings_id.clone()));
    let run = |cx: &mut gpui::VisualTestContext| workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.selectProductIconTheme", Vec::new(), window, cx)));

    run(cx);
    assert_eq!(workbench.read_with(cx, rows), ["--product icon themes--Default", "Fixture Icons (fixture-icons)"]);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(product_icons(cx).as_deref(), Some("fixture-icons"));
    let user_settings = std::fs::read_to_string(dir.join("User/settings.json")).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&user_settings).unwrap(), json!({ "workbench.productIconTheme": "fixture-icons" }));

    run(cx);
    cx.simulate_keystrokes("up enter");
    assert_eq!(product_icons(cx), None);
}

// themeConfiguration.ts `getColorThemeSettingId` and workbenchThemeService.ts `onDidChangeColorScheme`.
#[gpui::test]
fn the_host_color_scheme_picks_the_preferred_theme_setting(cx: &mut TestAppContext) {
    use super::{HostColorScheme, SettingTarget, color_theme_setting_id};
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let mut extensions = Vec::new();
    for name in ["theme-defaults", "theme-solarized-dark", "theme-solarized-light"] {
        extensions.push(scan_extension(&app_root.join("extensions").join(name), true).unwrap());
    }
    let dir = std::env::temp_dir().join(format!("code-gpui-host-scheme-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let user = r#"{ "window.autoDetectColorScheme": true, "workbench.preferredLightColorTheme": "Solarized Light", "workbench.preferredDarkColorTheme": "Solarized Dark" }"#;
    std::fs::write(dir.join("User/settings.json"), user).unwrap();
    let settings = Settings::load(Registry::with_extensions(&[]), dir.join("User"), None);
    let scheme = |dark, high_contrast| HostColorScheme { dark, high_contrast };
    assert_eq!(color_theme_setting_id(&settings, scheme(true, false)), "workbench.preferredDarkColorTheme");
    assert_eq!(color_theme_setting_id(&settings, scheme(false, false)), "workbench.preferredLightColorTheme");
    // window.autoDetectHighContrast is on by default and wins over the color scheme.
    assert_eq!(color_theme_setting_id(&settings, scheme(true, true)), "workbench.preferredHighContrastColorTheme");
    assert_eq!(color_theme_setting_id(&settings, scheme(false, true)), "workbench.preferredHighContrastLightColorTheme");

    let theme = load_theme(&extensions, "Dark Modern").unwrap();
    let settings = Arc::new(Mutex::new(settings));
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(sender), cx);
        workbench.color_themes = color_themes(&extensions).unwrap();
        workbench
    });
    workbench.update(cx, |workbench, cx| {
        workbench.host_colors = scheme(false, false);
        workbench.restore_color_theme(cx);
        assert_eq!(workbench.theme.settings_id, "Solarized Light");
        workbench.host_colors = scheme(true, false);
        workbench.restore_color_theme(cx);
        assert_eq!(workbench.theme.settings_id, "Solarized Dark");
        // A pick writes the setting the scheme reads.
        workbench.set_color_theme("Dark Modern", SettingTarget::Auto, cx);
    });
    let written: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("User/settings.json")).unwrap()).unwrap();
    assert_eq!(written["workbench.preferredDarkColorTheme"], "Dark Modern");
    assert_eq!(written.get("workbench.colorTheme"), None);
}

/// workbenchThemeService.ts of 2.x: settings that name a theme of VS Code's get KnoxCoder's own of that kind, also when
/// they change while the window is open.
#[gpui::test]
fn a_theme_of_vs_code_in_the_settings_becomes_dark_or_light(cx: &mut TestAppContext) {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let extensions = vec![scan_extension(&repo.join("extensions/builtin/knoxcoder-theme"), true).unwrap()];
    let dir = std::env::temp_dir().join(format!("knoxcoder-theme-names-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let load = |theme: &str| {
        std::fs::write(dir.join("User/settings.json"), json!({ "workbench.colorTheme": theme }).to_string()).unwrap();
        Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)
    };
    let settings = Arc::new(Mutex::new(load("Dark")));
    let theme = load_theme(&extensions, "Dark").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, Path::new(env!("VSCODE_SRC")).to_path_buf(), None, Languages::new(&[]), settings.clone(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.color_themes = color_themes(&extensions).unwrap();
        workbench
    });
    for (name, shown) in [("Quiet Light", "Light"), ("Monokai", "Dark"), ("Light Modern", "Light"), ("A Theme That Is Gone", "Light")] {
        *settings.lock().unwrap() = load(name);
        workbench.update(cx, |workbench, cx| workbench.restore_color_theme(cx));
        assert_eq!(workbench.read_with(cx, |workbench, _| workbench.theme.settings_id.clone()), shown, "{name}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Where the last frame drew: the bounds of every debug selector, then of every hitbox and icon sprite.
/// The test platform's text system draws no glyphs: text shows through the hitboxes of its rows and buttons.
fn drawn_layout(cx: &mut gpui::VisualTestContext) -> (Vec<String>, Vec<String>) {
    drawn_layout_above(cx, gpui::Pixels::MAX)
}

/// `drawn_layout` of what starts above `bottom`.
fn drawn_layout_above(cx: &mut gpui::VisualTestContext, bottom: gpui::Pixels) -> (Vec<String>, Vec<String>) {
    let scale = cx.update(|window, _| window.scale_factor());
    let mut selectors: Vec<String> = cx.all_debug_bounds().into_iter().filter(|(_, bounds)| bounds.origin.y < bottom).map(|(selector, bounds)| format!("{selector} {bounds:?}")).collect();
    selectors.sort();
    let mut boxes = cx.read_rendered_frame(|scene, hitboxes| {
        let mut boxes = Vec::new();
        for hitbox in hitboxes.iter().filter(|hitbox| hitbox.origin.y < bottom) {
            boxes.push(format!("hitbox y {} x {} {}x{}", hitbox.origin.y, hitbox.origin.x, hitbox.size.width, hitbox.size.height));
        }
        for bounds in scene.monochrome_sprites.iter().map(|sprite| sprite.bounds).chain(scene.polychrome_sprites.iter().map(|sprite| sprite.bounds)) {
            if bounds.origin.y.0 < f32::from(bottom) * scale {
                boxes.push(format!("icon y {} x {} {}x{} (device px)", bounds.origin.y.0, bounds.origin.x.0, bounds.size.width.0, bounds.size.height.0));
            }
        }
        boxes
    });
    boxes.sort();
    (selectors, boxes)
}

/// The entries of `a` not in `b`, as a multiset.
fn missing_from(a: &[String], b: &[String]) -> Vec<String> {
    let mut rest = b.to_vec();
    let mut missing = Vec::new();
    for entry in a {
        match rest.iter().position(|other| other == entry) {
            Some(index) => drop(rest.swap_remove(index)),
            None => missing.push(entry.clone()),
        }
    }
    missing
}

/// A window on a folder with two open files, the panel and a toast with two buttons, under Dark Modern, and the
/// temporary directory it reads.
fn laid_out_workbench(cx: &mut TestAppContext) -> (gpui::Entity<Workbench>, &mut gpui::VisualTestContext, std::path::PathBuf) {
    use crate::notifications::{Action, Notification, Run, Severity};
    use config::workspace::Workspace;
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let mut extensions = Vec::new();
    for entry in std::fs::read_dir(app_root.join("extensions")).unwrap() {
        let path = entry.unwrap().path();
        if path.file_name().unwrap().to_string_lossy().starts_with("theme-") {
            extensions.push(scan_extension(&path, true).unwrap());
        }
    }
    let dir = std::env::temp_dir().join(format!("code-gpui-theme-layout-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("folder")).unwrap();
    let files = [dir.join("folder/a.txt"), dir.join("folder/b.txt")];
    for file in &files {
        std::fs::write(file, "hello world\nsecond line").unwrap();
    }
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let theme = load_theme(&extensions, "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let workspace = Some(Workspace::folder(dir.join("folder")));
        let mut workbench = Workbench::new(theme, app_root.clone(), workspace, Languages::new(&[]), settings.clone(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.skip_dialogs = true;
        workbench.color_themes = color_themes(&extensions).unwrap();
        for file in &files {
            workbench.open_file(file.clone(), true, window, cx);
        }
        workbench
    });
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.execute_command("workbench.action.togglePanel", Vec::new(), window, cx));
        let action = |label: &str| Action { id: label.into(), label: label.into(), run: Run::Command(String::new(), Vec::new()) };
        let mut notification = Notification::new(Severity::Info, "message");
        notification.primary = vec![action("Yes"), action("No")];
        workbench.notify(notification);
    });
    cx.run_until_parked();
    (workbench, cx, dir)
}

/// What `after` draws elsewhere than `before`, empty when nothing moved.
fn moved(before: &(Vec<String>, Vec<String>), after: &(Vec<String>, Vec<String>)) -> String {
    let gone = [missing_from(&before.0, &after.0), missing_from(&before.1, &after.1)].concat();
    let new = [missing_from(&after.0, &before.0), missing_from(&after.1, &before.1)].concat();
    if gone.is_empty() && new.is_empty() {
        return String::new();
    }
    format!("\n  was {gone:?}\n  now {new:?}")
}

#[gpui::test]
fn status_bar_items_stay_in_place_when_the_window_loses_focus(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = laid_out_workbench(cx);
    workbench.update_in(cx, |workbench, window, cx| {
        window.activate_window();
        workbench.theme.set_customizations(&json!({
            "modernUI.shellBackground": "#0d1117",
            "modernUI.inactiveShellBackground": "#010409",
            "statusBar.background": "#0d1117"
        }), &Value::Null);
        cx.notify();
    });
    cx.run_until_parked();
    let positions = |workbench: &Workbench, _: &gpui::App| workbench.status_entry_bounds.borrow().iter().map(|(.., bounds)| bounds.origin.y).collect::<Vec<_>>();
    assert!(cx.update(|window, _| window.is_window_active()));
    let active = workbench.read_with(cx, positions);
    assert!(!active.is_empty());
    workbench.read_with(cx, |workbench, _| workbench.status_entry_bounds.borrow_mut().clear());
    cx.deactivate_window();
    cx.run_until_parked();
    assert!(!cx.update(|window, _| window.is_window_active()));
    assert_eq!(workbench.read_with(cx, positions), active);
    let _ = std::fs::remove_dir_all(dir);
}

// Upstream's parts keep their size and place across non-high-contrast themes: a border color a theme leaves
// undefined still lays out, or is drawn as an outline that takes no space (workbench/browser/media/part.css).
#[gpui::test]
fn switching_the_color_theme_moves_nothing(cx: &mut TestAppContext) {
    use super::SettingTarget;
    let (workbench, cx, dir) = laid_out_workbench(cx);
    let matches_shell = |workbench: &Workbench, _: &gpui::App| workbench.status_bar_matches_shell(workbench.color("statusBar.background"));
    let dark_modern_matches = workbench.read_with(cx, matches_shell);
    let dark_modern = drawn_layout(cx);
    assert!(dark_modern.1.len() > 50, "{:?}", dark_modern.1);
    let status_bar_top = workbench.update_in(cx, |workbench, window, _| window.viewport_size().height - gpui::px(workbench.status_bar_height()));
    let dark_modern_above_status_bar = drawn_layout_above(cx, status_bar_top);
    let themes = workbench.read_with(cx, |workbench, _| workbench.color_themes.iter().filter(|theme| !theme.kind.is_high_contrast()).map(|theme| theme.settings_id.clone()).collect::<Vec<_>>());
    let mut moves = Vec::new();
    for theme in themes.iter().chain(["Dark Modern".to_string()].iter()) {
        workbench.update(cx, |workbench, cx| workbench.set_color_theme(theme, SettingTarget::Preview, cx));
        cx.run_until_parked();
        // floatingPanels.css `.matches-shell-background` (#350004): a status bar of the shell's color centers its items in its band and the gap above it.
        let status_bar_moves = workbench.read_with(cx, matches_shell) != dark_modern_matches;
        let diff = match status_bar_moves {
            true => moved(&dark_modern_above_status_bar, &drawn_layout_above(cx, status_bar_top)),
            false => moved(&dark_modern, &drawn_layout(cx)),
        };
        if !diff.is_empty() {
            moves.push(format!("{theme}:{diff}"));
        }
    }
    assert!(moves.is_empty(), "{}", moves.join("\n"));
    // Windows cannot remove a folder while the live workbench holds a file in it.
    let _ = std::fs::remove_dir_all(dir);
}

// Third-party themes define borders no built-in one does. Upstream lays out only these when defined:
// window.activeBorder insets the grid (layout.ts), contrastBorder and contrastActiveBorder add high contrast borders.
#[gpui::test]
fn defining_a_border_color_moves_nothing(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = laid_out_workbench(cx);
    let undefined = drawn_layout(cx);
    let mut moves = Vec::new();
    for key in include_str!("../../webview/color_ids.txt").lines().filter(|id| id.to_lowercase().ends_with("border")) {
        if matches!(key, "contrastBorder" | "contrastActiveBorder" | "window.activeBorder" | "window.inactiveBorder") {
            continue;
        }
        let colors = Value::Object([(key.to_string(), json!("#ff00ff"))].into_iter().collect());
        workbench.update(cx, |workbench, cx| {
            workbench.theme.set_customizations(&colors, &Value::Null);
            cx.notify();
        });
        cx.run_until_parked();
        let diff = moved(&undefined, &drawn_layout(cx));
        if !diff.is_empty() {
            moves.push(format!("{key}:{diff}"));
        }
    }
    assert!(moves.is_empty(), "{}", moves.join("\n"));
    // Windows cannot remove a folder while the live workbench holds a file in it.
    let _ = std::fs::remove_dir_all(dir);
}

/// A Settings edit, the glass menu and the theme picker all call `customize_theme` inside the workbench's own
/// update; re-leasing its window there panicked ("cannot update rscode::workbench::Workbench while it is already
/// being updated"). The appearance follows in `render`, so customizing from inside an update touches no window.
#[gpui::test]
fn customizing_the_theme_inside_a_workbench_update_does_not_lease_it_twice(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let mut extensions = Vec::new();
    for entry in std::fs::read_dir(app_root.join("extensions")).unwrap() {
        let path = entry.unwrap().path();
        if path.file_name().unwrap().to_string_lossy().starts_with("theme-") {
            extensions.push(scan_extension(&path, true).unwrap());
        }
    }
    let theme = load_theme(&extensions, "Dark 2026").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-customize-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(sender), cx));
    cx.run_until_parked();
    workbench.update(cx, |workbench, cx| workbench.customize_theme(cx));
    cx.run_until_parked();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn localized_icon_theme_entries_keep_contributed_labels_and_settings_ids() {
    use crate::quick_input::Entry;

    let _pack = crate::nls::test_pack::set(json!({
        "vs/workbench/contrib/themes/browser/themes.contribution": {
            "fileIconThemeCategory": "filikoner",
            "noIconThemeLabel": "Ingen",
            "noIconThemeDesc": "Deaktiver filikoner",
            "manage extension": "Administrer utvidelse",
            "defaultProductIconThemeLabel": "Standard"
        }
    }));
    let (entries, picks) = super::file_icon_theme_entries(&[crate::file_icons::FileIconThemeEntry { id: "Default".into(), label: "None".into(), description: None }]);
    assert_eq!(picks, ["", "Default"]);
    assert!(matches!(&entries[0], Entry::Separator(Some(label)) if label == "filikoner"));
    assert!(matches!(&entries[1], Entry::Item(item) if item.label == "Ingen" && item.description.as_deref() == Some("Deaktiver filikoner")));
    let Entry::Item(theme) = &entries[2] else { panic!("expected contributed theme") };
    assert_eq!(theme.label, "None");
    assert_eq!(theme.description.as_deref(), Some("Default"));
    assert_eq!(theme.buttons[0].tooltip.as_deref(), Some("Administrer utvidelse"));
    assert_eq!(theme.buttons[0].codicon.as_deref(), Some("gear"));

    let (entries, picks) = super::product_icon_theme_entries(&[]);
    assert_eq!(picks, [crate::product_icons::DEFAULT_PRODUCT_ICON_THEME]);
    assert!(matches!(&entries[1], Entry::Item(item) if item.label == "Standard"));
}

/// colorExtensionPoint.ts: installing an extension that contributes `contributes.colors` updates the active theme's
/// extension colors immediately without changing `settings_id` or restarting.
#[gpui::test]
fn set_running_extensions_reloads_contributed_theme_colors(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let defaults = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(std::slice::from_ref(&defaults), "Dark 2026").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-ext-colors-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let ext_dir = dir.join("gitlens");
    std::fs::create_dir_all(&ext_dir).unwrap();
    std::fs::write(
        ext_dir.join("package.json"),
        serde_json::to_string(&json!({
            "name": "gitlens",
            "publisher": "eamodio",
            "version": "1.0.0",
            "engines": { "vscode": "*" },
            "contributes": {
                "colors": [{
                    "id": "gitlens.trailingLineForegroundColor",
                    "description": "Foreground color of the trailing line blame annotation",
                    "defaults": {
                        "dark": "#99999959",
                        "light": "#99999959",
                        "highContrast": "#99999999"
                    }
                }]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let gitlens = scan_extension(&ext_dir, false).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.color_themes = color_themes(std::slice::from_ref(&defaults)).unwrap();
        workbench
    });
    cx.run_until_parked();

    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.theme.settings_id, "Dark 2026");
        assert_eq!(workbench.theme.color("gitlens.trailingLineForegroundColor"), None);
    });

    workbench.update(cx, |workbench, cx| {
        workbench.set_running_extensions(vec![defaults.clone(), gitlens], cx);
    });
    cx.run_until_parked();

    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.theme.settings_id, "Dark 2026");
        let color = workbench.theme.color("gitlens.trailingLineForegroundColor").expect("contributed color resolves immediately");
        assert!((color.r - (0x99 as f32 / 255.)).abs() < 0.01, "{color:?}");
        assert!((color.g - (0x99 as f32 / 255.)).abs() < 0.01, "{color:?}");
        assert!((color.b - (0x99 as f32 / 255.)).abs() < 0.01, "{color:?}");
        assert!((color.a - (0x59 as f32 / 255.)).abs() < 0.02, "{color:?}");
    });

    workbench.update(cx, |workbench, cx| {
        workbench.set_running_extensions(vec![defaults], cx);
    });
    cx.run_until_parked();

    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.theme.color("gitlens.trailingLineForegroundColor"), None);
    });
    let _ = std::fs::remove_dir_all(dir);
}


/// A KWin for `kwin_sync` that runs no tools: the kwinrc `Effect-blur/BlurStrength` key (`None` while unset), whether
/// the blur effect answers, whether the key write lands, whether the reconfiguration answers, whether KWin can be
/// read, and the durable record the sync keeps in the profile storage.
struct FakeKwin {
    key: std::cell::Cell<Option<i64>>,
    available: bool,
    writable: bool,
    reconfigures: bool,
    unreadable: bool,
    durable_save: bool,
    durable_clear: bool,
    /// How many saves the storage still accepts (`None`: as many as `durable_save` allows): a bounded count fails
    /// the saves after it, so one retarget can save its record and have the pruned save refused.
    allowed_saves: std::cell::Cell<Option<u32>>,
    /// A strength Plasma commits while the sync reads the storage, between its check and its write.
    plasma_change: std::cell::Cell<Option<i64>>,
    /// A successor process's record, written in the instant before this sync's `clear_original`.
    successor: std::cell::Cell<Option<(Option<i64>, Vec<i64>)>>,
    writes: std::cell::RefCell<Vec<Option<i64>>>,
    record: std::cell::RefCell<Option<Option<i64>>>,
    targets: std::cell::RefCell<Vec<i64>>,
    ops: std::cell::RefCell<Vec<&'static str>>,
}

impl FakeKwin {
    fn new(key: Option<i64>) -> Self {
        FakeKwin { key: std::cell::Cell::new(key), available: true, writable: true, reconfigures: true, unreadable: false, durable_save: true, durable_clear: true, allowed_saves: Default::default(), plasma_change: Default::default(), successor: Default::default(), writes: Default::default(), record: Default::default(), targets: Default::default(), ops: Default::default() }
    }

    fn record(&self) -> Option<Option<i64>> {
        self.record.borrow().clone()
    }

    /// The record the fake's storage holds, encoded as the real one stores it.
    fn stored_record(&self) -> Option<String> {
        let record = *self.record.borrow();
        let targets = self.targets.borrow().clone();
        (record.is_some() || !targets.is_empty()).then(|| super::encode_record(record.flatten(), &targets))
    }
}

impl super::KwinBlurIo for FakeKwin {
    fn available(&self) -> bool {
        self.available
    }

    fn read(&self) -> Result<Option<i64>, ()> {
        if self.unreadable { Err(()) } else { Ok(self.key.get()) }
    }

    fn write(&self, strength: Option<i64>) -> bool {
        self.ops.borrow_mut().push("write");
        self.writes.borrow_mut().push(strength);
        if !self.writable {
            return false;
        }
        self.key.set(strength);
        self.reconfigures
    }

    fn save_original(&self, original: Option<i64>, targets: &[i64]) -> bool {
        self.ops.borrow_mut().push("save");
        if !self.durable_save {
            return false;
        }
        if let Some(allowed) = self.allowed_saves.get() {
            if allowed == 0 {
                return false;
            }
            self.allowed_saves.set(Some(allowed - 1));
        }
        *self.record.borrow_mut() = Some(original);
        *self.targets.borrow_mut() = targets.to_vec();
        true
    }

    fn saved_record(&self) -> Result<Option<(String, Vec<i64>)>, ()> {
        // What System Settings wrote to kwinrc while the sync read the storage, before its write.
        if let Some(strength) = self.plasma_change.take() {
            self.key.set(Some(strength));
        }
        Ok(self.stored_record().map(|record| (record, self.targets.borrow().clone())))
    }

    fn clear_original(&self, record: Option<&str>) -> bool {
        self.ops.borrow_mut().push("clear");
        if !self.durable_clear {
            return false;
        }
        if let Some((original, targets)) = self.successor.take() {
            *self.record.borrow_mut() = Some(original);
            *self.targets.borrow_mut() = targets;
        }
        // Only the row this sync read is cleared: a successor's record written meanwhile stays.
        if let Some(record) = record {
            if self.stored_record().as_deref() == Some(record) {
                *self.record.borrow_mut() = None;
                self.targets.borrow_mut().clear();
            }
        }
        true
    }
}

/// `window.glass.blur` overrides a desktop setting: the first override puts KWin's own strength on record before the
/// key changes, retargeting keeps it, and ending the override writes it back and clears the record once KWin reads
/// it back.
#[test]
fn kwin_sync_records_the_desktops_strength_before_an_override_and_puts_it_back_after() {
    use super::{KwinOutcome, kwin_sync};
    let io = FakeKwin::new(Some(8));
    let started = kwin_sync(None, Some(4), &io);
    assert_eq!(started, KwinOutcome { available: true, in_force: Some(4), original: Some(Some(8)), reconciled: true });
    assert_eq!(io.record(), Some(Some(8)), "KWin's own strength is on record before the key changes");
    assert_eq!(&io.ops.borrow()[..2], ["save", "write"], "the record is made before the key is written");
    let retargeted = kwin_sync(started.original, Some(6), &io);
    assert_eq!(retargeted, KwinOutcome { available: true, in_force: Some(6), original: Some(Some(8)), reconciled: true });
    assert_eq!(io.record(), Some(Some(8)));
    let ended = kwin_sync(retargeted.original, None, &io);
    assert_eq!(ended, KwinOutcome { available: true, in_force: Some(8), original: None, reconciled: true });
    assert_eq!(io.key.get(), Some(8));
    assert_eq!(io.record(), None, "the record is cleared once KWin has the desktop's value back");
    assert_eq!(*io.writes.borrow(), [Some(4), Some(6), Some(8)]);
    // With the override gone, a sync holds no record and writes nothing.
    assert_eq!(kwin_sync(None, None, &io), KwinOutcome { available: true, in_force: Some(8), original: None, reconciled: true });
    assert_eq!(io.writes.borrow().len(), 3);
}

/// A kwinrc with no `Effect-blur/BlurStrength` key runs KWin's default (15 on KWin 6.8): the sync reports that as the
/// strength in force, records the absent key (`None`) and deletes the key again when the override ends.
#[test]
fn kwin_sync_restores_an_absent_key_by_deleting_it_and_reports_kwins_default() {
    use super::{KWIN_BLUR_DEFAULT, KwinOutcome, kwin_sync};
    let io = FakeKwin::new(None);
    assert_eq!(kwin_sync(None, None, &io), KwinOutcome { available: true, in_force: Some(KWIN_BLUR_DEFAULT), original: None, reconciled: true });
    assert!(io.writes.borrow().is_empty(), "no override, nothing written");
    let started = kwin_sync(None, Some(5), &io);
    assert_eq!(started, KwinOutcome { available: true, in_force: Some(5), original: Some(None), reconciled: true });
    assert_eq!(io.record(), Some(None), "the record says the kwinrc key was unset");
    let ended = kwin_sync(started.original, None, &io);
    assert_eq!(ended, KwinOutcome { available: true, in_force: Some(KWIN_BLUR_DEFAULT), original: None, reconciled: true });
    assert_eq!(io.key.get(), None);
    assert_eq!(io.record(), None);
    assert_eq!(*io.writes.borrow(), [Some(5), None]);
}

/// A desktop without KWin's blur effect (another OS, another compositor, or the effect switched off) has nothing to
/// adjust: the sync reports no strength, writes nothing, and a value saved before stays on record.
#[test]
fn kwin_sync_touches_nothing_without_the_blur_effect() {
    use super::{KwinOutcome, kwin_sync};
    let mut io = FakeKwin::new(Some(8));
    io.available = false;
    assert_eq!(kwin_sync(Some(Some(8)), Some(4), &io), KwinOutcome { available: false, in_force: None, original: Some(Some(8)), reconciled: false });
    assert!(io.writes.borrow().is_empty());
}

/// A write KWin did not take is no reconciliation: the report is pending, the record holds (it was made before the
/// write), and the disk value is not claimed as confirmed.
#[test]
fn kwin_sync_reports_a_failed_write_as_pending() {
    use super::{KwinOutcome, kwin_sync};
    let mut io = FakeKwin::new(Some(8));
    io.writable = false;
    assert_eq!(kwin_sync(None, Some(4), &io), KwinOutcome { available: true, in_force: None, original: Some(Some(8)), reconciled: false });
    assert_eq!(io.record(), Some(Some(8)), "the record was made before the write attempt");
    assert_eq!(*io.writes.borrow(), [Some(4)]);
}

/// A key write whose reconfiguration failed is no reconciliation: the record stays, the request stays pending, and
/// the next sync reconfigures again even though kwinrc already holds the value.
#[test]
fn kwin_sync_keeps_the_restore_pending_until_kwin_reconfigures() {
    use super::{KwinOutcome, kwin_sync};
    let mut io = FakeKwin::new(Some(8));
    let started = kwin_sync(None, Some(4), &io);
    assert_eq!(started.reconciled, true);
    io.reconfigures = false;
    let failed = kwin_sync(started.original, None, &io);
    assert_eq!(failed, KwinOutcome { available: true, in_force: None, original: Some(Some(8)), reconciled: false });
    assert_eq!(io.key.get(), Some(8), "kwinrc already holds the desktop's value");
    assert_eq!(io.record(), Some(Some(8)), "the record stays until KWin reconfigures");
    io.reconfigures = true;
    let retried = kwin_sync(failed.original, None, &io);
    assert_eq!(retried, KwinOutcome { available: true, in_force: Some(8), original: None, reconciled: true });
    assert_eq!(io.record(), None);
    assert_eq!(*io.writes.borrow(), [Some(4), Some(8), Some(8)], "the retry writes and reconfigures again although kwinrc already matches");
}

/// A strength written to kwinrc whose reconfiguration KWin did not answer is no confirmed strength: `complete`
/// hides the blur controls instead of exposing the disk-only value.
#[test]
fn a_disk_only_strength_is_not_exposed_as_confirmed() {
    use super::{KwinDesktop, KwinOutcome, kwin_sync};
    let mut io = FakeKwin::new(Some(8));
    io.reconfigures = false;
    let outcome = kwin_sync(None, Some(4), &io);
    assert_eq!(outcome, KwinOutcome { available: true, in_force: None, original: Some(Some(8)), reconciled: false });
    let storage = std::sync::Arc::new(Mutex::new(storage::Storage::in_memory()));
    let mut desktop = KwinDesktop::default();
    desktop.available = Some(true);
    desktop.in_force = Some(8);
    let (_, _) = desktop.complete(0, Some(outcome), storage);
    assert!(!desktop.adjustable(), "the blur controls hide the unconfirmed strength");
    assert_eq!(desktop.strength(), super::KWIN_BLUR_DEFAULT);
}

/// A read that failed is not an absent key: the sync stops (no write, no record change), so an unreadable KWin
/// never loses the desktop's own strength.
#[test]
fn kwin_sync_stops_on_a_failed_read_and_keeps_the_saved_value() {
    use super::{KwinOutcome, kwin_sync};
    let mut io = FakeKwin::new(Some(8));
    io.unreadable = true;
    assert_eq!(kwin_sync(None, Some(4), &io), KwinOutcome { available: true, in_force: None, original: None, reconciled: false });
    assert!(io.writes.borrow().is_empty(), "nothing is written when KWin cannot be read");
    assert_eq!(io.record(), None, "no record is made from an unknown strength");
    io.unreadable = false;
    let started = kwin_sync(None, Some(4), &io);
    assert_eq!(started.original, Some(Some(8)));
    io.unreadable = true;
    let failed_read = kwin_sync(started.original, None, &io);
    assert_eq!(failed_read, KwinOutcome { available: true, in_force: None, original: Some(Some(8)), reconciled: false });
    assert_eq!(io.record(), Some(Some(8)), "the record stays when the read-back fails");
    io.unreadable = false;
    assert_eq!(kwin_sync(failed_read.original, None, &io), KwinOutcome { available: true, in_force: Some(8), original: None, reconciled: true });
}

/// A record the storage did not durably keep (in-memory fallback, a write only queued) is no record: the override is
/// not written to KWin without one, and the capture stays uncommitted, so a withdrawal after the user changed the
/// desktop's own strength writes nothing instead of restoring the stale capture.
#[test]
fn kwin_sync_refuses_the_override_when_the_record_is_not_durable() {
    use super::{KwinOutcome, kwin_sync};
    let mut io = FakeKwin::new(Some(8));
    io.durable_save = false;
    assert_eq!(kwin_sync(None, Some(4), &io), KwinOutcome { available: true, in_force: None, original: None, reconciled: false });
    assert!(io.writes.borrow().is_empty(), "no override without a durable record");
    assert_eq!(io.key.get(), Some(8));
    assert_eq!(io.record(), None, "and nothing on record");
    // The user changes KWin's strength in Plasma, then withdraws the request that never took effect.
    io.key.set(Some(10));
    assert_eq!(kwin_sync(None, None, &io), KwinOutcome { available: true, in_force: Some(10), original: None, reconciled: true });
    assert!(io.writes.borrow().is_empty(), "the uncommitted capture is never written back over the user's later value");
    // A retry once the storage keeps the record captures what KWin holds now.
    io.durable_save = true;
    assert_eq!(kwin_sync(None, Some(4), &io), KwinOutcome { available: true, in_force: Some(4), original: Some(Some(10)), reconciled: true });
}

/// A record the storage refuses to clear keeps the request pending: KWin has the desktop's value back, but the
/// record stays on file until the storage drops it.
#[test]
fn kwin_sync_keeps_the_record_when_the_storage_refuses_to_clear_it() {
    use super::{KwinOutcome, kwin_sync};
    let mut io = FakeKwin::new(Some(8));
    let started = kwin_sync(None, Some(4), &io);
    io.durable_clear = false;
    let stuck = kwin_sync(started.original, None, &io);
    assert_eq!(stuck, KwinOutcome { available: true, in_force: Some(8), original: Some(Some(8)), reconciled: false });
    assert_eq!(io.record(), Some(Some(8)));
    io.durable_clear = true;
    let retried = kwin_sync(stuck.original, None, &io);
    assert_eq!(retried, KwinOutcome { available: true, in_force: Some(8), original: None, reconciled: true });
    assert_eq!(io.record(), None);
}

/// A new override after a restore whose record clear failed is recorded again before KWin is written: the storage's
/// queued delete cannot later replay over the record and leave the renewed override with no baseline.
#[test]
fn kwin_sync_records_the_original_again_when_an_override_is_renewed() {
    use super::{KwinOutcome, kwin_sync};
    let mut io = FakeKwin::new(Some(8));
    let started = kwin_sync(None, Some(4), &io);
    io.durable_clear = false;
    let stuck = kwin_sync(started.original, None, &io);
    assert_eq!(stuck.original, Some(Some(8)), "the restore could not clear the record");
    io.durable_clear = true;
    io.ops.borrow_mut().clear();
    let renewed = kwin_sync(stuck.original, Some(6), &io);
    assert_eq!(renewed, KwinOutcome { available: true, in_force: Some(6), original: Some(Some(8)), reconciled: true });
    assert_eq!(&io.ops.borrow()[..2], ["save", "write"], "the record is written again before the renewed override");
    assert_eq!(io.record(), Some(Some(8)));
    assert_eq!(io.key.get(), Some(6));
}

/// A record that outlived a completed restore is stale: a strength the user chose in Plasma afterwards is not
/// overwritten by writing the recorded original back, only the record is cleared.
#[test]
fn kwin_sync_clears_a_stale_record_instead_of_overwriting_a_later_plasma_strength() {
    use super::{KwinOutcome, kwin_sync};
    let mut io = FakeKwin::new(Some(8));
    let started = kwin_sync(None, Some(4), &io);
    io.durable_clear = false;
    let stuck = kwin_sync(started.original, None, &io);
    assert_eq!(stuck.original, Some(Some(8)), "the restore could not clear the record");
    io.key.set(Some(10));
    io.durable_clear = true;
    let cleared = kwin_sync(stuck.original, None, &io);
    assert_eq!(cleared, KwinOutcome { available: true, in_force: Some(10), original: None, reconciled: true });
    assert_eq!(io.key.get(), Some(10), "the stale record does not overwrite the user's later strength");
    assert_eq!(*io.writes.borrow(), [Some(4), Some(8)], "no write after the user picked 10");
}

/// KConfig has no compare-and-swap: a strength chosen in System Settings after the sync's check and before its
/// write is read again right before the write and taken as the later choice, never overwritten by the original.
#[test]
fn kwin_sync_reads_kwin_again_before_writing_the_original_back() {
    use super::{KwinOutcome, kwin_sync};
    let io = FakeKwin::new(Some(8));
    let started = kwin_sync(None, Some(4), &io);
    assert_eq!(started.original, Some(Some(8)));
    assert_eq!(io.key.get(), Some(4));
    // Plasma commits 12 in System Settings while the withdrawal reads the storage, between its check and its write.
    io.plasma_change.set(Some(12));
    let ended = kwin_sync(started.original, None, &io);
    assert_eq!(*io.writes.borrow(), [Some(4)], "the saved 8 is not written over the strength Plasma chose");
    assert_eq!(io.key.get(), Some(12));
    assert_eq!(ended, KwinOutcome { available: true, in_force: Some(12), original: None, reconciled: true });
    assert_eq!(io.record(), None, "the stale record is cleared");
}

/// A stale-record cleanup clears the record this sync read: a successor process's newer record written meanwhile
/// stays on file as its override's baseline.
#[test]
fn kwin_sync_leaves_a_successors_record_when_clearing_a_stale_one() {
    use super::{KwinOutcome, kwin_sync};
    let io = FakeKwin::new(Some(8));
    let started = kwin_sync(None, Some(4), &io);
    assert_eq!(io.record(), Some(Some(8)));
    // The user picks 10 in Plasma and another process records its own override before this sync's clear.
    io.key.set(Some(10));
    io.successor.set(Some((Some(10), vec![5])));
    let cleared = kwin_sync(started.original, None, &io);
    assert_eq!(cleared, KwinOutcome { available: true, in_force: Some(10), original: None, reconciled: true });
    assert_eq!(io.record(), Some(Some(10)), "the successor's record is the one on file");
    assert_eq!(*io.targets.borrow(), [5], "with the target the successor wrote");
}

/// A retarget whose save the storage refused keeps the record (and target) of the override already in force, so a
/// withdrawal still restores the desktop's original instead of a target that never reached KWin.
#[test]
fn kwin_sync_keeps_the_previous_record_when_a_retarget_save_is_refused() {
    use super::{KwinOutcome, kwin_sync};
    let mut io = FakeKwin::new(Some(8));
    let started = kwin_sync(None, Some(4), &io);
    io.durable_save = false;
    io.ops.borrow_mut().clear();
    let failed = kwin_sync(started.original, Some(6), &io);
    assert_eq!(failed, KwinOutcome { available: true, in_force: None, original: Some(Some(8)), reconciled: false });
    assert_eq!(io.record(), Some(Some(8)), "the record of the override in force stays");
    assert_eq!(*io.targets.borrow(), [4], "with the target it was made for");
    assert_eq!(io.key.get(), Some(4), "KWin keeps the old override");
    assert_eq!(&io.ops.borrow()[..], ["save"], "a refused retarget does not clear the applied override's record");
}

/// A retarget whose KWin write never lands leaves the previous override in force: the record keeps the strength KWin
/// holds next to the pending target, so a withdrawal (or a restart after a crash between the save and the write)
/// restores the desktop's own value instead of leaving the previous override behind.
#[test]
fn kwin_sync_keeps_the_previous_override_recoverable_until_the_retarget_lands() {
    use super::{KwinOutcome, kwin_sync};
    let mut io = FakeKwin::new(Some(8));
    let started = kwin_sync(None, Some(4), &io);
    assert_eq!(started.original, Some(Some(8)));
    io.writable = false;
    let failed = kwin_sync(started.original, Some(6), &io);
    assert_eq!(failed, KwinOutcome { available: true, in_force: None, original: Some(Some(8)), reconciled: false });
    assert_eq!(io.key.get(), Some(4), "the write failed, KWin keeps the previous override");
    assert_eq!(*io.targets.borrow(), [4, 6], "the record keeps the strength KWin holds and the pending target");
    io.writable = true;
    let ended = kwin_sync(failed.original, None, &io);
    assert_eq!(ended, KwinOutcome { available: true, in_force: Some(8), original: None, reconciled: true });
    assert_eq!(io.key.get(), Some(8), "the desktop's own strength is restored from the previous target");
    assert_eq!(io.record(), None);
    // A crash between saving the pending target and writing KWin leaves the same record on file.
    let crashed = FakeKwin::new(Some(4));
    *crashed.targets.borrow_mut() = vec![4, 6];
    assert_eq!(kwin_sync(Some(Some(8)), None, &crashed), KwinOutcome { available: true, in_force: Some(8), original: None, reconciled: true });
    assert_eq!(crashed.key.get(), Some(8), "either recorded target is restored from");
}

/// Once KWin confirmed the retarget, the previous target can no longer be in force: the record keeps the confirmed
/// target alone, so a later strength picked in Plasma that happens to equal the old target is left alone.
#[test]
fn a_confirmed_retarget_drops_the_previous_target_from_the_record() {
    use super::{KwinOutcome, kwin_sync};
    let io = FakeKwin::new(Some(8));
    let started = kwin_sync(None, Some(4), &io);
    let retargeted = kwin_sync(started.original, Some(6), &io);
    assert_eq!(retargeted, KwinOutcome { available: true, in_force: Some(6), original: Some(Some(8)), reconciled: true });
    assert_eq!(*io.targets.borrow(), [6], "the confirmed target is recorded alone");
    io.key.set(Some(4));
    let cleared = kwin_sync(retargeted.original, None, &io);
    assert_eq!(cleared, KwinOutcome { available: true, in_force: Some(4), original: None, reconciled: true });
    assert_eq!(io.key.get(), Some(4), "a later Plasma strength equal to the old target is left alone");
    assert_eq!(*io.writes.borrow(), [Some(4), Some(6)], "no write after the user picked 4");
}

/// A retarget whose reconfiguration keeps failing retries with the same target on record: the record holds distinct
/// targets only, so it never grows past the two `decode_record` reads and stays decodable on every attempt.
#[test]
fn repeated_reconfiguration_failures_keep_a_decodable_record() {
    use super::{KwinOutcome, decode_record, encode_record, kwin_sync};
    let mut io = FakeKwin::new(Some(8));
    let started = kwin_sync(None, Some(4), &io);
    io.reconfigures = false;
    let mut failed = started;
    for attempt in 1..=4 {
        failed = kwin_sync(failed.original, Some(4), &io);
        assert_eq!(failed, KwinOutcome { available: true, in_force: None, original: Some(Some(8)), reconciled: false }, "attempt {attempt}");
        assert_eq!(*io.targets.borrow(), [4], "the same target is recorded once on attempt {attempt}");
        let encoded = encode_record(Some(8), &io.targets.borrow());
        assert_eq!(decode_record(&encoded), Some((Some(8), vec![4])), "the record the attempt saved decodes on attempt {attempt}");
    }
    io.reconfigures = true;
    let recovered = kwin_sync(failed.original, Some(4), &io);
    assert_eq!(recovered, KwinOutcome { available: true, in_force: Some(4), original: Some(Some(8)), reconciled: true });
    assert_eq!(*io.targets.borrow(), [4]);
}

/// A confirmed retarget whose pruned single-target record the storage refuses is not reconciled: both targets stay
/// on record for recovery and the next sync saves the pruned record again.
#[test]
fn a_confirmed_retarget_keeps_the_old_target_until_the_pruned_record_is_saved() {
    use super::{KwinOutcome, kwin_sync};
    let io = FakeKwin::new(Some(8));
    let started = kwin_sync(None, Some(4), &io);
    assert_eq!(*io.targets.borrow(), [4]);
    // The retarget's own save lands; the prune after KWin confirms 6 is refused.
    io.allowed_saves.set(Some(1));
    let retargeted = kwin_sync(started.original, Some(6), &io);
    assert_eq!(retargeted, KwinOutcome { available: true, in_force: Some(6), original: Some(Some(8)), reconciled: false });
    assert_eq!(io.key.get(), Some(6), "KWin holds the new target");
    assert_eq!(*io.targets.borrow(), [4, 6], "the two-target record stays for recovery");
    io.allowed_saves.set(None);
    let retried = kwin_sync(retargeted.original, Some(6), &io);
    assert_eq!(retried, KwinOutcome { available: true, in_force: Some(6), original: Some(Some(8)), reconciled: true });
    assert_eq!(*io.targets.borrow(), [6], "the confirmed target is recorded alone on the retry");
}

/// A KWin whose `Effect-blur/BlurStrength` key is simulated but whose record lives in a real storage file, so a
/// locked database exercises `save_original`'s rollback exactly as KWin runs it.
struct FileKwin {
    key: std::cell::Cell<Option<i64>>,
    storage: Arc<Mutex<storage::Storage>>,
    writes: std::cell::RefCell<Vec<Option<i64>>>,
}

impl FileKwin {
    fn new(key: Option<i64>, storage: Arc<Mutex<storage::Storage>>) -> Self {
        FileKwin { key: std::cell::Cell::new(key), storage, writes: Default::default() }
    }

    fn backend(&self) -> super::KwinBackend {
        super::KwinBackend { storage: self.storage.clone() }
    }
}

impl super::KwinBlurIo for FileKwin {
    fn available(&self) -> bool {
        true
    }

    fn read(&self) -> Result<Option<i64>, ()> {
        Ok(self.key.get())
    }

    fn write(&self, strength: Option<i64>) -> bool {
        self.writes.borrow_mut().push(strength);
        self.key.set(strength);
        true
    }

    fn save_original(&self, original: Option<i64>, targets: &[i64]) -> bool {
        self.backend().save_original(original, targets)
    }

    fn saved_record(&self) -> Result<Option<(String, Vec<i64>)>, ()> {
        self.backend().saved_record()
    }

    fn clear_original(&self, record: Option<&str>) -> bool {
        self.backend().clear_original(record)
    }
}

/// A first capture whose save the database lock refused is cancelled with it: the queued write cannot replay later
/// and restore a strength the override never replaced. A refused retarget keeps the record of the override already
/// in force. Both run against a locked storage file, as the worker does.
#[test]
fn a_refused_capture_leaves_no_queued_record_and_a_refused_retarget_keeps_the_old_override() {
    use super::{KwinBlurIo, KwinOutcome, kwin_sync, read_record};
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-locked-capture-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("storage.db");
    let storage = Arc::new(Mutex::new(storage::Storage::open(&path)));
    let blocker = rusqlite::Connection::open(&path).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let io = FileKwin::new(Some(8), storage.clone());
    let refused = kwin_sync(None, Some(4), &io);
    assert_eq!(refused, KwinOutcome { available: true, in_force: None, original: None, reconciled: false });
    assert!(io.writes.borrow().is_empty(), "no override without a durable record");
    io.key.set(Some(10));
    blocker.execute_batch("COMMIT").unwrap();
    drop(blocker);
    assert!(storage.lock().unwrap().set_durable("flush", "ok".into()), "a later write flushes the queued storage effects");
    assert_eq!(read_record(&storage), Ok(None), "the refused first capture left no record to replay");
    let withdrawn = kwin_sync(refused.original, None, &io);
    assert_eq!(withdrawn, KwinOutcome { available: true, in_force: Some(10), original: None, reconciled: true });
    assert_eq!(io.key.get(), Some(10), "the user's later strength is untouched");

    let dir = std::env::temp_dir().join(format!("code-gpui-themes-locked-retarget-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("storage.db");
    let storage = Arc::new(Mutex::new(storage::Storage::open(&path)));
    let io = FileKwin::new(Some(8), storage.clone());
    let started = kwin_sync(None, Some(4), &io);
    assert_eq!(started.original, Some(Some(8)));
    let blocker = rusqlite::Connection::open(&path).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let refused = kwin_sync(started.original, Some(6), &io);
    assert_eq!(refused, KwinOutcome { available: true, in_force: None, original: Some(Some(8)), reconciled: false });
    blocker.execute_batch("COMMIT").unwrap();
    drop(blocker);
    assert!(storage.lock().unwrap().set_durable("flush", "ok".into()));
    assert_eq!(read_record(&storage), Ok(Some(Some(8))), "the record of the override in force survives the refused retarget");
    assert_eq!(io.backend().saved_record(), Ok(Some(("8:4".to_string(), vec![4]))), "with the target it was made for, not the refused 6");
    let ended = kwin_sync(refused.original, None, &io);
    assert_eq!(ended, KwinOutcome { available: true, in_force: Some(8), original: None, reconciled: true });
    assert_eq!(io.key.get(), Some(8));
    let _ = std::fs::remove_dir_all(dir);
}

/// A database lock that outlasts a retarget and the rollback of its refused save keeps the record of the override
/// in force: two refused attempts while the lock stays held leave KWin's baseline on file, not a queued delete, and
/// the override still restores once the lock clears.
#[test]
fn a_retarget_refused_twice_keeps_the_record_until_the_lock_clears() {
    use super::{KwinBlurIo, KwinOutcome, kwin_sync, read_record};
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-locked-retwice-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("storage.db");
    let storage = Arc::new(Mutex::new(storage::Storage::open(&path)));
    let io = FileKwin::new(Some(8), storage.clone());
    let started = kwin_sync(None, Some(4), &io);
    assert_eq!(started.original, Some(Some(8)));
    let blocker = rusqlite::Connection::open(&path).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    for attempt in 1..=2 {
        let refused = kwin_sync(started.original, Some(6), &io);
        assert_eq!(refused, KwinOutcome { available: true, in_force: None, original: Some(Some(8)), reconciled: false }, "attempt {attempt}");
        assert_eq!(io.key.get(), Some(4), "KWin keeps the applied override");
    }
    blocker.execute_batch("COMMIT").unwrap();
    drop(blocker);
    assert!(storage.lock().unwrap().set_durable("flush", "ok".into()), "a later write flushes the queued storage effects");
    assert_eq!(read_record(&storage), Ok(Some(Some(8))), "the record of the override in force survives the repeated refusals");
    assert_eq!(io.backend().saved_record(), Ok(Some(("8:4".to_string(), vec![4]))), "with the target it was made for");
    let ended = kwin_sync(started.original, None, &io);
    assert_eq!(ended, KwinOutcome { available: true, in_force: Some(8), original: None, reconciled: true });
    assert_eq!(io.key.get(), Some(8));
    let _ = std::fs::remove_dir_all(dir);
}

/// The blur controls (`show_glass_menu`, `glass.moreBlur`/`glass.lessBlur` through `execute_command`) exist only
/// while KWin's blur effect answered — with a confirmed strength, KWin's default is no base to step from; and when
/// it has answered, the strength they show is the confirmed read-back.
#[test]
fn kwin_blur_controls_answer_only_with_an_answering_blur_effect() {
    use super::KwinDesktop;
    let mut desktop = KwinDesktop::default();
    assert!(!desktop.adjustable());
    assert_eq!(desktop.strength(), super::KWIN_BLUR_DEFAULT);
    desktop.available = Some(false);
    assert!(!desktop.adjustable());
    desktop.available = Some(true);
    assert!(!desktop.adjustable(), "no confirmed strength: the controls stay hidden");
    desktop.in_force = Some(6);
    assert!(desktop.adjustable());
    assert_eq!(desktop.strength(), 6);
}

/// A queued sync rechecks the desktop before its snapshot: no work once KWin confirmed the request, none when the
/// retries (`KWIN_BLUR_ATTEMPTS`) are spent, and otherwise the saved value, the request and the storage that takes
/// the record.
#[test]
fn kwin_desktop_snapshot_stops_when_reconciled_or_out_of_attempts() {
    use super::{KWIN_BLUR_ATTEMPTS, KwinDesktop};
    let mut desktop = KwinDesktop::default();
    assert!(desktop.snapshot().is_none(), "no application storage, nothing to sync against");
    let storage = std::sync::Arc::new(Mutex::new(storage::Storage::in_memory()));
    desktop.application_storage = Some(storage.clone());
    let (original, want, record_storage, generation) = desktop.snapshot().expect("a pending sync");
    assert_eq!((original, want, generation), (None, None, 0));
    assert!(std::sync::Arc::ptr_eq(&record_storage, &storage), "the application storage takes the record");
    desktop.reconciled = true;
    assert!(desktop.snapshot().is_none(), "KWin confirmed the request: nothing to do");
    desktop.reconciled = false;
    desktop.attempts = KWIN_BLUR_ATTEMPTS;
    assert!(desktop.snapshot().is_none(), "the retries are spent: nothing to do");
    desktop.attempts = KWIN_BLUR_ATTEMPTS - 1;
    assert!(desktop.snapshot().is_some());
}

/// A workspace's own theme or shell colour draws glass, but it does not take over KWin's blur: only the user's
/// settings do. A workspace customization of any other colour changes nothing — not the glass, and not the user's
/// request.
#[test]
fn a_workspaces_theme_or_shell_colour_does_not_take_the_desktop_blur() {
    use super::{HostColorScheme, glass_from_workspace};
    use config::workspace::Workspace;
    let host = HostColorScheme { dark: true, high_contrast: false };
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-workspace-glass-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::create_dir_all(dir.join("folder/.vscode")).unwrap();
    let load = || Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(Workspace::folder(dir.join("folder"))));
    let registry = Registry::with_extensions(&[]);
    let user = Settings::load(registry.clone(), dir.join("User"), None);
    assert!(!glass_from_workspace(&user, host, "Dark Modern"));
    // Before the workspace sets anything, it decides nothing.
    assert!(!glass_from_workspace(&load(), host, "Dark Modern"));
    let workspace_settings = dir.join("folder/.vscode/settings.json");
    std::fs::write(&workspace_settings, r##"{ "workbench.colorCustomizations": { "editor.background": "#101010B0" } }"##).unwrap();
    assert!(!glass_from_workspace(&load(), host, "Dark Modern"), "an unrelated colour customization is not the workspace asking for glass");
    std::fs::write(&workspace_settings, r##"{ "workbench.colorCustomizations": { "modernUI.shellBackground": null } }"##).unwrap();
    assert!(glass_from_workspace(&load(), host, "Dark Modern"), "a shell entry the theme merger ignores (null) is workspace glass: it masks the user's own shell colour");
    std::fs::write(&workspace_settings, r##"{ "workbench.colorCustomizations": { "[Dark Modern]": { "modernUI.shellBackground": null } } }"##).unwrap();
    assert!(glass_from_workspace(&load(), host, "Dark Modern"), "nor is an ignored shell entry in the rendered theme's block neutral: it masks the user's colour too");
    std::fs::write(&workspace_settings, r#"{ "workbench.colorCustomizations": null }"#).unwrap();
    assert!(glass_from_workspace(&load(), host, "Dark Modern"), "a non-object value replaces the user's whole customizations and their shell colour with them");
    std::fs::write(&workspace_settings, r##"{ "workbench.colorCustomizations": { "[Dark Modern]": null } }"##).unwrap();
    assert!(glass_from_workspace(&load(), host, "Dark Modern"), "a null block replaces the user's matching block, its shell colour included");
    std::fs::write(&workspace_settings, r##"{ "workbench.colorCustomizations": { "modernUI.shellBackground": "#0E1116A6" } }"##).unwrap();
    assert!(glass_from_workspace(&load(), host, "Dark Modern"), "a workspace's own shell colour asks for glass");
    // A theme-scoped block counts only for the theme it names (multi-id and wildcard scopes as in theme customization).
    std::fs::write(&workspace_settings, r##"{ "workbench.colorCustomizations": { "[Dark 2026]": { "modernUI.shellBackground": "#0E1116A6" } } }"##).unwrap();
    assert!(glass_from_workspace(&load(), host, "Dark 2026"), "a matching theme-scoped block asks for glass");
    assert!(!glass_from_workspace(&load(), host, "Dark Modern"), "a block for another theme does not touch this theme's glass");
    std::fs::write(&workspace_settings, r##"{ "workbench.colorCustomizations": { "[Other][Dark Modern]": { "modernUI.shellBackground": "#0E1116A6" } } }"##).unwrap();
    assert!(glass_from_workspace(&load(), host, "Dark Modern"), "a multi-id block matches any of its ids");
    std::fs::write(&workspace_settings, r##"{ "workbench.colorCustomizations": { "[Dark *]": { "modernUI.shellBackground": "#0E1116A6" } } }"##).unwrap();
    assert!(glass_from_workspace(&load(), host, "Dark 2026"), "a wildcard block matches the theme");
    std::fs::write(&workspace_settings, r#"{ "workbench.colorTheme": "Dark Modern" }"#).unwrap();
    assert!(glass_from_workspace(&load(), host, "Dark Modern"), "a workspace's own theme decides the look");
    let _ = std::fs::remove_dir_all(dir);
}

/// A workspace shell entry that masks the user's opaque shell colour in the merged customizations (a value the
/// theme merger ignores, like `null`) leaves the theme's translucent shell painting; it is workspace glass, so it
/// does not activate the user's positive KWin blur request on a window the user's own colours kept opaque.
#[test]
fn a_workspace_shell_entry_masking_the_users_colour_does_not_take_the_desktop_blur() {
    use super::{HostColorScheme, glass_from_workspace};
    use config::workspace::Workspace;
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let extensions = vec![scan_extension(&repo.join("port/fixtures/extensions/liquid-glass"), true).unwrap()];
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(repo.join("port/fixtures/extensions/liquid-glass/package.json")).unwrap()).unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-masked-shell-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::create_dir_all(dir.join("folder/.vscode")).unwrap();
    std::fs::write(dir.join("User/settings.json"), r##"{ "workbench.colorCustomizations": { "modernUI.shellBackground": "#0E1116FF" } }"##).unwrap();
    std::fs::write(dir.join("folder/.vscode/settings.json"), r##"{ "workbench.colorCustomizations": { "modernUI.shellBackground": null } }"##).unwrap();
    let settings = Settings::load(Registry::with_extensions(&[("rscode.liquid-glass", &manifest)]), dir.join("User"), Some(Workspace::folder(dir.join("folder"))));
    let mut theme = load_theme(&extensions, "Liquid Glass").unwrap();
    let colors = settings.get_value(Some("workbench.colorCustomizations"), &Default::default()).unwrap_or_default();
    theme.set_customizations(&colors, &json!({}));
    assert!(theme.glass(), "the workspace value masks the user's opaque shell, leaving the theme's translucent one");
    let host = HostColorScheme { dark: true, high_contrast: false };
    assert!(glass_from_workspace(&settings, host, &theme.settings_id), "the masking entry is workspace glass, so the user's blur request stays off");
    let _ = std::fs::remove_dir_all(dir);
}

/// The theme setting the host scheme selects is the only workspace theme value that counts: with auto-detection on
/// a workspace's inactive preferred theme or a workspace `workbench.colorTheme` does not pick the rendered theme and
/// must not withdraw the user's blur request; with auto-detection off `workbench.colorTheme` does.
#[test]
fn the_theme_setting_the_host_scheme_selects_is_the_only_workspace_theme_that_counts() {
    use super::{HostColorScheme, glass_from_workspace};
    use config::workspace::Workspace;
    let directory = |name: &str| {
        let dir = std::env::temp_dir().join(format!("code-gpui-themes-workspace-scheme-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("User")).unwrap();
        std::fs::create_dir_all(dir.join("folder/.vscode")).unwrap();
        dir
    };
    let dark = HostColorScheme { dark: true, high_contrast: false };
    let load = |dir: &std::path::Path| Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(Workspace::folder(dir.join("folder"))));
    let workspace_settings = |dir: &std::path::Path, contents: &str| std::fs::write(dir.join("folder/.vscode/settings.json"), contents).unwrap();
    let dir = directory("auto");
    std::fs::write(dir.join("User/settings.json"), r#"{ "window.autoDetectColorScheme": true }"#).unwrap();
    workspace_settings(&dir, r#"{ "workbench.preferredDarkColorTheme": "Dark 2026" }"#);
    assert!(glass_from_workspace(&load(&dir), dark, "Dark 2026"), "the dark preferred setting is the selector on a dark host");
    assert!(!glass_from_workspace(&load(&dir), HostColorScheme { dark: false, high_contrast: false }, "Dark 2026"), "an inactive preferred setting does not suppress the user's request");
    workspace_settings(&dir, r#"{ "workbench.colorTheme": "Dark 2026" }"#);
    assert!(!glass_from_workspace(&load(&dir), dark, "Dark 2026"), "colorTheme does not select the theme while auto-detection is on");
    let _ = std::fs::remove_dir_all(dir);
    let dir = directory("plain");
    workspace_settings(&dir, r#"{ "workbench.colorTheme": "Dark 2026" }"#);
    assert!(glass_from_workspace(&load(&dir), dark, "Dark 2026"), "without auto-detection colorTheme is the selector");
    let _ = std::fs::remove_dir_all(dir);
}

/// A workspace that turns on the theme auto-detection toggle chooses the selector too: the user's preferred glass
/// theme then renders in that workspace without the user choosing glass for it, so it is workspace glass.
#[test]
fn a_workspace_auto_detection_toggle_does_not_take_the_desktop_blur() {
    use super::{HostColorScheme, glass_from_workspace};
    use config::workspace::Workspace;
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-workspace-detect-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::create_dir_all(dir.join("folder/.vscode")).unwrap();
    std::fs::write(dir.join("User/settings.json"), r#"{ "workbench.preferredDarkColorTheme": "Liquid Glass" }"#).unwrap();
    let load = || Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(Workspace::folder(dir.join("folder"))));
    let dark = HostColorScheme { dark: true, high_contrast: false };
    let settings = dir.join("folder/.vscode/settings.json");
    std::fs::write(&settings, r#"{ "window.autoDetectColorScheme": true }"#).unwrap();
    assert!(glass_from_workspace(&load(), dark, "Liquid Glass"), "a workspace enabling auto-detection picks the preferred glass theme");
    // `window.autoDetectHighContrast` is application-scoped: a workspace cannot set it, so it is no such path.
    std::fs::write(&settings, r#"{ "window.autoDetectHighContrast": true }"#).unwrap();
    assert!(!glass_from_workspace(&load(), dark, "Liquid Glass"), "a workspace cannot select the high-contrast themes");
    let _ = std::fs::remove_dir_all(dir);
}

/// A finished sync confirms only the request of its own generation: when the user withdrew or retargeted while the
/// write was in flight, the old outcome leaves the new request pending and reruns, keeping the saved original.
#[test]
fn a_finished_sync_only_confirms_the_request_it_processed() {
    use super::{KwinDesktop, KwinOutcome};
    let storage = std::sync::Arc::new(Mutex::new(storage::Storage::in_memory()));
    let mut desktop = KwinDesktop::default();
    desktop.application_storage = Some(storage.clone());
    desktop.requested = Some(Some(4));
    desktop.generation = 1;
    let (original, want, record_storage, generation) = desktop.snapshot().expect("a pending sync");
    assert_eq!((original, want), (None, Some(4)));
    desktop.busy = true;
    // The request changes while the write is in flight: the last requester withdrew.
    desktop.requested = Some(None);
    desktop.generation += 1;
    let outcome = KwinOutcome { available: true, in_force: Some(4), original: Some(Some(8)), reconciled: true };
    let (retry, rerun) = desktop.complete(generation, Some(outcome), record_storage);
    assert!(retry.is_none());
    assert!(rerun, "the new request runs next");
    assert!(!desktop.reconciled, "the old outcome does not confirm the new request");
    assert_eq!(desktop.original, Some(Some(8)), "the saved original is kept");
    let (original, want, _, next_generation) = desktop.snapshot().expect("the withdrawal stays pending");
    assert_eq!((original, want), (Some(Some(8)), None));
    assert_ne!(next_generation, generation);
    let (retry, rerun) = desktop.complete(next_generation, Some(KwinOutcome { available: true, in_force: Some(8), original: None, reconciled: true }), storage);
    assert!(retry.is_none() && !rerun);
    assert!(desktop.reconciled);
    assert!(desktop.settled());
}

/// A sync left unconfirmed clears the strength KWin confirmed before: the blur controls hide rather than stepping
/// from a strength KWin may no longer hold.
#[test]
fn an_unconfirmed_sync_clears_the_strength_in_force() {
    use super::{KwinDesktop, KwinOutcome};
    let storage = std::sync::Arc::new(Mutex::new(storage::Storage::in_memory()));
    let mut desktop = KwinDesktop::default();
    desktop.available = Some(true);
    desktop.in_force = Some(4);
    assert!(desktop.adjustable());
    let (retry, rerun) = desktop.complete(0, Some(KwinOutcome { available: true, in_force: None, original: Some(Some(8)), reconciled: false }), storage);
    assert!(retry.is_some() && !rerun);
    assert_eq!(desktop.in_force, None, "the unconfirmed sync leaves no strength to step from");
    assert!(!desktop.adjustable());
}

/// A sync that could not reach KWin's blur effect while an override's recovery record is held does not spend
/// `KWIN_BLUR_ATTEMPTS`: it waits `KWIN_BLUR_RECHECK` and probes again, so a restore stranded by the effect being
/// switched off runs once the effect answers again. A desktop with no record to restore still gives up after the
/// bounded attempts.
#[test]
fn a_restore_waiting_for_the_blur_effect_rechecks_until_the_effect_returns() {
    use super::{KWIN_BLUR_ATTEMPTS, KWIN_BLUR_RECHECK, KwinDesktop, KwinOutcome};
    let storage = std::sync::Arc::new(Mutex::new(storage::Storage::in_memory()));
    let mut desktop = KwinDesktop::default();
    desktop.application_storage = Some(storage.clone());
    desktop.requested = Some(None);
    let (_, _, record_storage, generation) = desktop.snapshot().expect("the restore is pending");
    let (retry, rerun) = desktop.complete(generation, Some(KwinOutcome { available: false, in_force: None, original: Some(Some(8)), reconciled: false }), record_storage);
    assert_eq!(retry, Some(KWIN_BLUR_RECHECK));
    assert!(!rerun);
    assert_eq!(desktop.attempts, 0, "the absent effect does not spend the bounded retries");
    assert!(!desktop.settled());
    assert_eq!(desktop.original, Some(Some(8)), "the record is retained while the effect is off");
    // The effect answers on the next recheck: the restore reconciles and the desktop settles.
    let (_, _, record_storage, generation) = desktop.snapshot().expect("the recheck runs");
    let (retry, _) = desktop.complete(generation, Some(KwinOutcome { available: true, in_force: Some(8), original: None, reconciled: true }), record_storage);
    assert!(retry.is_none());
    assert_eq!(desktop.attempts, 0);
    assert!(desktop.settled());
    // No record to restore: an absent effect is retried the bounded number of times and then left alone.
    let mut desktop = KwinDesktop::default();
    desktop.application_storage = Some(storage);
    desktop.requested = Some(None);
    for attempt in 0..KWIN_BLUR_ATTEMPTS {
        let (_, _, record_storage, generation) = desktop.snapshot().expect("a retry is pending");
        let (retry, _) = desktop.complete(generation, Some(KwinOutcome { available: false, in_force: None, original: None, reconciled: false }), record_storage);
        assert_eq!(retry.is_some(), attempt + 1 < KWIN_BLUR_ATTEMPTS, "attempt {}", attempt + 1);
        assert_eq!(desktop.attempts, attempt + 1);
    }
    assert!(desktop.settled());
}

/// A cached record whose save the storage did not acknowledge is no recovery record: the retry stays blocked behind
/// `save_original` instead of trusting the cache and writing the override.
#[test]
fn a_cached_record_the_storage_did_not_acknowledge_is_no_recovery_record() {
    use super::{KWIN_BLUR_ORIGINAL_KEY, KwinDesktop, read_record};
    let storage = std::sync::Arc::new(Mutex::new(storage::Storage::in_memory()));
    storage.lock().unwrap().set(KWIN_BLUR_ORIGINAL_KEY, "8".into());
    assert_eq!(read_record(&storage), Ok(None), "a value only in memory is not a recovery record");
    let mut desktop = KwinDesktop::default();
    desktop.application_storage = Some(storage.clone());
    desktop.requested = Some(Some(4));
    let (original, _, _, _) = desktop.snapshot().expect("still pending");
    assert_eq!(original, None, "the next sync asks for a durable record again");
}

/// The desktop worker reads the recovery record itself (`read_record`), off the GPUI thread: the snapshot the GPUI
/// thread takes carries no record (it never reads the storage), and the function the worker task `KwinDesktop::run`
/// spawns (`sync_on_worker`) reads the durable record and restores the desktop's own strength from it. A record
/// that cannot be read — an unavailable storage, a value that is no record — is no record: the sync is skipped, not
/// run on an unknown baseline. An absent record is no record too, and a sync with nothing to do writes nothing.
#[test]
fn the_worker_reads_the_recovery_record_before_syncing() {
    use super::{KWIN_BLUR_ORIGINAL_KEY, KwinDesktop, KwinOutcome, kwin_sync, read_record, sync_on_worker};
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-worker-read-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut storage = storage::Storage::open(&dir.join("storage.db"));
    assert!(storage.set_durable(KWIN_BLUR_ORIGINAL_KEY, "8:4".into()));
    let storage = Arc::new(Mutex::new(storage));
    // The GPUI-side snapshot leaves the record to the worker: it hands over no saved strength.
    let mut desktop = KwinDesktop::default();
    desktop.application_storage = Some(storage.clone());
    desktop.requested = Some(None);
    let (original, want, record_storage, _) = desktop.snapshot().expect("the restore is pending");
    assert_eq!(original, None, "the GPUI thread takes no recovery record with it");
    // The worker task's sync reads the record from the storage file and restores the desktop's value.
    let outcome = sync_on_worker(original, want, record_storage).expect("the durable record is read");
    assert_eq!(outcome.original, Some(Some(8)), "the saved original is what the restore writes back");
    let io = FakeKwin::new(Some(4));
    *io.targets.borrow_mut() = vec![4];
    assert_eq!(kwin_sync(outcome.original, None, &io), KwinOutcome { available: true, in_force: Some(8), original: None, reconciled: true });
    assert_eq!(io.key.get(), Some(8));
    // A record value that is no record is not an absent record: the worker skips the sync.
    assert!(storage.lock().unwrap().set_durable(KWIN_BLUR_ORIGINAL_KEY, "garbage".into()));
    assert_eq!(read_record(&storage), Err(()));
    assert_eq!(sync_on_worker(None, None, storage.clone()), None);
    // An on-disk storage that is unavailable is not an empty one either: no sync on an unknown baseline.
    let unavailable = Arc::new(Mutex::new(storage::Storage::open(&dir.join("missing/storage.db"))));
    assert_eq!(read_record(&unavailable), Err(()));
    assert_eq!(sync_on_worker(None, None, unavailable), None);
    // An absent record is no record: the sync runs with nothing saved and writes nothing.
    assert!(storage.lock().unwrap().delete_durable(KWIN_BLUR_ORIGINAL_KEY));
    let absent = sync_on_worker(None, None, storage.clone()).expect("no record, nothing to restore");
    assert_eq!(absent.original, None);
    assert_eq!(read_record(&storage), Ok(None));
    let _ = std::fs::remove_dir_all(dir);
}

/// An unavailable on-disk storage keeps the request pending instead of confirming it, and a healthy storage handle
/// handed in later takes over: the next snapshot reads the recovery record through it, so a startup that fell back
/// to memory does not strand KWin on the override.
#[test]
fn a_later_healthy_storage_handle_replaces_an_unavailable_one() {
    use super::{KWIN_BLUR_ORIGINAL_KEY, KwinDesktop, read_record, sync_on_worker};
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-healthy-storage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut healthy = storage::Storage::open(&dir.join("storage.db"));
    assert!(healthy.set_durable(KWIN_BLUR_ORIGINAL_KEY, "8:4".into()));
    let healthy = Arc::new(Mutex::new(healthy));
    let unavailable = Arc::new(Mutex::new(storage::Storage::open(&dir.join("missing/storage.db"))));
    assert_eq!(read_record(&unavailable), Err(()), "an unavailable storage is not an absent record");
    let mut desktop = KwinDesktop::default();
    desktop.application_storage = Some(unavailable.clone());
    desktop.requested = Some(None);
    let (original, want, record_storage, generation) = desktop.snapshot().expect("the restore is pending");
    assert_eq!(original, None);
    assert!(Arc::ptr_eq(&record_storage, &unavailable));
    // The worker's read fails: nothing is restored and the request stays pending for a retry.
    assert!(sync_on_worker(original, want, record_storage.clone()).is_none());
    let (retry, _) = desktop.complete(generation, None, record_storage);
    assert!(retry.is_some(), "a failed read leaves the request pending");
    assert!(!desktop.reconciled);
    // A window later hands in a healthy storage handle: the next snapshot reads the record through it.
    desktop.application_storage = Some(healthy.clone());
    let (original, want, record_storage, _) = desktop.snapshot().expect("still pending");
    assert_eq!((original, want), (None, None));
    assert!(Arc::ptr_eq(&record_storage, &healthy), "the later healthy storage is used from now on");
    let outcome = sync_on_worker(original, want, record_storage).expect("the record is read again");
    assert_eq!(outcome.original, Some(Some(8)), "the saved original is found on the healthy storage");
    let _ = std::fs::remove_dir_all(dir);
}

/// A record cleared through the storage that held it does not come back from another window's stale cache:
/// recovery stays done instead of restoring the retired baseline over a later desktop choice.
#[test]
fn a_cleared_recovery_record_does_not_come_back_from_another_windows_cache() {
    use super::{KWIN_BLUR_ORIGINAL_KEY, KwinDesktop, KwinOutcome};
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-stale-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("storage.db");
    let mut first = storage::Storage::open(&path);
    assert!(first.set_durable(KWIN_BLUR_ORIGINAL_KEY, "8:4".into()));
    let stale = storage::Storage::open(&path);
    let first = Arc::new(Mutex::new(first));
    let mut desktop = KwinDesktop::default();
    desktop.application_storage = Some(first.clone());
    assert_eq!(super::read_record(&first), Ok(Some(Some(8))), "the record is loaded");
    desktop.original = Some(Some(8));
    assert!(first.lock().unwrap().delete_durable(KWIN_BLUR_ORIGINAL_KEY));
    desktop.requested = Some(None);
    let (_, _, storage, generation) = desktop.snapshot().expect("the restore is pending");
    let (_, _) = desktop.complete(generation, Some(KwinOutcome { available: true, in_force: Some(8), original: None, reconciled: true }), storage);
    assert_eq!(desktop.original, None, "the restored record is cleared");
    desktop.application_storage = Some(Arc::new(Mutex::new(stale)));
    desktop.requested = Some(None);
    desktop.reconciled = true;
    assert!(desktop.snapshot().is_none(), "the stale cache does not revive the cleared record");
    let _ = std::fs::remove_dir_all(dir);
}

/// The quit wait registered on withdrawal is resolved only when the desktop's pending restore settles (confirmed
/// or out of attempts), so shutdown cannot exit while KWin still holds an override.
#[test]
fn a_quit_wait_resolves_only_when_the_desktop_settles() {
    use super::{KwinDesktop, KwinOutcome};
    let storage = std::sync::Arc::new(Mutex::new(storage::Storage::in_memory()));
    let mut desktop = KwinDesktop::default();
    desktop.application_storage = Some(storage.clone());
    desktop.requested = Some(Some(4));
    desktop.reconciled = true;
    desktop.busy = true;
    // The window withdraws: its request leaves, so the restore is pending again.
    desktop.requested = Some(None);
    desktop.generation += 1;
    desktop.reconciled = false;
    let mut wait = desktop.wait_for_settled().expect("the restore is pending");
    assert_eq!(wait.try_recv().unwrap(), None, "nothing is restored yet");
    let (_, _, record_storage, generation) = desktop.snapshot().expect("the restore is queued");
    let (retry, rerun) = desktop.complete(generation, Some(KwinOutcome { available: true, in_force: Some(8), original: None, reconciled: true }), record_storage);
    assert!(retry.is_none() && !rerun);
    assert_eq!(wait.try_recv().unwrap(), Some(()), "the wait resolves once KWin has the desktop's value back");
    assert!(desktop.settled());
}




/// The glass button's action bar is forgotten with the title bar's toolbars on every rebuild: prepaint appends a
/// `DrawnItem` per draw, so a bar that was never cleared piled up stale entries and bounds frame after frame. macOS
/// draws no custom title bar left (`title_bar`), so the button never registers there: the test runs where it does.
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn the_glass_button_action_bar_holds_one_item_after_repeated_draws(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark 2026").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-glass-bar-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings_path = dir.join("User/settings.json");
    std::fs::write(&settings_path, r##"{ "workbench.colorCustomizations": { "modernUI.shellBackground": "#0E1116A6" } }"##).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(sender), cx));
    cx.run_until_parked();
    let items = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.drawn_action_bar_item_count(crate::workbench::menubar::GLASS_BUTTON_BAR));
    assert_eq!(items(cx), 1, "the first draw registers the glass button once");
    workbench.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(items(cx), 1, "the next draw clears the bar instead of appending a second item");
    std::fs::write(&settings_path, "{}").unwrap();
    workbench.update(cx, |workbench, cx| workbench.reload_changed_settings_files(cx));
    cx.run_until_parked();
    assert_eq!(items(cx), 0, "an opaque theme has no glass button");
    let _ = std::fs::remove_dir_all(dir);
}

/// KWin reconciliation is gated on the real profile storage: the placeholder storage of `Workbench::new` takes no
/// snapshot and records no request, and `restore_profile_state` opens the gate before `start_kwin_blur` hands the
/// window's request in.
#[gpui::test]
fn kwin_reconciliation_starts_only_once_the_profile_storage_is_installed(cx: &mut TestAppContext) {
    use super::KwinDesktop;
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark 2026").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-kwin-start-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(sender), cx));
    cx.run_until_parked();
    let tracked = || {
        let id = workbench.entity_id();
        KwinDesktop::shared().windows.iter().any(|(window, _)| window.entity_id() == id)
    };
    assert!(!workbench.read_with(cx, |workbench, _| workbench.kwin_blur_ready));
    assert!(!tracked(), "the placeholder storage takes no snapshot and records no request");
    let storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
    workbench.update(cx, |workbench, cx| {
        workbench.restore_profile_state(storage.clone(), storage.clone());
        workbench.start_kwin_blur(cx);
    });
    assert!(workbench.read_with(cx, |workbench, _| workbench.kwin_blur_ready));
    assert!(tracked(), "the installed storage takes the window's request");
    let _ = std::fs::remove_dir_all(dir);
}

/// A request arriving after the retries for the current one were spent rearms them: an explicit reconciliation
/// (here the window asking again for no override) runs the restore once more after KWin may have recovered.
#[gpui::test]
fn a_request_after_spent_retries_rearms_the_restore(cx: &mut TestAppContext) {
    use super::{KWIN_BLUR_ATTEMPTS, KwinDesktop};
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark 2026").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-kwin-rearm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(sender), cx));
    cx.run_until_parked();
    let mut desktop = KwinDesktop::default();
    desktop.application_storage = Some(Arc::new(Mutex::new(storage::Storage::in_memory())));
    desktop.requested = Some(None);
    desktop.reconciled = true;
    desktop.attempts = KWIN_BLUR_ATTEMPTS;
    assert!(desktop.snapshot().is_none(), "the exhausted restore does not run by itself");
    desktop.request(workbench.downgrade(), None);
    assert_eq!(desktop.attempts, 0, "a fresh request after the retries were spent rearms the restore");
    assert!(!desktop.reconciled);
    assert!(desktop.snapshot().is_some(), "the restore runs again");
    let _ = std::fs::remove_dir_all(dir);
}


/// Removing a workspace's theme auto-detection toggle gives the user's glass request back even when the rendered
/// theme stays the same (`workbench.preferredLightColorTheme` resolves to the same Liquid Glass, so `set_color_theme`
/// skips `customize_theme`): `restore_color_theme` reconciles the blur itself.
#[gpui::test]
fn removing_a_workspace_auto_detection_toggle_restores_the_users_blur_request(cx: &mut TestAppContext) {
    use super::KwinDesktop;
    use config::workspace::Workspace;
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let extensions = vec![scan_extension(&repo.join("port/fixtures/extensions/liquid-glass"), true).unwrap()];
    let theme = load_theme(&extensions, "Liquid Glass").unwrap();
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(repo.join("port/fixtures/extensions/liquid-glass/package.json")).unwrap()).unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-toggle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::create_dir_all(dir.join("folder/.vscode")).unwrap();
    std::fs::write(dir.join("User/settings.json"), r#"{ "window.glass.blur": 4, "workbench.colorTheme": "Liquid Glass", "workbench.preferredDarkColorTheme": "Liquid Glass", "workbench.preferredLightColorTheme": "Liquid Glass" }"#).unwrap();
    let workspace_settings = dir.join("folder/.vscode/settings.json");
    std::fs::write(&workspace_settings, r#"{ "window.autoDetectColorScheme": true }"#).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[("rscode.liquid-glass", &manifest)]), dir.join("User"), Some(Workspace::folder(dir.join("folder"))))));
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, repo.clone(), Some(Workspace::folder(dir.join("folder"))), Languages::new(&[]), settings.clone(), HostSync::new(sender), cx);
        workbench.color_themes = color_themes(&extensions).unwrap();
        workbench
    });
    cx.run_until_parked();
    let storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
    workbench.update(cx, |workbench, cx| {
        workbench.restore_profile_state(storage.clone(), storage.clone());
        workbench.start_kwin_blur(cx);
    });
    let request = |_: &mut gpui::VisualTestContext| {
        let id = workbench.entity_id();
        KwinDesktop::shared().windows.iter().find(|(window, _)| window.entity_id() == id).map(|(_, want)| *want)
    };
    assert_eq!(request(cx), Some(None), "the workspace's auto-detection toggle holds the user's blur request back");
    std::fs::write(&workspace_settings, "{}").unwrap();
    workbench.update(cx, |workbench, cx| workbench.reload_changed_settings_files(cx));
    assert_eq!(request(cx), Some(Some(4)), "removing the toggle reconciles the user's blur request again");
    let _ = std::fs::remove_dir_all(dir);
}

/// A theme previewed in the color theme picker paints the window but is not a theme the user's settings name: it
/// takes no KWin request, so cancelling the picker leaves no desktop blur write behind. Accepting a previewed theme
/// writes the setting without a theme change, and the desktop's blur then follows the picked theme.
#[gpui::test]
fn a_previewed_theme_does_not_take_the_desktop_blur_until_it_is_picked(cx: &mut gpui::TestAppContext) {
    use super::{KwinDesktop, SettingTarget};
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let extensions = vec![scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap(), scan_extension(&repo.join("port/fixtures/extensions/liquid-glass"), true).unwrap()];
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(repo.join("port/fixtures/extensions/liquid-glass/package.json")).unwrap()).unwrap();
    let theme = load_theme(&extensions, "Dark 2026").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-preview-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::write(dir.join("User/settings.json"), r#"{ "window.glass.blur": 4 }"#).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[("rscode.liquid-glass", &manifest)]), dir.join("User"), None)));
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(sender), cx);
        workbench.color_themes = color_themes(&extensions).unwrap();
        workbench
    });
    cx.run_until_parked();
    let storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
    workbench.update(cx, |workbench, cx| {
        workbench.restore_profile_state(storage.clone(), storage.clone());
        workbench.start_kwin_blur(cx);
    });
    let request = |_: &mut gpui::VisualTestContext| {
        let id = workbench.entity_id();
        KwinDesktop::shared().windows.iter().find(|(window, _)| window.entity_id() == id).map(|(_, want)| *want)
    };
    assert_eq!(request(cx), Some(None), "the opaque theme asks for no override");
    workbench.update(cx, |workbench, cx| workbench.set_color_theme("Liquid Glass", SettingTarget::Preview, cx));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.theme.settings_id.clone()), "Liquid Glass");
    assert_eq!(request(cx), Some(None), "a preview is not a theme the user picked: no override is requested");
    workbench.update(cx, |workbench, cx| workbench.set_color_theme("Dark 2026", SettingTarget::Auto, cx));
    assert_eq!(request(cx), Some(None), "cancelling the picker leaves the desktop's blur alone");
    workbench.update(cx, |workbench, cx| workbench.set_color_theme("Liquid Glass", SettingTarget::Preview, cx));
    workbench.update(cx, |workbench, cx| workbench.set_color_theme("Liquid Glass", SettingTarget::Auto, cx));
    assert_eq!(request(cx), Some(Some(4)), "the picked glass theme asks for the user's blur strength");
    let _ = std::fs::remove_dir_all(dir);
}

/// The blur steps belong to a window whose own glass asks for the blur: an opaque theme, or a workspace that picks
/// the glass theme, cannot change KWin now, so a step would only save `window.glass.blur` for a later glass window
/// to activate. Such a window takes no step, while a window with the user's own glass theme steps the confirmed
/// strength.
#[gpui::test]
fn blur_steps_are_only_for_a_window_whose_own_glass_asks_for_the_blur(cx: &mut TestAppContext) {
    use super::KwinDesktop;
    use config::workspace::Workspace;
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let extensions = vec![scan_extension(&repo.join("port/fixtures/extensions/liquid-glass"), true).unwrap()];
    let theme = load_theme(&extensions, "Liquid Glass").unwrap();
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(repo.join("port/fixtures/extensions/liquid-glass/package.json")).unwrap()).unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-blur-steps-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::create_dir_all(dir.join("folder/.vscode")).unwrap();
    std::fs::create_dir_all(dir.join("opaque/User")).unwrap();
    // The user's own settings pick the glass theme: an extension's default contribution is not a pick.
    std::fs::write(dir.join("User/settings.json"), r#"{ "workbench.colorTheme": "Liquid Glass" }"#).unwrap();
    let workspace_settings = dir.join("folder/.vscode/settings.json");
    std::fs::write(&workspace_settings, "{}").unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[("rscode.liquid-glass", &manifest)]), dir.join("User"), Some(Workspace::folder(dir.join("folder"))))));
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, repo.clone(), Some(Workspace::folder(dir.join("folder"))), Languages::new(&[]), settings.clone(), HostSync::new(sender), cx);
        workbench.color_themes = color_themes(&extensions).unwrap();
        workbench
    });
    cx.run_until_parked();
    // KWin answers with a confirmed strength; only the window's own glass decides who may step it.
    {
        let mut desktop = KwinDesktop::shared();
        desktop.available = Some(true);
        desktop.in_force = Some(6);
    }
    let controls = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.controls_kwin_blur());
    let blur = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.setting("window.glass.blur"));
    assert!(controls(cx), "the user's own glass theme takes the blur steps");
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.execute_command("glass.moreBlur", Vec::new(), window, cx));
    });
    assert_eq!(blur(cx), serde_json::json!(7), "the step moves the desktop's blur strength");
    // A workspace that picks the glass theme draws glass but cannot change the desktop's blur.
    std::fs::write(&workspace_settings, r#"{ "workbench.colorTheme": "Liquid Glass" }"#).unwrap();
    workbench.update(cx, |workbench, cx| workbench.reload_changed_settings_files(cx));
    assert!(!controls(cx), "a workspace's glass does not take the blur steps");
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.execute_command("glass.moreBlur", Vec::new(), window, cx));
    });
    assert_eq!(blur(cx), serde_json::json!(7), "a step from a workspace-glass window saves no preference");
    // An opaque theme cannot change the desktop's blur either.
    let opaque = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark 2026").unwrap();
    let opaque_settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("opaque/User"), None)));
    let (sender, _messages) = std::sync::mpsc::channel();
    let (opaque_workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(opaque, app_root.clone(), None, Languages::new(&[]), opaque_settings, HostSync::new(sender), cx));
    assert!(!opaque_workbench.read_with(cx, |workbench, _| workbench.controls_kwin_blur()), "an opaque theme takes no blur steps");
    opaque_workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.execute_command("glass.moreBlur", Vec::new(), window, cx));
    });
    assert_eq!(opaque_workbench.read_with(cx, |workbench, _| workbench.setting("window.glass.blur")), serde_json::json!(0), "the opaque window saves no blur preference");
    {
        let mut desktop = KwinDesktop::shared();
        desktop.available = None;
        desktop.in_force = None;
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// An extension's translucent theme default is not a theme the user picked: a profile whose `colorTheme` is only
/// the contribution keeps KWin's own blur even with `window.glass.blur` set, and the blur controls stay off, until
/// the user's own settings name the glass theme.
#[gpui::test]
fn an_extensions_translucent_default_does_not_take_the_desktop_blur(cx: &mut TestAppContext) {
    use super::KwinDesktop;
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let extensions = vec![scan_extension(&repo.join("port/fixtures/extensions/liquid-glass"), true).unwrap()];
    let theme = load_theme(&extensions, "Liquid Glass").unwrap();
    let mut manifest: Value = serde_json::from_str(&std::fs::read_to_string(repo.join("port/fixtures/extensions/liquid-glass/package.json")).unwrap()).unwrap();
    manifest["contributes"]["configurationDefaults"] = json!({ "workbench.colorTheme": "Liquid Glass" });
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-default-glass-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings_path = dir.join("User/settings.json");
    std::fs::write(&settings_path, r#"{ "window.glass.blur": 4 }"#).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[("rscode.liquid-glass", &manifest)]), dir.join("User"), None)));
    assert_eq!(settings.lock().unwrap().get_value(Some("workbench.colorTheme"), &Default::default()), Some(json!("Liquid Glass")), "the extension's default is the effective theme");
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(sender), cx);
        workbench.color_themes = color_themes(&extensions).unwrap();
        workbench
    });
    cx.run_until_parked();
    let storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
    workbench.update(cx, |workbench, cx| {
        workbench.restore_profile_state(storage.clone(), storage.clone());
        workbench.start_kwin_blur(cx);
    });
    let request = |_: &mut gpui::VisualTestContext| {
        let id = workbench.entity_id();
        KwinDesktop::shared().windows.iter().find(|(window, _)| window.entity_id() == id).map(|(_, want)| *want)
    };
    assert_eq!(request(cx), Some(None), "a contributed default asks for no KWin override");
    assert!(!workbench.read_with(cx, |workbench, _| workbench.controls_kwin_blur()), "nor does the blur menu offer to step the desktop's strength");
    std::fs::write(&settings_path, r#"{ "window.glass.blur": 4, "workbench.colorTheme": "Liquid Glass" }"#).unwrap();
    workbench.update(cx, |workbench, cx| workbench.reload_changed_settings_files(cx));
    assert_eq!(request(cx), Some(Some(4)), "a theme the user's own settings pick asks for the override");
    let _ = std::fs::remove_dir_all(dir);
}

/// A customization or glass setting change while the color theme picker previews a translucent theme over the
/// opaque one the user picked asks KWin for nothing: the preview is not the theme the settings name, so no
/// override is scheduled before the theme is accepted.
#[gpui::test]
fn a_customization_during_a_theme_preview_does_not_take_the_desktop_blur(cx: &mut TestAppContext) {
    use super::{KwinDesktop, SettingTarget};
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let extensions = vec![scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap(), scan_extension(&repo.join("port/fixtures/extensions/liquid-glass"), true).unwrap()];
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(repo.join("port/fixtures/extensions/liquid-glass/package.json")).unwrap()).unwrap();
    let theme = load_theme(&extensions, "Dark 2026").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-preview-customize-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings_path = dir.join("User/settings.json");
    std::fs::write(&settings_path, r#"{ "workbench.colorTheme": "Dark 2026", "window.glass.blur": 4 }"#).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[("rscode.liquid-glass", &manifest)]), dir.join("User"), None)));
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(sender), cx);
        workbench.color_themes = color_themes(&extensions).unwrap();
        workbench
    });
    cx.run_until_parked();
    let storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
    workbench.update(cx, |workbench, cx| {
        workbench.restore_profile_state(storage.clone(), storage.clone());
        workbench.start_kwin_blur(cx);
    });
    let request = |_: &mut gpui::VisualTestContext| {
        let id = workbench.entity_id();
        KwinDesktop::shared().windows.iter().find(|(window, _)| window.entity_id() == id).map(|(_, want)| *want)
    };
    assert_eq!(request(cx), Some(None), "the opaque theme the user picked asks for no override");
    workbench.update(cx, |workbench, cx| workbench.set_color_theme("Liquid Glass", SettingTarget::Preview, cx));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.theme.settings_id.clone()), "Liquid Glass");
    std::fs::write(&settings_path, r##"{ "workbench.colorTheme": "Dark 2026", "window.glass.blur": 4, "window.glass.opacity": 80, "workbench.colorCustomizations": { "editor.background": "#101010" } }"##).unwrap();
    workbench.update(cx, |workbench, cx| workbench.reload_changed_settings_files(cx));
    assert_eq!(request(cx), Some(None), "a customization during a preview does not ask KWin for the previewed theme's blur");
    let _ = std::fs::remove_dir_all(dir);
}

/// Restarting with a glass theme after a crash (recovery record `8:4` on file) while the user changed Plasma's
/// strength to 10 captures the newer strength as the desktop's own: the record is stale and the withdrawal restores
/// 10 instead of the old 8.
#[test]
fn kwin_sync_restarting_an_override_captures_a_newer_plasma_strength() {
    use super::{KwinOutcome, kwin_sync};
    let io = FakeKwin::new(Some(10));
    *io.targets.borrow_mut() = vec![4];
    let restarted = kwin_sync(Some(Some(8)), Some(6), &io);
    assert_eq!(restarted, KwinOutcome { available: true, in_force: Some(6), original: Some(Some(10)), reconciled: true });
    assert_eq!(io.record(), Some(Some(10)), "the newer Plasma strength becomes the recorded baseline");
    assert_eq!(*io.targets.borrow(), [6]);
    let ended = kwin_sync(restarted.original, None, &io);
    assert_eq!(ended, KwinOutcome { available: true, in_force: Some(10), original: None, reconciled: true });
    assert_eq!(io.key.get(), Some(10), "Plasma's newer strength comes back, not the stale 8");
    assert_eq!(*io.writes.borrow(), [Some(6), Some(10)]);
}

/// A restarting override keeps the recorded original while KWin still holds one of the record's targets: the
/// record is the override's own, not a stale baseline.
#[test]
fn kwin_sync_restarting_an_override_keeps_the_recorded_original_while_kwin_holds_its_target() {
    use super::{KwinOutcome, kwin_sync};
    let io = FakeKwin::new(Some(4));
    *io.targets.borrow_mut() = vec![4];
    let restarted = kwin_sync(Some(Some(8)), Some(6), &io);
    assert_eq!(restarted, KwinOutcome { available: true, in_force: Some(6), original: Some(Some(8)), reconciled: true });
    assert_eq!(io.record(), Some(Some(8)), "the recorded 8 stays the desktop's own strength");
    let ended = kwin_sync(restarted.original, None, &io);
    assert_eq!(ended, KwinOutcome { available: true, in_force: Some(8), original: None, reconciled: true });
    assert_eq!(io.key.get(), Some(8));
}

/// A color theme the default profile applies to all profiles (`workbench.settings.applyToAllProfiles`) is parsed
/// into the application layer, which excludes it from the profile's own settings: the selection still counts as
/// the user's pick in a profile that does not set the theme itself.
#[test]
fn an_application_layer_theme_selection_is_a_user_pick() {
    use super::{HostColorScheme, user_picked_theme};
    use config::service::UserFiles;
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(repo.join("port/fixtures/extensions/liquid-glass/package.json")).unwrap()).unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-application-pick-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User/profiles/work")).unwrap();
    std::fs::write(dir.join("User/settings.json"), r#"{ "workbench.colorTheme": "Liquid Glass", "workbench.settings.applyToAllProfiles": ["workbench.colorTheme"] }"#).unwrap();
    let profile = dir.join("User/profiles/work");
    let files = UserFiles { settings: profile.join("settings.json"), tasks: profile.join("tasks.json"), mcp: profile.join("mcp.json"), default_settings: Some(dir.join("User/settings.json")) };
    let settings = Settings::load_with_profile(Registry::with_extensions(&[("rscode.liquid-glass", &manifest)]), dir.join("User"), files, None);
    let layer = settings.configuration.inspect("workbench.colorTheme", &Default::default());
    assert_eq!((layer.application.value.clone(), layer.user_local.value.clone()), (Some(json!("Liquid Glass")), None), "the applied-to-all-profiles selection is in the application layer, not the profile's own settings");
    assert_eq!(user_picked_theme(&settings, HostColorScheme { dark: true, high_contrast: false }), Some("Liquid Glass".to_string()), "the application layer selection is the user's pick");
    let _ = std::fs::remove_dir_all(dir);
}

/// Accepting a glass theme from an explicit opaque user setting reconciles the blur after the setting write: the
/// sync that runs the theme change still reads the previous setting, so the final sync sees the accepted pick.
#[gpui::test]
fn accepting_a_glass_theme_reconciles_the_blur_after_writing_its_setting(cx: &mut TestAppContext) {
    use super::{KwinDesktop, SettingTarget};
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let extensions = vec![scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap(), scan_extension(&repo.join("port/fixtures/extensions/liquid-glass"), true).unwrap()];
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(repo.join("port/fixtures/extensions/liquid-glass/package.json")).unwrap()).unwrap();
    let theme = load_theme(&extensions, "Dark 2026").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-accept-glass-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::write(dir.join("User/settings.json"), r#"{ "workbench.colorTheme": "Dark 2026", "window.glass.blur": 4 }"#).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[("rscode.liquid-glass", &manifest)]), dir.join("User"), None)));
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(sender), cx);
        workbench.color_themes = color_themes(&extensions).unwrap();
        workbench
    });
    cx.run_until_parked();
    let storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
    workbench.update(cx, |workbench, cx| {
        workbench.restore_profile_state(storage.clone(), storage.clone());
        workbench.start_kwin_blur(cx);
    });
    let request = |_: &mut gpui::VisualTestContext| {
        let id = workbench.entity_id();
        KwinDesktop::shared().windows.iter().find(|(window, _)| window.entity_id() == id).map(|(_, want)| *want)
    };
    assert_eq!(request(cx), Some(None), "the opaque theme asks for no override");
    workbench.update(cx, |workbench, cx| workbench.set_color_theme("Liquid Glass", SettingTarget::Auto, cx));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.theme.settings_id.clone()), "Liquid Glass");
    assert_eq!(request(cx), Some(Some(4)), "the accepted glass theme takes the blur after its setting is written");
    let _ = std::fs::remove_dir_all(dir);
}

/// When the accepted theme's shell turns opaque during a preview — here a user `workbench.colorCustomizations`
/// `modernUI.shellBackground` — the window's authorized request is withdrawn at once instead of staying active
/// until the preview ends; the preview's own theme is not what the check looks at.
#[gpui::test]
fn an_opaque_accepted_shell_during_a_theme_preview_withdraws_the_request(cx: &mut TestAppContext) {
    use super::{KwinDesktop, SettingTarget};
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let extensions = vec![scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap(), scan_extension(&repo.join("port/fixtures/extensions/liquid-glass"), true).unwrap()];
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(repo.join("port/fixtures/extensions/liquid-glass/package.json")).unwrap()).unwrap();
    let theme = load_theme(&extensions, "Liquid Glass").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-preview-opaque-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings_path = dir.join("User/settings.json");
    std::fs::write(&settings_path, r#"{ "workbench.colorTheme": "Liquid Glass", "window.glass.blur": 4 }"#).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[("rscode.liquid-glass", &manifest)]), dir.join("User"), None)));
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(sender), cx);
        workbench.color_themes = color_themes(&extensions).unwrap();
        workbench
    });
    cx.run_until_parked();
    let storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
    workbench.update(cx, |workbench, cx| {
        workbench.restore_profile_state(storage.clone(), storage.clone());
        workbench.start_kwin_blur(cx);
    });
    let request = |_: &mut gpui::VisualTestContext| {
        let id = workbench.entity_id();
        KwinDesktop::shared().windows.iter().find(|(window, _)| window.entity_id() == id).map(|(_, want)| *want)
    };
    assert_eq!(request(cx), Some(Some(4)), "the user's glass pick requests the blur");
    workbench.update(cx, |workbench, cx| workbench.set_color_theme("Dark 2026", SettingTarget::Preview, cx));
    assert_eq!(request(cx), Some(Some(4)), "a preview alone leaves the authorized request alone");
    std::fs::write(&settings_path, r##"{ "workbench.colorTheme": "Liquid Glass", "window.glass.blur": 4, "workbench.colorCustomizations": { "editor.background": "#101010" } }"##).unwrap();
    workbench.update(cx, |workbench, cx| workbench.reload_changed_settings_files(cx));
    assert_eq!(request(cx), Some(Some(4)), "a customization of another color leaves the request alone");
    std::fs::write(&settings_path, r##"{ "workbench.colorTheme": "Liquid Glass", "window.glass.blur": 4, "workbench.colorCustomizations": { "modernUI.shellBackground": "#112233" } }"##).unwrap();
    workbench.update(cx, |workbench, cx| workbench.reload_changed_settings_files(cx));
    assert_eq!(request(cx), Some(None), "an opaque accepted shell during a preview withdraws the request now");
    std::fs::write(&settings_path, r#"{ "workbench.colorTheme": "Liquid Glass", "window.glass.blur": 4 }"#).unwrap();
    workbench.update(cx, |workbench, cx| workbench.reload_changed_settings_files(cx));
    assert_eq!(request(cx), Some(Some(4)), "removing the opaque customization restores the authorized request during the preview");
    let _ = std::fs::remove_dir_all(dir);
}

/// An accepted theme that becomes unreadable while a preview is shown still decides the preview's KWin request:
/// `picked_theme_glass` evaluates the accepted theme retained when the preview began, never a reload from disk, so
/// a reload error cannot read as an opaque accepted shell and withdraw the request.
#[gpui::test]
fn a_preview_checks_the_retained_accepted_theme_not_a_reload(cx: &mut TestAppContext) {
    use super::{KwinDesktop, SettingTarget};
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-preview-reload-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let glass_dir = dir.join("liquid-glass");
    std::fs::create_dir_all(glass_dir.join("themes")).unwrap();
    std::fs::copy(repo.join("port/fixtures/extensions/liquid-glass/package.json"), glass_dir.join("package.json")).unwrap();
    let glass_theme = glass_dir.join("themes/liquid-glass.json");
    std::fs::copy(repo.join("port/fixtures/extensions/liquid-glass/themes/liquid-glass.json"), &glass_theme).unwrap();
    let extensions = vec![scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap(), scan_extension(&glass_dir, true).unwrap()];
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(glass_dir.join("package.json")).unwrap()).unwrap();
    let theme = load_theme(&extensions, "Liquid Glass").unwrap();
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings_path = dir.join("User/settings.json");
    std::fs::write(&settings_path, r#"{ "workbench.colorTheme": "Liquid Glass", "window.glass.blur": 4 }"#).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[("rscode.liquid-glass", &manifest)]), dir.join("User"), None)));
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(sender), cx);
        workbench.color_themes = color_themes(&extensions).unwrap();
        workbench
    });
    cx.run_until_parked();
    let storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
    workbench.update(cx, |workbench, cx| {
        workbench.restore_profile_state(storage.clone(), storage.clone());
        workbench.start_kwin_blur(cx);
    });
    let request = |_: &mut gpui::VisualTestContext| {
        let id = workbench.entity_id();
        KwinDesktop::shared().windows.iter().find(|(window, _)| window.entity_id() == id).map(|(_, want)| *want)
    };
    assert_eq!(request(cx), Some(Some(4)), "the user's glass pick requests the blur");
    workbench.update(cx, |workbench, cx| workbench.set_color_theme("Dark 2026", SettingTarget::Preview, cx));
    assert_eq!(request(cx), Some(Some(4)), "a preview alone leaves the authorized request alone");
    std::fs::remove_file(&glass_theme).unwrap();
    std::fs::write(&settings_path, r##"{ "workbench.colorTheme": "Liquid Glass", "window.glass.blur": 4, "workbench.colorCustomizations": { "editor.background": "#101010" } }"##).unwrap();
    workbench.update(cx, |workbench, cx| workbench.reload_changed_settings_files(cx));
    assert_eq!(request(cx), Some(Some(4)), "an unreadable accepted theme file does not read as an opaque shell");
    let _ = std::fs::remove_dir_all(dir);
}

/// A theme the picker accepts that fails to load while another theme is previewed leaves the preview state as it
/// was: the accepted snapshot is still held, so an unrelated customization during the preview does not read the
/// previewed theme as the accepted one and withdraw the user's blur request.
#[gpui::test]
fn accepting_a_theme_that_fails_to_load_keeps_the_preview_snapshot(cx: &mut TestAppContext) {
    use super::{KwinDesktop, SettingTarget};
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let extensions = vec![scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap(), scan_extension(&repo.join("port/fixtures/extensions/liquid-glass"), true).unwrap()];
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(repo.join("port/fixtures/extensions/liquid-glass/package.json")).unwrap()).unwrap();
    let theme = load_theme(&extensions, "Dark 2026").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-preview-failed-accept-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings_path = dir.join("User/settings.json");
    std::fs::write(&settings_path, r#"{ "window.glass.blur": 4 }"#).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[("rscode.liquid-glass", &manifest)]), dir.join("User"), None)));
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(sender), cx);
        workbench.color_themes = color_themes(&extensions).unwrap();
        workbench
    });
    cx.run_until_parked();
    let storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
    workbench.update(cx, |workbench, cx| {
        workbench.restore_profile_state(storage.clone(), storage.clone());
        workbench.start_kwin_blur(cx);
    });
    let request = |_: &mut gpui::VisualTestContext| {
        let id = workbench.entity_id();
        KwinDesktop::shared().windows.iter().find(|(window, _)| window.entity_id() == id).map(|(_, want)| *want)
    };
    workbench.update(cx, |workbench, cx| workbench.set_color_theme("Liquid Glass", SettingTarget::Auto, cx));
    assert_eq!(request(cx), Some(Some(4)), "the accepted glass theme is a pick");
    workbench.update(cx, |workbench, cx| workbench.set_color_theme("Dark 2026", SettingTarget::Preview, cx));
    let broken = dir.join("broken-theme");
    std::fs::create_dir_all(&broken).unwrap();
    std::fs::write(broken.join("package.json"), r#"{ "name": "broken-theme", "publisher": "fixture", "version": "1.0.0", "engines": { "vscode": "*" }, "contributes": { "themes": [{ "label": "Broken Theme", "uiTheme": "vs-dark", "path": "./missing.json" }] } }"#).unwrap();
    let broken = scan_extension(&broken, false).unwrap();
    workbench.update(cx, |workbench, _| workbench.color_themes.extend(color_themes(std::slice::from_ref(&broken)).unwrap()));
    workbench.update(cx, |workbench, cx| workbench.set_color_theme("Broken Theme", SettingTarget::Auto, cx));
    assert!(workbench.read_with(cx, |workbench, _| workbench.theme_preview && workbench.accepted_theme.is_some()), "the failed accept leaves the preview and its accepted snapshot in place");
    std::fs::write(&settings_path, r##"{ "workbench.colorTheme": "Liquid Glass", "window.glass.blur": 4, "workbench.colorCustomizations": { "editor.background": "#101010" } }"##).unwrap();
    workbench.update(cx, |workbench, cx| workbench.reload_changed_settings_files(cx));
    assert_eq!(request(cx), Some(Some(4)), "an unrelated customization does not withdraw the retained accepted theme's request");
    let _ = std::fs::remove_dir_all(dir);
}

/// An extension's `configurationDefaults` shell color changes how the picked opaque theme paints but does not
/// authorize the desktop's KWin blur: only the user's own customization does.
#[gpui::test]
fn extensions_default_color_customizations_do_not_take_the_desktop_blur(cx: &mut TestAppContext) {
    use super::KwinDesktop;
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark 2026").unwrap();
    let defaults = json!({
        "name": "glass-defaults",
        "publisher": "fixture",
        "version": "1.0.0",
        "engines": { "vscode": "*" },
        "contributes": { "configurationDefaults": { "workbench.colorCustomizations": { "modernUI.shellBackground": "#11223380" } } }
    });
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-default-customization-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings_path = dir.join("User/settings.json");
    std::fs::write(&settings_path, r#"{ "workbench.colorTheme": "Dark 2026", "window.glass.blur": 4 }"#).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[("fixture.glass-defaults", &defaults)]), dir.join("User"), None)));
    assert_eq!(
        settings.lock().unwrap().get_value(Some("workbench.colorCustomizations"), &Default::default()),
        Some(json!({ "modernUI.shellBackground": "#11223380" })),
        "the extension's default customization is the effective value"
    );
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(sender), cx));
    cx.run_until_parked();
    let storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
    workbench.update(cx, |workbench, cx| {
        workbench.restore_profile_state(storage.clone(), storage.clone());
        workbench.start_kwin_blur(cx);
    });
    let request = |_: &mut gpui::VisualTestContext| {
        let id = workbench.entity_id();
        KwinDesktop::shared().windows.iter().find(|(window, _)| window.entity_id() == id).map(|(_, want)| *want)
    };
    assert_eq!(request(cx), Some(None), "an extension's default shell color does not authorize the KWin blur");
    assert!(!workbench.read_with(cx, |workbench, _| workbench.controls_kwin_blur()), "nor does the blur menu offer to step the desktop's strength");
    std::fs::write(&settings_path, r##"{ "workbench.colorTheme": "Dark 2026", "window.glass.blur": 4, "workbench.colorCustomizations": { "modernUI.shellBackground": "#11223380" } }"##).unwrap();
    workbench.update(cx, |workbench, cx| workbench.reload_changed_settings_files(cx));
    assert_eq!(request(cx), Some(Some(4)), "the user's own shell customization authorizes the blur");
    assert!(workbench.read_with(cx, |workbench, _| workbench.controls_kwin_blur()));
    let _ = std::fs::remove_dir_all(dir);
}

/// While a theme preview is shown, a setting change that stops authorizing the blur (here `window.glass.blur` set
/// back to 0) withdraws the window's request at once instead of waiting for the preview to end; a setting change
/// that keeps the authorization leaves the request alone.
#[gpui::test]
fn setting_blur_to_zero_during_a_theme_preview_withdraws_the_request(cx: &mut TestAppContext) {
    use super::{KwinDesktop, SettingTarget};
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let extensions = vec![scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap(), scan_extension(&repo.join("port/fixtures/extensions/liquid-glass"), true).unwrap()];
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(repo.join("port/fixtures/extensions/liquid-glass/package.json")).unwrap()).unwrap();
    let theme = load_theme(&extensions, "Liquid Glass").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-themes-preview-withdraw-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings_path = dir.join("User/settings.json");
    std::fs::write(&settings_path, r#"{ "workbench.colorTheme": "Liquid Glass", "window.glass.blur": 4 }"#).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[("rscode.liquid-glass", &manifest)]), dir.join("User"), None)));
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(sender), cx);
        workbench.color_themes = color_themes(&extensions).unwrap();
        workbench
    });
    cx.run_until_parked();
    let storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
    workbench.update(cx, |workbench, cx| {
        workbench.restore_profile_state(storage.clone(), storage.clone());
        workbench.start_kwin_blur(cx);
    });
    let request = |_: &mut gpui::VisualTestContext| {
        let id = workbench.entity_id();
        KwinDesktop::shared().windows.iter().find(|(window, _)| window.entity_id() == id).map(|(_, want)| *want)
    };
    assert_eq!(request(cx), Some(Some(4)), "the user's glass pick requests the blur");
    workbench.update(cx, |workbench, cx| workbench.set_color_theme("Dark 2026", SettingTarget::Preview, cx));
    assert_eq!(request(cx), Some(Some(4)), "a preview alone leaves the authorized request alone");
    std::fs::write(&settings_path, r#"{ "workbench.colorTheme": "Liquid Glass", "window.glass.blur": 4, "window.glass.opacity": 80 }"#).unwrap();
    workbench.update(cx, |workbench, cx| workbench.reload_changed_settings_files(cx));
    assert_eq!(request(cx), Some(Some(4)), "a setting change that keeps the authorization leaves the request alone during a preview");
    std::fs::write(&settings_path, r#"{ "workbench.colorTheme": "Liquid Glass", "window.glass.blur": 0, "window.glass.opacity": 80 }"#).unwrap();
    workbench.update(cx, |workbench, cx| workbench.reload_changed_settings_files(cx));
    assert_eq!(request(cx), Some(None), "blur set to 0 during a preview withdraws the request now");
    let _ = std::fs::remove_dir_all(dir);
}
