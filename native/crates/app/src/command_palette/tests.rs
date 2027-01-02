use super::*;

fn command(id: &str, label: &str, category: Option<&str>) -> CommandPick {
    CommandPick { id: id.into(), label: label.into(), alias: None, category: category.map(Into::into), description: None }
}

fn commands() -> Vec<CommandPick> {
    vec![
        command("workbench.action.files.save", "File: Save", Some("File")),
        command("workbench.action.files.saveFiles", "File: Save All Files", Some("File")),
        command("workbench.action.closeAllEditors", "View: Close All Editors", Some("View")),
        command("workbench.action.reloadWindow", "Developer: Reload Window", Some("Developer")),
        command("undo", "Undo", None),
        command("editor.action.clipboardCopyAction", "Copy", None),
    ]
}

fn labels(entries: &[PaletteEntry]) -> Vec<String> {
    entries
        .iter()
        .map(|entry| match entry {
            PaletteEntry::Separator(label) => format!("--{label}"),
            PaletteEntry::Pick(pick) => pick.label.clone(),
        })
        .collect()
}

#[test]
fn history_loads_old_caches_by_counter_and_keeps_the_newest_within_the_limit() {
    let old = r#"{"entries":[{"key":"b","value":7},{"key":"a","value":3},{"key":"c","value":9}]}"#;
    let history = CommandsHistory::load(Some(old), Some("10"), 2);
    assert_eq!(history.serialize(), (r#"{"usesLRU":true,"entries":[{"key":"b","value":7},{"key":"c","value":9}]}"#.into(), "10".into()));

    let lru = r#"{"usesLRU":true,"entries":[{"key":"c","value":9},{"key":"a","value":3}]}"#;
    let mut history = CommandsHistory::load(Some(lru), None, 50);
    assert_eq!(history.peek("a"), Some(3));
    history.push("x");
    assert_eq!(history.peek("x"), Some(1), "no stored counter starts at 1");
    history.set_limit(1);
    assert_eq!(history.serialize().0, r#"{"usesLRU":true,"entries":[{"key":"x","value":1}]}"#);

    assert_eq!(CommandsHistory::load(Some("not json"), None, 50).serialize().0, r#"{"usesLRU":true,"entries":[]}"#);
    history.set_limit(0);
    history.push("y");
    assert_eq!(history.peek("y"), None, "a limit of 0 keeps no history");
}

#[test]
fn empty_filter_sorts_by_label_with_developer_commands_last() {
    let entries = command_picks(&commands(), "", &CommandsHistory::new(DEFAULT_HISTORY_LENGTH), &mut CommandsTfIdf::default());
    assert_eq!(labels(&entries), ["Copy", "File: Save", "File: Save All Files", "Undo", "View: Close All Editors", "Developer: Reload Window"]);
}

#[test]
fn filter_matches_words_and_substrings_with_highlights() {
    let history = CommandsHistory::new(DEFAULT_HISTORY_LENGTH);
    let entries = command_picks(&commands(), "fsa", &history, &mut CommandsTfIdf::default());
    assert_eq!(labels(&entries), ["File: Save", "File: Save All Files"]);
    let entries = command_picks(&commands(), "fsaf", &history, &mut CommandsTfIdf::default());
    assert_eq!(labels(&entries), ["File: Save All Files"]);
    let PaletteEntry::Pick(pick) = &entries[0] else { panic!("a pick") };
    assert_eq!(pick.label_highlights, [0..1, 6..8, 15..16]);

    let entries = command_picks(&commands(), "save", &history, &mut CommandsTfIdf::default());
    assert_eq!(labels(&entries), ["File: Save", "File: Save All Files"]);
    let PaletteEntry::Pick(pick) = &entries[0] else { panic!("a pick") };
    assert_eq!(pick.label_highlights, [6..10]);
}

#[test]
fn exact_command_id_matches() {
    let entries = command_picks(&commands(), "undo", &CommandsHistory::new(DEFAULT_HISTORY_LENGTH), &mut CommandsTfIdf::default());
    assert_eq!(labels(&entries), ["Undo"]);
    let entries = command_picks(&commands(), "workbench.action.closeAllEditors", &CommandsHistory::new(DEFAULT_HISTORY_LENGTH), &mut CommandsTfIdf::default());
    assert_eq!(labels(&entries), ["View: Close All Editors"]);
}

#[test]
fn recently_used_come_first_under_separators() {
    let mut history = CommandsHistory::new(DEFAULT_HISTORY_LENGTH);
    history.push("undo");
    history.push("workbench.action.files.save");
    let entries = command_picks(&commands(), "", &history, &mut CommandsTfIdf::default());
    assert_eq!(labels(&entries)[..5], ["--recently used", "File: Save", "Undo", "--other commands", "Copy"]);
    let PaletteEntry::Pick(pick) = &entries[1] else { panic!("a pick") };
    assert!(pick.recently_used);

    history.remove("workbench.action.files.save");
    history.push("undo");
    assert_eq!(labels(&command_picks(&commands(), "", &history, &mut CommandsTfIdf::default()))[..3], ["--recently used", "Undo", "--other commands"]);
    history.clear();
    assert_eq!(labels(&command_picks(&commands(), "", &history, &mut CommandsTfIdf::default()))[0], "Copy");
}

#[test]
fn history_keeps_the_most_recent_up_to_its_limit() {
    let mut history = CommandsHistory::new(2);
    history.push("a");
    history.push("b");
    history.push("a");
    history.push("c");
    assert_eq!(history.peek("b"), None);
    assert_eq!(history.peek("a"), Some(3));
    assert_eq!(history.peek("c"), Some(4));
}

#[test]
fn similar_commands_by_tf_idf_follow_the_matches() {
    let commands = vec![command("a", "Close Window", None), command("b", "Reopen Closed Editor", None), command("c", "Window: Zoom", None)];
    let entries = command_picks(&commands, "shut window", &CommandsHistory::new(DEFAULT_HISTORY_LENGTH), &mut CommandsTfIdf::default());
    assert_eq!(labels(&entries), ["--similar commands", "Close Window", "Window: Zoom"]);
}

fn described(id: &str, label: &str, description: Option<&'static str>) -> CommandPick {
    CommandPick { description: description.map(|original| CommandDescription { value: original.into(), original }), ..command(id, label, None) }
}

fn ids(entries: &[PaletteEntry]) -> Vec<String> {
    entries
        .iter()
        .map(|entry| match entry {
            PaletteEntry::Separator(label) => format!("--- {label}"),
            PaletteEntry::Pick(pick) => pick.id.clone(),
        })
        .collect()
}

/// commandsQuickAccess.test.ts "similar commands reflect added, removed and changed commands" (#350404).
#[test]
fn similar_commands_reflect_added_removed_and_changed_commands() {
    let history = CommandsHistory::new(DEFAULT_HISTORY_LENGTH);
    let mut tf_idf = CommandsTfIdf::default();
    let first = [described("format", "Format Document", Some("Beautify the code")), described("prettify", "Prettify JSON", Some("Beautify beautify JSON")), described("wrap", "Toggle Word Wrap", None)];
    let first = ids(&command_picks(&first, "beautify", &history, &mut tf_idf));
    let second = [described("format", "Format Document", Some("Indent the code")), described("wrap", "Toggle Word Wrap", None), described("tidy", "Tidy Markup", Some("Beautify markup"))];
    let second = ids(&command_picks(&second, "beautify", &history, &mut tf_idf));
    assert_eq!((first, second), (vec!["--- similar commands".to_owned(), "prettify".to_owned()], vec!["--- similar commands".to_owned(), "tidy".to_owned()]));
}

/// commandsQuickAccess.test.ts "similar commands with equal scores are limited in command order" (#350404).
#[test]
fn similar_commands_with_equal_scores_are_limited_in_command_order() {
    let history = CommandsHistory::new(DEFAULT_HISTORY_LENGTH);
    let mut tf_idf = CommandsTfIdf::default();
    let picks = |order: [u32; 6]| -> Vec<CommandPick> { order.iter().map(|id| described(&format!("command{id}"), &format!("Command {id}"), Some("Beautify"))).collect() };
    let first = ids(&command_picks(&picks([1, 2, 3, 4, 5, 6]), "beautify", &history, &mut tf_idf));
    let second = ids(&command_picks(&picks([6, 1, 2, 3, 4, 5]), "beautify", &history, &mut tf_idf));
    assert_eq!(first, ["--- similar commands", "command1", "command2", "command3", "command4", "command5"]);
    assert_eq!(second, ["--- similar commands", "command1", "command2", "command3", "command4", "command6"]);
}

/// `getTfIdfChunk`: the description counts with the label.
#[test]
fn tf_idf_reads_the_description() {
    let described = described("a", "Toggle Tab Key Moves Focus", Some("Moves focus around the workbench, also called tab trapping."));
    let commands = vec![described, command("b", "Reopen Closed Editor", None), command("c", "Close Window", None)];
    let entries = command_picks(&commands, "trapping", &CommandsHistory::new(DEFAULT_HISTORY_LENGTH), &mut CommandsTfIdf::default());
    assert_eq!(labels(&entries), ["--similar commands", "Toggle Tab Key Moves Focus"]);
    let PaletteEntry::Pick(pick) = &entries[1] else { panic!("a pick") };
    assert_eq!(pick.tooltip.as_deref(), Some("Moves focus around the workbench, also called tab trapping."), "toCommandPick: the description is the row's hover");
}

#[test]
fn duplicate_labels_show_their_command_ids() {
    let commands = vec![command("one.run", "Run", None), command("two.run", "Run", None), command("stop", "Stop", None)];
    let entries = command_picks(&commands, "", &CommandsHistory::new(DEFAULT_HISTORY_LENGTH), &mut CommandsTfIdf::default());
    let descriptions: Vec<Option<String>> = entries
        .iter()
        .map(|entry| match entry {
            PaletteEntry::Pick(pick) => pick.description.clone(),
            PaletteEntry::Separator(_) => None,
        })
        .collect();
    assert_eq!(descriptions, [Some("one.run".into()), Some("two.run".into()), None]);
}

#[test]
fn locale_compare_orders_like_english_collation() {
    let mut labels = vec!["b", "B", "a1", "a:", "a b", "é", "e", "f"];
    labels.sort_by(|a, b| locale_compare(a, b));
    assert_eq!(labels, ["a b", "a:", "a1", "b", "B", "e", "é", "f"]);
}

#[test]
fn strip_icons_like_icon_labels_test() {
    assert_eq!(strip_icons("Hello World"), "Hello World");
    assert_eq!(strip_icons("$(Hello World"), "$(Hello World");
    assert_eq!(strip_icons("$(Hello) World"), " World");
    assert_eq!(strip_icons("$(Hello) W$(oi)rld"), " Wrld");
}

fn extension(description: Value) -> ScannedExtension {
    ScannedExtension { id: "test.ext".into(), location: "/ext".into(), description: description.into() }
}

#[test]
fn menu_lists_contributed_commands_and_honours_command_palette_when() {
    let description = serde_json::json!({ "contributes": {
        "commands": [
            { "command": "ext.hello", "title": "Hello", "category": "Ext" },
            { "command": "ext.hidden", "title": "Hidden" },
            { "command": "ext.disabled", "title": "Disabled", "enablement": "ext.ready" },
            { "command": "ext.titled", "title": { "value": "Titled", "original": "Titled" } },
            { "command": "ext.uncategorized", "title": "Uncategorized", "category": "" }
        ],
        "menus": { "commandPalette": [
            { "command": "ext.hidden", "when": "false" },
            { "command": "ext.unknown" }
        ] }
    } });
    let menu = menu(&[extension(description)]);
    let mut commands = Commands::default();
    commands.register("workbench.action.files.saveFiles", |_, _, _, _| crate::commands::Outcome::done());
    let context = std::collections::HashMap::new();
    let ids: Vec<String> = enabled_commands(&menu, &context, &commands).into_iter().filter(|pick| pick.id.starts_with("ext.")).map(|pick| pick.label).collect();
    assert_eq!(ids, ["Ext: Hello", "Titled", "Uncategorized"]);

    let ready = std::collections::HashMap::from([("ext.ready".to_string(), Value::Bool(true))]);
    let picks = enabled_commands(&menu, &ready, &commands);
    assert!(picks.iter().any(|pick| pick.id == "ext.disabled"));
    assert!(picks.iter().any(|pick| pick.label == "File: Save All Files" && pick.category.as_deref() == Some("File")));
    assert!(!picks.iter().any(|pick| pick.id == "workbench.action.files.save"), "a workbench command the port does not register");
    assert!(!menu.iter().any(|item| item.id == "ext.unknown"));
}

#[test]
fn editor_actions_show_when_their_precondition_holds() {
    let labels = |context: &std::collections::HashMap<String, Value>| editor_action_picks(context).into_iter().map(|pick| pick.label).collect::<Vec<_>>();
    let open = std::collections::HashMap::from([("editorIsOpen".to_string(), Value::Bool(true))]);
    assert!(!labels(&std::collections::HashMap::new()).contains(&"Find".to_string()));
    assert!(labels(&open).contains(&"Find".to_string()));
    assert!(!labels(&open).contains(&"Go to Match...".to_string()));
    let visible = std::collections::HashMap::from([("findWidgetVisible".to_string(), Value::Bool(true))]);
    assert!(labels(&visible).contains(&"Go to Match...".to_string()));
    assert!(!labels(&open).contains(&"Fold Level 2".to_string()));
    let folding = std::collections::HashMap::from([("foldingEnabled".to_string(), Value::Bool(true))]);
    assert!(labels(&folding).contains(&"Fold Level 2".to_string()));
    let readonly = std::collections::HashMap::from([("editorReadonly".to_string(), Value::Bool(true))]);
    assert!(labels(&open).contains(&"Delete All Left".to_string()) && !labels(&readonly).contains(&"Delete All Left".to_string()));
}

/// menusExtensionPoint.ts `isValidCommand` and `handleCommand`: an invalid command is skipped with an error, an id
/// already registered is an info message.
#[test]
fn contributed_command_messages() {
    let first = ScannedExtension { id: "test.first".into(), location: "/first".into(), description: serde_json::json!({ "name": "first", "displayName": "First", "contributes": { "commands": [{ "command": "shared.run", "title": "Run" }] } }).into() };
    let second = ScannedExtension {
        id: "test.commands".into(),
        location: "/commands".into(),
        description: serde_json::json!({ "name": "commands", "contributes": { "commands": [
            null,
            { "title": "No Id" },
            { "command": "c.untitled" },
            { "command": "c.blank", "title": " " },
            { "command": "c.object", "title": { "value": "Object" } },
            { "command": "c.short", "title": "Short", "shortTitle": 3 },
            { "command": "c.enablement", "title": "Enablement", "enablement": true },
            { "command": "c.category", "title": "Category", "category": "  " },
            { "command": "c.icon", "title": "Icon", "icon": { "dark": "dark.svg" } },
            { "command": "shared.run", "title": "Run Again" },
            { "command": "workbench.action.reloadWindow", "title": "Reload" },
            { "command": "c.valid", "title": "Valid", "icon": { "dark": "dark.svg", "light": "light.svg" } }
        ] } }).into(),
    };
    let menu = menu(&[first, second]);
    let messages: Vec<_> = crate::perf::messages("test.commands").into_iter().map(|(severity, message)| format!("{severity:?}: {message}")).collect();
    assert_eq!(
        messages,
        [
            "Error: expected non-empty value.",
            "Error: property `command` is mandatory and must be of type `string`",
            "Error: property `title` is mandatory and must be of type `string` or `object`",
            "Error: property `title` is mandatory and must be of type `string`",
            "Error: properties `title.value` and `title.original` are mandatory and must be of type `string`",
            "Error: properties `shortTitle.value` and `shortTitle.original` are mandatory and must be of type `string`",
            "Error: property `precondition` can be omitted or must be of type `string`",
            "Error: property `category` is mandatory and must be of type `string`",
            "Error: property `icon` can be omitted or must be either a string or a literal like `{dark, light}`",
            "Info: Command `shared.run` already registered by First (test.first)",
            "Info: Command `workbench.action.reloadWindow` already registered",
        ]
    );
    let ids: Vec<_> = menu.iter().filter(|item| item.source.as_ref().is_some_and(|source| source.id == "test.commands")).map(|item| item.id.as_str()).collect();
    assert_eq!(ids, ["c.valid"]);
}

/// terminal.clipboard.contribution.ts registers Paste Selection, an f1 action, only on Linux: the palette lists it
/// and the Keyboard Shortcuts editor names it.
#[cfg(target_os = "linux")]
#[test]
fn linux_lists_paste_selection() {
    let menu = menu(&[]);
    let item = menu.iter().find(|item| item.id == "workbench.action.terminal.pasteSelection").expect("the palette lists Paste Selection");
    assert_eq!(item.label(), "Terminal: Paste Selection into Active Terminal");
    let paste = menu.iter().find(|item| item.id == "workbench.action.terminal.paste").unwrap();
    assert_eq!((format!("{:?}", item.when), format!("{:?}", item.precondition)), (format!("{:?}", paste.when), format!("{:?}", paste.precondition)), "shown and enabled as Paste");
    assert_eq!(reference_label("workbench.action.terminal.pasteSelection"), Some("Terminal: Paste Selection into Active Terminal"));
}

/// A reference title is a formatted message ("Show References" of viewsService's "Show {0}"): under a language
/// pack it keeps its argument, and no row shows a bare `{0}`.
#[test]
fn a_language_pack_fills_the_arguments_of_formatted_titles() {
    let _pack = crate::nls::test_pack::set(serde_json::json!({
        "vs/platform/action/common/actionCommonCategories": { "view": "Vis" },
        "vs/workbench/contrib/debug/browser/debugCommands": { "openLaunchJson": "Åpne '{0}'" },
        "vs/workbench/contrib/files/browser/explorerViewlet": { "explore": "Utforsker" },
        "vs/workbench/services/views/browser/viewsService": { "focus view": "Fokuser på visningen {0}", "show view": "Vis {0}" }
    }));
    let menu = menu(&[]);
    let label = |id: &str| menu.iter().find(|item| item.id == id).unwrap_or_else(|| panic!("{id}")).label();
    assert_eq!(label("workbench.view.extension.references-view"), "Vis: Vis References");
    assert_eq!(label("npm.focus"), "Utforsker: Fokuser på visningen NPM Scripts");
    assert_eq!(label("workbench.action.debug.configure"), "Åpne 'launch.json'");
    let bare: Vec<String> = menu.iter().map(MenuItem::label).filter(|label| label.contains("{0}")).collect();
    assert_eq!(bare, Vec::<String>::new());
}

// Typing "toggle word wrap" over the whole palette menu: each keystroke filters, scores and sorts every command.
// cargo gc test --release -p app -- --ignored command_palette_keystroke_time --nocapture
#[test]
#[ignore]
fn command_palette_keystroke_time() {
    let commands: Vec<CommandPick> = menu(&[]).iter().map(|item| CommandPick { id: item.id.clone(), label: strip_icons(&item.label()), alias: item.alias.clone(), category: item.category.clone(), description: item.description.clone() }).collect();
    let history = CommandsHistory::new(DEFAULT_HISTORY_LENGTH);
    let mut tf_idf = CommandsTfIdf::default();
    let query = "toggle word wrap";
    let start = std::time::Instant::now();
    for end in 1..=query.len() {
        command_picks(&commands, &query[..end], &history, &mut tf_idf);
    }
    let per_keystroke = start.elapsed() / query.len() as u32;
    println!("command palette, {} commands: {per_keystroke:?} per keystroke", commands.len());
    assert!(per_keystroke < std::time::Duration::from_millis(16), "{per_keystroke:?} per keystroke");
}

#[test]
fn editor_localization_preserves_actions_and_preconditions() {
    let context = std::collections::HashMap::from([("editorIsOpen".to_owned(), Value::Bool(true)), ("foldingEnabled".to_owned(), Value::Bool(true))]);
    let english = editor_action_picks(&context);
    let _pack = crate::nls::test_pack::set(serde_json::json!({
        "vs/editor/contrib/find/browser/findController": {"startFindAction": "Znajdź"},
        "vs/editor/contrib/folding/browser/folding": {"foldLevelAction.label": "Zwiń poziom {0}"}
    }));
    let localized = editor_action_picks(&context);
    assert!(english.iter().map(|p| &p.id).eq(localized.iter().map(|p| &p.id)));
    assert_eq!(localized.iter().find(|p| p.id == "actions.find").unwrap().label, "Znajdź");
    assert!(localized.iter().any(|p| p.label == "Zwiń poziom 3"));
    assert!(localized.iter().any(|p| p.label == "Fold"));
}

#[test]
fn command_separators_use_the_provider_keys_and_keep_command_ids() {
    let _pack = crate::nls::test_pack::set(serde_json::json!({
        "vs/platform/quickinput/browser/commandsQuickAccess": {
            "recentlyUsed": "ostatnio używane", "morecCommands": "inne polecenia", "suggested": "podobne polecenia"
        }
    }));
    let mut history = CommandsHistory::new(DEFAULT_HISTORY_LENGTH);
    history.push("undo");
    let entries = command_picks(&commands(), "", &history, &mut CommandsTfIdf::default());
    assert_eq!(labels(&entries)[..3], ["--ostatnio używane", "Undo", "--inne polecenia"]);
    let picks = [command("a", "Close Window", None), command("b", "Reopen Closed Editor", None), command("c", "Window: Zoom", None)];
    let entries = command_picks(&picks, "shut window", &history, &mut CommandsTfIdf::default());
    assert_eq!(ids(&entries), ["--- podobne polecenia", "a", "c"]);
}

#[test]
fn translated_command_tooltips_keep_the_original_only_in_search() {
    let _pack = crate::nls::test_pack::set(serde_json::json!({
        "vs/workbench/browser/parts/panel/panelActions": { "openAndClosePanel": "Pokaż lub ukryj panel" }
    }));
    let item = menu(&[]).into_iter().find(|item| item.id == "workbench.action.togglePanel").unwrap();
    let pick = CommandPick { id: item.id.clone(), label: item.label(), alias: None, category: item.category, description: item.description };
    assert!(tf_idf_chunk(&pick).ends_with("Pokaż lub ukryj panel (Open/Show and Close/Hide Panel)"));
    let entries = command_picks(&[pick], "", &CommandsHistory::new(DEFAULT_HISTORY_LENGTH), &mut CommandsTfIdf::default());
    assert!(matches!(&entries[0], PaletteEntry::Pick(pick) if pick.tooltip.as_deref() == Some("Pokaż lub ukryj panel")));
}

/// commandsQuickAccess.ts `commandAlias` and `showAlias`: a translated command is found by its English name too, which its
/// row shows below the label.
#[test]
fn a_translated_command_is_found_by_its_english_name() {
    let _pack = crate::nls::test_pack::set(serde_json::json!({
        "vs/platform/action/common/actionCommonCategories": { "view": "查看" },
        "vs/editor/contrib/folding/browser/folding": { "unfoldAction.label": "展开" }
    }));
    let menu = menu(&[extension(serde_json::json!({ "contributes": { "commands": [
        { "command": "ext.create", "title": { "value": "创建检查点", "original": "Create Checkpoint" }, "category": { "value": "Ext 检查点", "original": "Ext Checkpoints" } },
        { "command": "ext.pause", "title": { "value": "暂停", "original": "Pause" }, "category": "Ext" },
        { "command": "ext.plain", "title": "Plain", "category": { "value": "Ext 检查点", "original": "Ext Checkpoints" } }
    ] } }))]);
    let alias = |id: &str| menu.iter().find(|item| item.id == id).unwrap().alias.as_deref();
    assert_eq!((alias("ext.create"), alias("ext.pause"), alias("ext.plain")), (Some("Ext Checkpoints: Create Checkpoint"), Some("Ext: Pause"), None));
    assert_eq!(alias("workbench.action.togglePanel"), Some("View: Toggle Panel Visibility"), "a category alone may be translated");

    let commands = enabled_commands(&menu, &std::collections::HashMap::new(), &Commands::default());
    let found = |filter: &str| {
        let entries = command_picks(&commands, filter, &CommandsHistory::new(DEFAULT_HISTORY_LENGTH), &mut CommandsTfIdf::default());
        let PaletteEntry::Pick(pick) = &entries[0] else { panic!("a pick") };
        (pick.label.clone(), pick.detail.clone().unwrap_or_default(), pick.label_highlights.len(), pick.detail_highlights.len())
    };
    let row = |label_highlights, detail_highlights| ("Ext 检查点: 创建检查点".to_owned(), "Ext Checkpoints: Create Checkpoint".to_owned(), label_highlights, detail_highlights);
    assert_eq!(found("create checkpoint"), row(0, 1));
    assert_eq!(found("创建"), row(1, 0));

    let unfold = editor_action_picks(&std::collections::HashMap::from([("foldingEnabled".to_string(), Value::Bool(true))])).into_iter().find(|pick| pick.id == "editor.unfold").unwrap();
    assert_eq!((unfold.label.as_str(), unfold.alias.as_deref()), ("展开", Some("Unfold")));
}

#[test]
fn localized_focus_view_recovers_the_template_and_uses_the_view_scope() {
    let _pack = crate::nls::test_pack::set(serde_json::json!({
        "vs/workbench/services/views/browser/viewsService": { "focus view": "Fokus na widok {0}", "show view": "Pokaż {0}" },
        "vs/workbench/contrib/output/browser/output.contribution": { "output": "Dane wyjściowe" }
    }));
    assert_eq!(palette_text("workbench.panel.output.focus", None, "Focus on Output View"), "Fokus na widok Dane wyjściowe");
    assert_eq!(palette_text("workbench.view.extension.test", None, "Show Testing"), "Pokaż Testing");
    assert_eq!(palette_text("other", None, "Show Testing"), "Show Testing");
    assert_eq!(palette_text("extension.focus", None, "Focus on Output View"), "Fokus na widok Output");
    assert_eq!(palette_text("other", None, "Focus on Output View"), "Focus on Output View");
}
