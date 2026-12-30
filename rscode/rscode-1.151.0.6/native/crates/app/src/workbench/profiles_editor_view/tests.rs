use std::collections::BTreeSet;

use gpui::TestAppContext;
use serde_json::json;

use super::{copied_template, copy_flags, name_index};
use crate::WindowRequest;
use crate::user_data_profile::UserDataProfilesService;
use crate::workbench::Workbench;
use crate::workbench::user_data_profile::tests::{open_window, profile_names, profiles_service};

#[test]
fn a_template_copies_what_it_has_and_a_profile_everything() {
    let template = json!({ "name": "T", "settings": "{}", "extensions": "[]" });
    assert_eq!(copy_flags(None, Some(&template)), BTreeSet::from(["settings", "extensions"]));
    assert_eq!(copy_flags(Some("id"), None).len(), 6);
    assert!(copy_flags(None, None).is_empty());
}

#[test]
fn the_created_profile_keeps_only_copied_resources_not_taken_from_the_default_profile() {
    let template = json!({ "name": "T", "settings": "{}", "keybindings": "{}", "tasks": "{}", "globalState": "{}" });
    let copied = copied_template(template, &BTreeSet::from(["settings", "keybindings"]), &BTreeSet::from(["keybindings"]));
    assert_eq!(copied, json!({ "name": "T", "settings": "{}", "globalState": "{}" }));
}

#[test]
fn a_new_profile_is_named_one_past_the_highest_untitled_number() {
    assert_eq!(name_index([], "Untitled"), 1);
    assert_eq!(name_index(["Default", "Untitled 1", "Work Untitled 7x", "Untitled"], "Untitled"), 8);
    assert_eq!(name_index(["Untitled3", "Untitled 2"], "Untitled"), 3);
}

/// userDataProfilesEditorModel.ts `previewNewProfile`: `saveNewProfile(transient = true)` opens a window on a transient
/// profile that storage.json never holds; closing that window removes it (userDataProfilesHandler.ts), and the form
/// forgets it.
#[gpui::test]
fn preview_opens_a_window_on_a_transient_profile_that_goes_with_it(cx: &mut TestAppContext) {
    let data = profiles_service("preview", cx);
    let main = cx.update(|cx| open_window(WindowRequest::default(), cx));
    main.update(cx, |workbench, window, cx| {
        workbench.start_new_profile(None, None, window, cx);
        workbench.user_data_profiles.editor.name.value = "Trial".into();
        workbench.save_new_profile(true, window, cx);
    })
    .unwrap();
    cx.run_until_parked();
    let preview_window = cx.update(|cx| cx.windows().into_iter().filter_map(|handle| handle.downcast::<Workbench>()).find(|handle| *handle != main)).expect("the preview window");
    let current = preview_window.read_with(cx, |workbench, _| workbench.user_data_profiles.state.as_ref().unwrap().current.clone()).unwrap();
    assert!(current.is_transient && current.name == "Trial", "{current:?}");
    assert_eq!(profile_names(main, cx), ["Default", "Trial"]);
    let stored = std::fs::read_to_string(data.join("User/globalStorage/storage.json")).unwrap_or_default();
    assert!(!stored.contains("Trial"), "a transient profile is not stored: {stored}");

    preview_window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
    let names: Vec<String> = cx.read(|cx| cx.global::<UserDataProfilesService>().profiles.profiles().into_iter().map(|profile| profile.name).collect());
    assert_eq!(names, ["Default"], "closing the preview window removes its transient profile");
    assert_eq!(profile_names(main, cx), ["Default"]);
    let previewed = main.read_with(cx, |workbench, _| workbench.user_data_profiles.editor.new_profile.as_ref().unwrap().preview.clone()).unwrap();
    assert!(previewed.is_none(), "Create after the window closed makes a new profile");
}

#[test]
fn import_actions_translate_without_changing_the_profile_url() {
    let _pack = crate::nls::test_pack::set(json!({
        "vs/workbench/contrib/userDataProfile/browser/userDataProfilesEditor": {
            "import from url": "Importuj z adresu URL", "import from file": "Wybierz plik..."
        }
    }));
    let url = "https://example.org/Default.code-profile";
    let items = super::import_items(url);
    let [super::Entry::Item(from_url), super::Entry::Item(file)] = items.as_slice() else { panic!() };
    assert_eq!(from_url.label, url);
    assert_eq!(from_url.description.as_deref(), Some("Importuj z adresu URL"));
    assert_eq!(file.label, "Wybierz plik...");
}

/// Export Profile reads the profile's extensions, whose `local_extensions` locks the profile storage; the template
/// must not hold that lock (or the settings') already, or the main thread waits on itself (rscode#1546).
#[gpui::test]
fn exporting_a_profile_with_the_user_extensions_read_does_not_lock_twice(cx: &mut TestAppContext) {
    let data = profiles_service("export", cx);
    let window = cx.update(|cx| open_window(WindowRequest::default(), cx));
    let template = window
        .update(cx, |workbench, _, _| {
            workbench.extensions_viewlet.user = Some(exthost::extension_management::UserExtensions::new(data.join("extensions"), "1.0.0"));
            let profile = workbench.user_data_profiles.state.as_ref().unwrap().current.clone();
            workbench.profile_template(&profile, "Exported")
        })
        .unwrap();
    assert_eq!(template["name"], "Exported");
}
