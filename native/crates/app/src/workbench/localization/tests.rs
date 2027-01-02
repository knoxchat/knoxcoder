use serde_json::json;

use super::*;

#[test]
fn installed_languages_add_english_and_sort_by_label() {
    let packs = json!({ "fr": { "label": "français", "extensions": [{ "extensionIdentifier": { "id": "MS-CEINTL.vscode-language-pack-fr" } }] } });
    let languages = installed_languages(packs.as_object().unwrap());
    let labels: Vec<&str> = languages.iter().map(|language| language.label.as_str()).collect();
    assert_eq!(labels, ["English", "français"]);
    assert_eq!(languages[1].extension_id.as_deref(), Some("MS-CEINTL.vscode-language-pack-fr"));
}

#[test]
fn the_globe_goes_from_each_language_to_the_next() {
    let next = |current| next_language(current).0;
    assert_eq!((next("en"), next("zh-cn")), ("zh-cn", "en"));
    // The pack of another region, or of a language that the globe does not have.
    assert_eq!((next("zh-tw"), next("de")), ("en", "en"));
}

#[test]
fn the_app_brings_the_pack_of_each_language_of_the_globe() {
    let product: Value = serde_json::from_str(include_str!("../../../../../../port/product.json")).unwrap();
    let extensions = product["portBuiltInExtensions"].as_array().unwrap();
    let packs = extensions.iter().filter(|extension| extension["name"].as_str().unwrap().contains("language-pack"));
    assert_eq!(packs.count(), LANGUAGES.len() - 1, "English needs none");
}

#[gpui::test]
fn the_packs_of_the_app_are_offered_but_not_kept_in_the_user_data(cx: &mut gpui::TestAppContext) {
    let pack = |language: &str, label: &str, is_builtin: bool| ScannedExtension {
        id: format!("a.vscode-language-pack-{language}"),
        location: PathBuf::from("/packs").join(language),
        description: json!({ "version": "1.0.0", "isBuiltin": is_builtin, "contributes": { "localizations": [{ "languageId": language, "localizedLanguageName": label, "translations": [{ "id": "vscode", "path": "main.json" }] }] } }).into(),
    };
    let (workbench, cx) = crate::workbench::update::tests::workbench(cx);
    workbench.update(cx, |workbench, _| {
        workbench.extensions_viewlet.installed = vec![pack("zh-cn", "中文(简体)", true), pack("fr", "français", false)];
        workbench.sync_language_packs();
        let mut offered: Vec<String> = workbench.installed_languages().into_iter().map(|language| language.locale).collect();
        offered.sort();
        assert_eq!(offered, ["en", "fr", "zh-cn"]);
        let kept = language_packs::read_language_packs(&workbench.user_data());
        assert_eq!(kept.keys().collect::<Vec<_>>(), ["fr"]);
    });
}

#[test]
fn next_language_pages_advance_only_stores_short_of_their_total() {
    let loaded = vec![("open-vsx".to_string(), 20, 117), ("other".to_string(), 20, 20)];
    let asked = vec![("open-vsx".to_string(), 1), ("other".to_string(), 1)];
    assert_eq!(next_language_pages(&loaded, &asked), vec![("open-vsx".to_string(), 2)]);
    // With the last page in, no store is asked again; a store that never answered is not asked either.
    let loaded = vec![("open-vsx".to_string(), 117, 117)];
    assert!(next_language_pages(&loaded, &asked).is_empty());
}

#[test]
fn available_languages_offer_a_pack_beyond_the_first_page() {
    let pack = |id: &str, locale: &str, label: &str| GalleryExtension {
        id: id.to_string(),
        tags: vec![format!("lp-{locale}")],
        localized_languages: vec![label.to_string()],
        ..GalleryExtension::default()
    };
    let found = vec![
        pack("MS-CEINTL.vscode-language-pack-de", "de", "Deutsch"),
        pack("Arabic-language.vscode-ar", "ar", "العربية"),
        pack("Arabic-language.vscode-ar", "ar", "العربية"),
    ];
    let languages = available_languages(&found);
    let locales: Vec<&str> = languages.iter().map(|language| language.locale.as_str()).collect();
    assert_eq!(locales, ["de", "ar", "en"], "the Arabic pack is offered once, in first-seen order");
    assert_eq!(languages[1].label, "العربية");
    assert_eq!(languages[1].extension_id.as_deref(), Some("Arabic-language.vscode-ar"));
}

#[test]
fn quick_pick_items_describe_locale_current_and_installs() {
    let item = LanguageItem { locale: "fr".into(), label: "français".into(), extension_id: Some("p.fr".into()), gallery: None };
    let entries = language_entries(&[english(), item], 3, "Installed");
    let Entry::Separator(Some(separator)) = &entries[0] else { panic!("a separator first") };
    assert_eq!(separator, "Installed");
    let Entry::Item(english) = &entries[1] else { panic!() };
    assert_eq!((english.handle, english.description.as_deref(), english.buttons.len()), (3, Some("(en) (Current)"), 0));
    let Entry::Item(french) = &entries[2] else { panic!() };
    assert_eq!((french.handle, french.description.as_deref(), french.buttons.len()), (4, Some("(fr)"), 1));
    assert_eq!(install_count_label(1_234_567.), "1.2M");
    assert_eq!(install_count_label(34_999.), "34K");
}

#[test]
fn display_language_restart_preserves_the_language_name_when_reordered() {
    let _pack = crate::nls::test_pack::set(json!({
        "vs/workbench/services/localization/electron-browser/localeService": {
            "restartDisplayLanguageMessage1": "{1} auswählen und {0} neu starten?"
        }
    }));
    let (message, detail) = restart_dialog_text("Deutsch {0}");
    assert_eq!(message, format!("Deutsch {{0}} auswählen und {} neu starten?", crate::product::name_long()));
    assert_eq!(detail, format!("To change the display language to Deutsch {{0}}, {} needs to restart.", crate::product::name_long()));
}
