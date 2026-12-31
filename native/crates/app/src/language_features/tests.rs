use super::*;
use serde_json::json;

fn file(path: &str) -> Value {
    json!({ "scheme": "file", "authority": "", "path": path })
}

#[test]
fn score_matches_language_selector_ts() {
    let uri = file("/testbed/file.fb");
    let score = |selector: Value| score(&selector, &uri, "farboo", true);
    assert_eq!(score(json!({})), 0);
    assert_eq!(score(json!(null)), 0);
    assert_eq!(score(json!("")), 0);
    assert_eq!(score(json!({ "language": "*" })), 5);
    assert_eq!(score(json!("*")), 5);
    assert_eq!(score(json!("farboo")), 10);
    assert_eq!(score(json!({ "language": "farboo", "scheme": "" })), 10);
    assert_eq!(score(json!({ "language": "farboo", "scheme": "*" })), 10);
    assert_eq!(score(json!({ "scheme": "*" })), 5);
    assert_eq!(score(json!({ "language": "farboo", "scheme": "http" })), 0);
    assert_eq!(score(json!({ "pattern": "**/*.fb" })), 10);
    assert_eq!(score(json!({ "pattern": "**/*.fb", "scheme": "file" })), 10);
    assert_eq!(score(json!({ "pattern": "**/*.ts" })), 0);
    assert_eq!(score(json!(["fooLang", "*"])), 5);
    assert_eq!(score(json!(["*", "farboo"])), 10);
    assert_eq!(score(json!({ "language": "farboo", "notebookType": "*" })), 0);
    let relative = json!({ "pattern": { "baseUri": file("/home/user/Desktop"), "pattern": "*.json" } });
    assert_eq!(super::score(&relative, &file("/home/user/Desktop/test.json"), "json", true), 10);
}

#[test]
fn score_needs_access_to_all_models_for_unsynchronized_documents() {
    let uri = file("/my/file.js");
    assert_eq!(score(&json!("javascript"), &uri, "javascript", false), 0);
    assert_eq!(score(&json!({ "language": "javascript", "scheme": "file", "hasAccessToAllModels": true }), &uri, "javascript", false), 10);
    assert_eq!(score(&json!(["fooLang", "*", { "language": "*", "hasAccessToAllModels": true }]), &uri, "javascript", false), 5);
}

#[test]
fn ordered_sorts_by_score_then_builtin_then_newest() {
    let mut features = LanguageFeatures::default();
    features.register("$registerHoverProvider", vec![json!(1), json!([{ "language": "*" }])]);
    features.register("$registerHoverProvider", vec![json!(2), json!([{ "language": "typescript", "isBuiltin": true }])]);
    features.register("$registerHoverProvider", vec![json!(3), json!([{ "language": "typescript" }])]);
    features.register("$registerHoverProvider", vec![json!(4), json!([{ "language": "typescript" }])]);
    features.register("$registerHoverProvider", vec![json!(5), json!([{ "language": "markdown" }])]);
    features.register("$registerDocumentHighlightProvider", vec![json!(6), json!([{ "language": "typescript" }])]);
    let uri = file("/src/main.ts");
    let candidate = Candidate { uri: &uri, language: "typescript" };
    let handles = |features: &LanguageFeatures| features.ordered("$registerHoverProvider", &candidate).iter().map(|registration| registration.handle).collect::<Vec<_>>();
    assert_eq!(handles(&features), [4, 3, 2, 1]);
    assert_eq!(features.unregister(4).as_deref(), Some("$registerHoverProvider"));
    assert_eq!(features.unregister(4), None);
    assert_eq!(handles(&features), [3, 2, 1]);
    features.register("$registerHoverProvider", vec![json!(7), json!([{ "language": "typescript", "exclusive": true }])]);
    assert_eq!(handles(&features), [7]);
}

/// languageFeatureRegistry.ts `_matchScore` with `shouldSynchronizeModel` false: the Welcome page is no model of the
/// host, so an extension's `*` or `plaintext` provider is not asked about it (rscode#535); one with
/// `hasAccessToAllModels` still is.
#[test]
fn an_extension_provider_is_not_asked_about_the_welcome_page() {
    let mut features = LanguageFeatures::default();
    features.register("$registerCodeLensSupport", vec![json!(1), json!([{ "language": "*" }])]);
    features.register("$registerCodeLensSupport", vec![json!(2), json!(["plaintext"])]);
    features.register("$registerCodeLensSupport", vec![json!(3), json!([{ "language": "*", "hasAccessToAllModels": true }])]);
    let handles = |uri: &Value| features.ordered("$registerCodeLensSupport", &Candidate { uri, language: "plaintext" }).iter().map(|registration| registration.handle).collect::<Vec<_>>();
    let welcome = json!({ "scheme": crate::workbench::welcome_page::WALKTHROUGH_SCHEME, "authority": "", "path": "vscode_getting_started_page" });
    assert_eq!(handles(&welcome), [3]);
    assert_eq!(handles(&file("/notes.txt")), [2, 3, 1]);
}

/// extHost.protocol.ts `MainThreadLanguageFeaturesShape`: each `$register*` method's arguments land in the named
/// field of their position.
#[test]
fn register_decodes_each_method_at_its_protocol_positions() {
    let mut features = LanguageFeatures::default();
    let selector = json!([{ "language": "rust" }]);
    let extension = json!({ "value": "pub.ext", "_lower": "pub.ext" });
    features.register("$registerNavigateTypeSupport", vec![json!(1), json!(true)]);
    features.register("$registerCompletionsProvider", vec![json!(2), selector.clone(), json!([".", "::"]), json!(true), extension.clone()]);
    features.register("$registerCodeActionSupport", vec![json!(3), selector.clone(), json!({ "providedKinds": ["quickfix"] }), json!("Fix"), json!("pub.ext"), json!(true)]);
    features.register("$registerDocumentSemanticTokensProvider", vec![json!(4), selector.clone(), json!({ "tokenTypes": ["type"] }), json!(40)]);
    features.register("$registerRangeFormattingSupport", vec![json!(5), selector.clone(), extension.clone(), json!("Formatter"), json!(true)]);
    features.register("$registerOnTypeFormattingSupport", vec![json!(6), selector.clone(), json!(["}"]), extension.clone()]);
    features.register("$registerInlayHintsProvider", vec![json!(7), selector.clone(), json!(true), json!(70), json!("Hints")]);
    features.register("$registerCodeLensSupport", vec![json!(8), selector.clone(), json!(80)]);
    features.register("$registerFoldingRangeProvider", vec![json!(9), selector.clone(), extension.clone(), json!(90)]);
    features.register("$registerDocumentSymbolProvider", vec![json!(10), selector.clone(), json!("Outline")]);
    let inline = vec![json!(11), selector.clone(), json!(false), json!("pub.ext"), json!("1.0.0"), json!("group"), json!([]), json!("Inline"), json!(25), json!([])];
    features.register("$registerInlineCompletionsSupport", inline);
    let at = |handle| features.registration(handle).unwrap();
    assert_eq!((at(1).selector.clone(), at(1).supports_resolve), (Value::Null, true));
    assert_eq!((at(2).selector.clone(), at(2).trigger_characters.clone(), at(2).supports_resolve), (selector.clone(), vec![".".to_owned(), "::".to_owned()], true));
    assert_eq!((at(3).metadata["providedKinds"][0].clone(), at(3).supports_resolve), (json!("quickfix"), true));
    assert_eq!((at(4).metadata["tokenTypes"][0].clone(), at(4).event_handle), (json!("type"), Some(40)));
    assert_eq!((at(5).extension_id.as_str(), at(5).display_name.as_deref(), at(5).supports_ranges), ("pub.ext", Some("Formatter"), true));
    assert_eq!((at(6).trigger_characters.clone(), at(6).extension_id.as_str()), (vec!["}".to_owned()], "pub.ext"));
    assert_eq!((at(7).supports_resolve, at(7).event_handle), (true, Some(70)));
    assert_eq!(at(8).event_handle, Some(80));
    assert_eq!((at(9).extension_id.as_str(), at(9).event_handle), ("pub.ext", Some(90)));
    assert_eq!(at(10).display_name.as_deref(), Some("Outline"));
    assert_eq!((at(11).extension_id.as_str(), at(11).group_id.as_deref(), at(11).debounce_delay_ms), ("pub.ext", Some("group"), Some(25)));
}
