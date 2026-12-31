//! KnoxCoder says its own name: no text of the user interface calls it by the name of a product it was made from, nor
//! names that product's assistant. A new dump of VS Code's settings, a new text or a new language pack brings such a
//! name back easily, so these tests read all of them.

use std::path::{Path, PathBuf};

use serde_json::Value;

const OTHER_NAMES: [&str; 5] = ["VS Code", "Visual Studio Code", "RSCode", "Copilot", "Code - OSS"];

fn other_name(text: &str) -> Option<&'static str> {
    OTHER_NAMES.into_iter().find(|name| text.contains(name))
}

/// Texts that are right as they are, because they mean the other product or an extension's own name.
fn is_allowed(text: &str) -> bool {
    // The names and descriptions the extensions give themselves, as `extensions.*` and the theme settings list them.
    text.starts_with("VS Code Modern ")
        || [" for VS Code", " to VS Code."].iter().any(|end| text.ends_with(end))
        // Extensions are made for VS Code's interface, packed in its format and published in its Marketplace.
        || ["VS Code extension", "VS Code gallery", "VS Code marketplace", "VS Code Marketplace", "VS Code version"].iter().any(|name| text.contains(name))
}

fn native() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every string of `value` that a person reads: what an identifier or an address holds is not one.
fn read_texts<'a>(value: &'a Value, place: &str, found: &mut Vec<(String, &'a str)>) {
    match value {
        Value::String(text) if text.contains(' ') => found.push((place.to_owned(), text)),
        Value::Array(items) => items.iter().for_each(|item| read_texts(item, place, found)),
        Value::Object(fields) => fields.iter().for_each(|(key, field)| read_texts(field, &format!("{place}/{key}"), found)),
        _ => {}
    }
}

fn wrong_texts(value: &Value) -> Vec<String> {
    let mut texts = Vec::new();
    read_texts(value, "", &mut texts);
    texts.into_iter().filter(|(_, text)| other_name(text).is_some() && !is_allowed(text)).map(|(place, text)| format!("{place}: {text}")).collect()
}

#[test]
fn the_settings_and_the_schemas_say_the_own_name() {
    for file in ["core-settings.json", "core-settings-stable.json", "port-settings.json"] {
        let settings: Value = serde_json::from_slice(&std::fs::read(native().join("crates/config").join(file)).unwrap()).unwrap();
        assert_eq!(wrong_texts(&settings), [""; 0], "{file}");
    }
    let schemas = std::fs::read_dir(native().join("crates/config/schemas")).unwrap();
    for schema in schemas {
        let path = schema.unwrap().path();
        let schema: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(wrong_texts(&schema), [""; 0], "{}", path.display());
    }
}

/// 2.x has no assistant but Knox: neither the settings of VS Code's nor those of its telemetry.
#[test]
fn no_setting_of_the_removed_assistant_is_there() {
    let registry = config::registry::Registry::core();
    let gone = ["chat.", "inlineChat.", "github.copilot.", "agents.", "dictation.", "telemetry.telemetryLevel", "telemetry.enable"];
    let back: Vec<&String> = registry.keys().iter().filter(|key| gone.iter().any(|prefix| key.starts_with(prefix))).collect();
    assert_eq!(back, [""; 0]);
}

#[test]
fn the_language_packs_say_the_own_name() {
    let builtin = native().join("../extensions/builtin");
    let packs = ["nb", "vi", "id"];
    for language in packs {
        let folder = builtin.join(format!("language-pack-{language}"));
        for file in ["translations/main.i18n.json", "package.json"] {
            let mut texts: Value = serde_json::from_slice(&std::fs::read(folder.join(file)).unwrap()).unwrap();
            // The copyright of the file.
            texts.as_object_mut().unwrap().remove("");
            assert_eq!(wrong_texts(&texts), [""; 0], "{language}/{file}");
            // The mark by which `init` leaves the pack's texts alone.
            assert!(file == "package.json" || texts["product"] == "KnoxCoder");
        }
    }
    assert_eq!(wrong_texts(&super::OWN_TEXTS), [""; 0]);
}

/// A pack from the extension gallery is made for VS Code.
#[test]
fn a_pack_made_for_vs_code_gets_the_own_name_and_the_own_texts() {
    let module = "vs/platform/update/common/update.config.contribution";
    let text = serde_json::json!({ "contents": {
        "vs/a": { "restart": "重新启动 VS Code", "about": "关于 Visual Studio Code" },
        module: { "showReleaseNotes": "更新后显示发行说明。发行说明将从 Microsoft 联机服务中获取。", "none": "禁用更新。" },
    } });
    let named: Value = serde_json::from_str(&super::with_own_name(&text.to_string())).unwrap();
    assert_eq!(named["contents"]["vs/a"], serde_json::json!({ "restart": "重新启动 KnoxCoder", "about": "关于 KnoxCoder" }));

    let mut chinese = named["contents"].clone();
    super::put_own_texts(&mut chinese, "zh-cn");
    assert!(chinese[module]["showReleaseNotes"].as_str().unwrap().contains("GitHub"));
    assert_eq!(chinese[module]["none"], "禁用更新。");
    assert_eq!(chinese["vs/workbench/contrib/update/browser/updateModal"]["updateModal.later"], "稍后");

    let mut german = named["contents"].clone();
    super::put_own_texts(&mut german, "de");
    assert_eq!(german[module], serde_json::json!({ "none": "禁用更新。" }), "a wrong sentence gives way to the English one");
}

/// Every text in the code: string literals of the crates whose texts reach the user, without comments and tests.
#[test]
fn the_code_says_the_own_name() {
    let allowed_in = |path: &str, text: &str| match path {
        // The editors that settings come from.
        "app/src/settings_import.rs" | "app/src/workbench/settings_import.rs" | "app/src/workbench/user_data_profile.rs" => true,
        // `REFERENCE` and `with_own_name` replace the names.
        "app/src/command_palette.rs" => matches!(text, "Code - OSS Dev" | "VS Code"),
        "app/src/nls.rs" => matches!(text, "Visual Studio Code" | "VS Code"),
        // The client's name in the protocol of an extension store.
        "exthost/src/stores/zed.rs" | "exthost/src/stores/vscode.rs" => text.starts_with("VSCode {"),
        _ => false,
    };
    let mut wrong = Vec::new();
    for name in ["app", "config", "exthost"] {
        let mut folders = vec![native().join("crates").join(name).join("src")];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                let file = path.file_name().unwrap().to_string_lossy().into_owned();
                if path.is_dir() {
                    if file != "tests" {
                        folders.push(path);
                    }
                } else if file.ends_with(".rs") && !file.contains("test") {
                    let source = std::fs::read_to_string(&path).unwrap();
                    let place = path.strip_prefix(native().join("crates")).unwrap().to_string_lossy().replace('\\', "/");
                    wrong.extend(literals(&source).into_iter().filter(|text| other_name(text).is_some() && !allowed_in(&place, text)).map(|text| format!("{place}: {text}")));
                }
            }
        }
    }
    assert_eq!(wrong, [""; 0]);
}

/// The string literals before the first test module, comments left out.
fn literals(source: &str) -> Vec<String> {
    let source = source.split("#[cfg(test)]\nmod ").next().unwrap_or_default();
    let code: String = source.lines().filter(|line| !line.trim_start().starts_with("//")).flat_map(|line| [line, "\n"]).collect();
    static LITERAL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r##"(?s)r#"(.*?)"#|'(?:[^'\\]|\\.)'|"((?:[^"\\]|\\.)*)""##).unwrap());
    LITERAL.captures_iter(&code).filter_map(|found| found.get(1).or(found.get(2))).map(|text| text.as_str().to_owned()).collect()
}

#[test]
fn literals_leaves_comments_and_tests_out() {
    let source = "// \"VS Code\"\nlet a = \"one\"; let b = '\"'; let c = \"t\\\"wo\"; // aside\nlet d = r#\"three\"#;\n#[cfg(test)]\nmod tests { let e = \"four\"; }";
    assert_eq!(literals(source), ["one", "t\\\"wo", "three"]);
}

/// The Command Palette and the walkthroughs, whose texts come from data and not from the code.
#[gpui::test]
fn the_palette_names_neither(cx: &mut gpui::TestAppContext) {
    let (workbench, cx) = crate::workbench::update::tests::workbench(cx);
    let registered: Vec<String> = workbench.read_with(cx, |workbench, _| {
        let registered: std::collections::HashSet<&str> = workbench.commands.ids().collect();
        crate::command_palette::menu(&[]).into_iter().filter(|item| registered.contains(item.id.as_str())).map(|item| format!("{} {}", item.label(), item.description.map(|text| text.value.into_owned()).unwrap_or_default())).collect()
    });
    assert!(registered.len() > 300);
    assert_eq!(registered.iter().filter(|text| other_name(text).is_some()).collect::<Vec<_>>(), [""; 0]);
}
