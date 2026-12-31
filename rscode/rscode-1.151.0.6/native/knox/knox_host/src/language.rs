// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What Knox adds to the text editor through language providers (`host/lang-server`): "Ask Knox" at a problem, actions above
//! functions and classes, completions and links in `.prompt` files, links in `config.yaml`.

use crate::Editor;
use crate::editor::Provider;
use anyhow::Result;
use futures::FutureExt;
use knox_agent::edit::assist::{diagnostic_prompt, find_assist_targets};
use knox_types::{Position, ProblemSeverity, QuickActionConfig, Range};
use knox_util::{js, uri};
use serde_json::{Value, json};
use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::Arc;

/// How many files `@` offers.
const OFFERED_FILES: usize = 50;
pub const PROMPT_LANGUAGE: &str = "promptLanguage";
/// Lines around a problem that go to the chat with it.
const CONTEXT_LINES: u32 = 3;
/// `SymbolKind` of the functions, methods, constructors and classes that have actions.
const ACTION_KINDS: [u64; 4] = [4, 5, 8, 11];
/// What `@` means in a prompt when it is no file.
const MENTIONS: [&str; 19] = [
    "clipboard",
    "codebase",
    "commit",
    "currentFile",
    "debugger",
    "diff",
    "docs",
    "file",
    "folder",
    "memory",
    "open",
    "os",
    "problems",
    "repo-map",
    "search",
    "terminal",
    "tree",
    "url",
    "web",
];
/// The ones the completions offer, with what each stands for.
const OFFERED_MENTIONS: [(&str, &str); 7] = [
    ("terminal", "Terminal content"),
    ("tree", "Workspace file tree"),
    ("open", "All open files"),
    ("os", "Operating system information"),
    ("problems", "Problems in current file"),
    ("currentFile", "Current file"),
    ("repo-map", "Your codebase file structure"),
];
/// Longer files have no lenses for edits.
const MAX_ASSISTED_UNITS: usize = 400_000;
const MAX_PROBLEM_LENSES: usize = 5;
/// Lines around an error that may change with it.
const FIX_LINES: u32 = 2;
const PROMPT_KEYS: [(&str, &str); 3] =
    [("name", "Prompt template name"), ("description", "Description of what this prompt template does"), ("version", ".prompt file version: 2")];

/// The numbers of `CompletionItemKind` in the extension host protocol.
mod kind {
    pub const FIELD: u64 = 3;
    pub const PROPERTY: u64 = 9;
    pub const FILE: u64 = 20;
}

fn provider<F>(
    method: &'static str,
    args: Vec<Value>,
    editor: Arc<dyn Editor>,
    answer: impl Fn(Arc<dyn Editor>, Vec<Value>) -> F + Send + Sync + 'static,
) -> Provider
where
    F: Future<Output = Result<Value>> + Send + 'static,
{
    Provider { method, args, follows_problems: false, answer: Arc::new(move |_, args| answer(editor.clone(), args).boxed()) }
}

pub(crate) fn selector(language: &str) -> Value {
    json!([{ "$serialized": true, "language": language }])
}

/// A URI of the protocol as text.
pub(crate) fn text_of_uri(components: &Value) -> String {
    let part = |name: &str| components[name].as_str().unwrap_or_default();
    match part("scheme") {
        "file" => uri::editor_uri(Path::new(&components["fsPath"].as_str().map_or_else(|| part("path").to_owned(), str::to_owned))),
        scheme => format!("{scheme}:{}{}", if part("authority").is_empty() { String::new() } else { format!("//{}", part("authority")) }, part("path")),
    }
}

/// The range of the protocol, whose lines and columns count from 1.
fn span(range: &Range) -> Value {
    json!({
        "startLineNumber": range.start.line + 1,
        "startColumn": range.start.character + 1,
        "endLineNumber": range.end.line + 1,
        "endColumn": range.end.character + 1,
    })
}

fn line_of(range: &Value, field: &str) -> u32 {
    (range[field].as_u64().unwrap_or(1) as u32).saturating_sub(1)
}

/// The light bulb's "Ask Knox" at a problem: `knoxchat.quickFix` with the lines around it and the message.
pub fn ask_knox(editor: Arc<dyn Editor>) -> Provider {
    provider(
        "$registerCodeActionSupport",
        vec![selector("*"), json!({ "providedKinds": ["quickfix"] }), json!("Knox"), json!("vscode.knox"), json!(false)],
        editor,
        |editor, args| async move {
            let none = json!({ "cacheId": 0, "actions": [] });
            if editor.setting("knoxchat.disableQuickFix") == true {
                return Ok(none);
            }
            let file = text_of_uri(&args[1]);
            let (first, last) = (line_of(&args[2], "startLineNumber"), line_of(&args[2], "endLineNumber"));
            let problems = editor.problems(Some(&file)).await?;
            let Some(problem) = problems.iter().find(|problem| problem.range.start.line <= last && first <= problem.range.end.line) else { return Ok(none) };
            let lines = editor.document_text(&file).await?.map_or(0, |text| text.split('\n').count() as u32);
            let around = around(first, last, lines);
            let command = json!({ "id": "knoxchat.quickFix", "title": "Knox Quick Fix", "arguments": [around, problem.message] });
            Ok(json!({ "cacheId": 0, "actions": [{ "title": "Ask Knox", "kind": "quickfix", "isPreferred": false, "command": command }] }))
        },
    )
}

/// Whether completions should show by themselves after an edit of a `.prompt` file: a new line of its header.
pub fn starts_prompt_key(text: &str, line: usize, column: usize) -> bool {
    let end = text.split('\n').position(|line| js::trim(line) == "---");
    column == 0 && end.is_none_or(|end| line < end) && text.split('\n').nth(line).is_some_and(|line| js::trim(line).is_empty())
}

fn around(first: u32, last: u32, lines: u32) -> Range {
    let at = |line: u32| Position { line, character: 0 };
    Range { start: at(first.saturating_sub(CONTEXT_LINES)), end: at((last + CONTEXT_LINES).min(lines)) }
}

/// Actions above each function and class of the top two levels, when `knoxchat.enableQuickActions` is on: `custom` ones of
/// the config, or "Knox".
pub fn quick_actions(editor: Arc<dyn Editor>, custom: Vec<QuickActionConfig>) -> Provider {
    provider("$registerCodeLensSupport", vec![selector("*"), Value::Null], editor, move |editor, args| {
        let custom = custom.clone();
        async move {
            if editor.setting("knoxchat.enableQuickActions") != true {
                return Ok(json!({ "cacheId": 0, "lenses": [] }));
            }
            let symbols = editor.language_command("_executeDocumentSymbolProvider", &text_of_uri(&args[1]), None).await?;
            let top: Vec<&Value> = symbols.as_array().into_iter().flatten().collect();
            let children = top.iter().filter_map(|symbol| symbol["children"].as_array()).flatten();
            let ranges = top.iter().copied().chain(children).filter(|symbol| symbol["kind"].as_u64().is_some_and(|kind| ACTION_KINDS.contains(&kind)));
            let ranges = ranges.map(|symbol| &symbol["range"]).filter(|range| range["startLineNumber"] != range["endLineNumber"]);
            let lenses: Vec<Value> = ranges.flat_map(|range| actions(range, &custom)).collect();
            Ok(json!({ "cacheId": 0, "lenses": lenses }))
        }
    })
}

fn actions(range: &Value, custom: &[QuickActionConfig]) -> Vec<Value> {
    let place = Range {
        start: Position { line: line_of(range, "startLineNumber"), character: line_of(range, "startColumn") },
        end: Position { line: line_of(range, "endLineNumber"), character: line_of(range, "endColumn") },
    };
    let lens = |id: &str, title: &str, arguments: Value| json!({ "range": range, "command": { "id": id, "title": title, "arguments": arguments } });
    if custom.is_empty() {
        return vec![lens("knoxchat.defaultQuickAction", "Knox", json!([{ "range": place }]))];
    }
    let command =
        |action: &QuickActionConfig| if action.send_to_chat { "knoxchat.customQuickActionSendToChat" } else { "knoxchat.customQuickActionStreamInlineEdit" };
    custom.iter().map(|action| lens(command(action), &action.title, json!([action.prompt, place]))).collect()
}

/// Edits in an empty file, at functions without a body, at TODO comments and at errors (`EditAssistCodeLensProvider.ts`).
/// Each shows its change to accept or reject.
pub fn edit_assists(editor: Arc<dyn Editor>) -> Provider {
    let answer = |editor: Arc<dyn Editor>, args: Vec<Value>| async move {
        let uri = text_of_uri(&args[1]);
        let Some(document) = editor.excerpt(&uri, 0..u32::MAX, MAX_ASSISTED_UNITS).await? else { return Ok(json!({ "cacheId": 0, "lenses": [] })) };
        let targets = find_assist_targets(&document.lines.join("\n"), &document.language).into_iter();
        let found = targets.map(|target| {
            let [line, start, end] = [target.lens_line, target.start_line, target.end_line].map(|line| line as u32);
            assist_lens(&uri, target.title, line, start..=end, &target.prompt)
        });
        let last_line = (document.lines.len() as u32).saturating_sub(1);
        let problems = editor.problems(Some(&uri)).await?;
        let errors = problems.iter().filter(|problem| matches!(problem.severity, None | Some(ProblemSeverity::Error))).take(MAX_PROBLEM_LENSES);
        let fixes = errors.map(|error| {
            let (start, end) = (error.range.start.line, error.range.end.line);
            let lines = start.saturating_sub(FIX_LINES)..=(end + FIX_LINES).min(last_line);
            assist_lens(&uri, "Knox: Fix this error", start, lines, &diagnostic_prompt(&error.message))
        });
        Ok(json!({ "cacheId": 0, "lenses": found.chain(fixes).collect::<Vec<_>>() }))
    };
    let selector = json!([{ "scheme": "file", "language": "*" }]);
    Provider { follows_problems: true, ..provider("$registerCodeLensSupport", vec![selector, Value::Null], editor, answer) }
}

fn assist_lens(uri: &str, title: &str, line: u32, lines: RangeInclusive<u32>, prompt: &str) -> Value {
    let edit = json!({ "uri": uri, "startLine": lines.start(), "endLine": lines.end(), "prompt": prompt });
    let start = Position { line, character: 0 };
    json!({ "range": span(&Range { start, end: start }), "command": { "id": "knox.editAssist.run", "title": title, "arguments": [edit] } })
}

/// `@` in a `.prompt` file: what the chat knows by name, then the files that match what follows, else the open ones.
pub fn prompt_mentions(editor: Arc<dyn Editor>) -> Provider {
    provider(
        "$registerCompletionsProvider",
        vec![selector(PROMPT_LANGUAGE), json!(["@"]), json!(false), json!({ "value": "vscode.knox" })],
        editor,
        |editor, args| async move {
            let Some(before) = before_cursor(&*editor, &args).await? else { return Ok(Value::Null) };
            let word = before.rsplit(' ').next().unwrap_or_default();
            let Some((_, typed)) = word.rsplit_once('@') else { return Ok(Value::Null) };
            let mut found = if js::trim(typed).is_empty() { Vec::new() } else { editor.find_files(js::trim(typed), OFFERED_FILES).await? };
            if found.is_empty() {
                found = editor.tabs().await?.into_iter().flatten().map(|tab| tab.uri).collect();
            }
            let folders: Vec<String> = editor.workspace_folders().await?.iter().map(|folder| uri::editor_uri(folder)).collect();
            let offered = OFFERED_MENTIONS.iter().map(|(label, detail)| json!({ "a": label, "b": kind::FIELD, "c": detail, "e": "..." }));
            let files = found.iter().map(|file| {
                let relative = uri::find_in_dirs(file, &folders).map_or_else(|_| uri::basename(file), |found| found.relative_path_or_basename);
                json!({ "a": uri::basename(file), "b": kind::FILE, "c": uri::last_path_parts(&relative, 2), "h": relative })
            });
            Ok(completions(&args[2], &before, typed, offered.chain(files).collect()))
        },
    )
}

/// The keys of a `.prompt` file's header.
pub fn prompt_keys(editor: Arc<dyn Editor>) -> Provider {
    let letters: Vec<String> = ('a'..='z').map(String::from).collect();
    provider(
        "$registerCompletionsProvider",
        vec![selector(PROMPT_LANGUAGE), json!(letters), json!(false), json!({ "value": "vscode.knox" })],
        editor,
        |editor, args| async move {
            let text = editor.document_text(&text_of_uri(&args[1])).await?.unwrap_or_default();
            let line = args[2]["lineNumber"].as_u64().unwrap_or(1) as usize - 1;
            // Without its end there is no header yet.
            let in_header = text.contains("---") && text.split('\n').position(|line| js::trim(line) == "---").is_none_or(|end| line < end);
            let Some(before) = before_cursor(&*editor, &args).await?.filter(|before| in_header && !before.contains(':')) else { return Ok(Value::Null) };
            let word = before.rsplit(|c: char| !c.is_alphanumeric()).next().unwrap_or_default();
            let items = PROMPT_KEYS.iter().map(|(key, about)| json!({ "a": key, "b": kind::PROPERTY, "d": { "value": about }, "h": format!("{key}: ") }));
            Ok(completions(&args[2], &before, word, items.collect()))
        },
    )
}

/// The text of the line before the position of a completion request.
async fn before_cursor(editor: &dyn Editor, args: &[Value]) -> Result<Option<String>> {
    let (line, column) = (args[2]["lineNumber"].as_u64().unwrap_or(1) as usize, args[2]["column"].as_u64().unwrap_or(1) as usize);
    let text = editor.document_text(&text_of_uri(&args[1])).await?;
    Ok(text.as_deref().and_then(|text| text.split('\n').nth(line - 1)).map(|text| js::truncate(text, column - 1).to_owned()))
}

/// `ISuggestResultDto`; the items replace `typed`, which ends at the cursor.
fn completions(position: &Value, before: &str, typed: &str, items: Vec<Value>) -> Value {
    let range = json!({
        "startLineNumber": position["lineNumber"],
        "startColumn": js::len(before) - js::len(typed) + 1,
        "endLineNumber": position["lineNumber"],
        "endColumn": position["column"],
    });
    json!({ "a": { "insert": range, "replace": range }, "b": items, "d": 0 })
}

/// The files that a `.prompt` file mentions with `@`.
pub fn prompt_links(editor: Arc<dyn Editor>) -> Provider {
    provider("$registerDocumentLinkProvider", vec![selector(PROMPT_LANGUAGE), json!(false)], editor, |editor, args| async move {
        let file = text_of_uri(&args[1]);
        let text = editor.document_text(&file).await?.unwrap_or_default();
        let mut folders = editor.workspace_folders().await?;
        if args[1]["scheme"] == "file" {
            folders.insert(0, uri::to_path(&file).parent().unwrap_or(Path::new("/")).to_owned());
        }
        let mut links = Vec::new();
        for (line, content) in text.split('\n').enumerate() {
            for (start, end, name) in mentioned_files(content) {
                let target = folders.iter().map(|folder| folder.join(name)).find(|path| path.exists());
                if let Some(target) = target {
                    links.push(link(line, start, end, &uri::editor_uri(&target)));
                }
            }
        }
        Ok(json!({ "links": links }))
    })
}

/// The `@path`s of a line that name neither a built-in mention nor a URL: start, end and path. A line anchor after the path
/// belongs to the link, not to the path.
fn mentioned_files(line: &str) -> impl Iterator<Item = (usize, usize, &str)> {
    line.match_indices('@').filter_map(|(at, _)| {
        let token = &line[at + 1..];
        let token = &token[..token.find(|c: char| c == '@' || js::is_space(c)).unwrap_or(token.len())];
        let path = token.split(['?', '#']).next().unwrap_or_default();
        let is_url = token.split_once("://").is_some_and(|(scheme, _)| {
            scheme.starts_with(|c: char| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
        });
        (!path.is_empty() && !is_url && !MENTIONS.contains(&path)).then(|| (js::len(&line[..at]), js::len(&line[..at + 1 + token.len()]), path))
    })
}

fn link(line: usize, start: usize, end: usize, url: &str) -> Value {
    let at = |character: usize| Position { line: line as u32, character: character as u32 };
    json!({ "range": span(&Range { start: at(start), end: at(end) }), "url": url })
}

/// `uses: owner/name` in YAML opens its page.
pub fn config_links(editor: Arc<dyn Editor>) -> Provider {
    provider("$registerDocumentLinkProvider", vec![selector("yaml"), json!(false)], editor, |editor, args| async move {
        let text = editor.document_text(&text_of_uri(&args[1])).await?.unwrap_or_default();
        let links: Vec<Value> = text
            .split('\n')
            .enumerate()
            .filter_map(|(index, line)| {
                let slug = used_block(line)?;
                let start = js::len(&line[..line.find(slug)?]);
                Some(link(index, start, start + js::len(slug), &format!("https://knoxos.com/{slug}")))
            })
            .collect();
        Ok(json!({ "links": links }))
    })
}

/// The slug of `- uses: slug`, also in a comment.
fn used_block(line: &str) -> Option<&str> {
    let rest = js::trim(line);
    let rest = js::trim(rest.strip_prefix('#').unwrap_or(rest)).strip_prefix('-')?;
    Some(js::trim(js::trim(rest).strip_prefix("uses:")?)).filter(|slug| !slug.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::Tab;
    use crate::testing::FakeEditor;
    use knox_types::Problem;
    use std::sync::Mutex;

    const FILE: &str = "file:///w/a.prompt";

    fn editor(text: &str) -> FakeEditor {
        FakeEditor { documents: Mutex::new([(FILE.to_owned(), text.to_owned())].into()), folders: vec!["/w".into()], ..Default::default() }
    }

    fn document() -> Value {
        json!({ "scheme": "file", "authority": "", "path": "/w/a.prompt" })
    }

    async fn ask(provider: Provider, place: Value) -> Value {
        (provider.answer)("$provide", vec![json!(1), document(), place]).await.unwrap()
    }

    fn at(line: u32, character: u32) -> Position {
        Position { line, character }
    }

    #[test]
    fn a_question_takes_three_lines_around_the_problem() {
        let range = |first, last| Range { start: at(first, 0), end: at(last, 0) };
        assert_eq!(around(10, 12, 40), range(7, 15));
        assert_eq!(around(0, 0, 2), range(0, 2));
        assert_eq!(around(8, 9, 10), range(5, 10));
    }

    #[tokio::test]
    async fn ask_knox_shows_at_a_problem() {
        let selection = |line: u32| json!({ "startLineNumber": line, "startColumn": 2, "endLineNumber": line, "endColumn": 2 });
        let problem =
            Problem { filepath: FILE.into(), range: Range { start: at(4, 0), end: at(5, 3) }, message: "Cannot find name 'foo'".into(), severity: None };
        let mut fake = editor(&"\n".repeat(19));
        fake.problems = vec![problem];
        let fake = Arc::new(fake);
        let answer = ask(ask_knox(fake.clone()), selection(5)).await;
        let action = &answer["actions"][0];
        assert_eq!((&action["title"], &action["kind"], &action["isPreferred"]), (&json!("Ask Knox"), &json!("quickfix"), &json!(false)));
        let arguments = json!([Range { start: at(1, 0), end: at(7, 0) }, "Cannot find name 'foo'"]);
        assert_eq!(action["command"], json!({ "id": "knoxchat.quickFix", "title": "Knox Quick Fix", "arguments": arguments }));
        assert_eq!(ask(ask_knox(fake), selection(9)).await["actions"], json!([]));

        let mut off = editor("");
        off.settings.lock().unwrap().insert("knoxchat.disableQuickFix", json!(true));
        off.problems = vec![Problem { filepath: FILE.into(), ..Default::default() }];
        assert_eq!(ask(ask_knox(Arc::new(off)), selection(1)).await["actions"], json!([]));
    }

    #[tokio::test]
    async fn quick_actions_are_above_functions_of_two_levels() {
        let range = |first: u32, last: u32| json!({ "startLineNumber": first, "startColumn": 1, "endLineNumber": last, "endColumn": 2 });
        let symbol = |kind: u32, first, last, children: Value| json!({ "name": "x", "kind": kind, "range": range(first, last), "children": children });
        let inner = symbol(5, 3, 5, json!([symbol(11, 4, 5, json!([]))]));
        let symbols = json!([symbol(4, 1, 9, json!([inner, symbol(5, 7, 7, json!([]))])), symbol(12, 10, 12, json!([]))]);
        let fake = |on: bool| {
            let mut fake = editor("");
            fake.language.insert("_executeDocumentSymbolProvider", symbols.clone());
            fake.settings.lock().unwrap().insert("knoxchat.enableQuickActions", json!(on));
            Arc::new(fake)
        };
        let lenses = ask(quick_actions(fake(true), Vec::new()), Value::Null).await["lenses"].clone();
        let lines: Vec<_> = lenses.as_array().unwrap().iter().map(|lens| lens["range"]["startLineNumber"].as_u64().unwrap()).collect();
        assert_eq!(lines, [1, 3]);
        assert_eq!(
            lenses[1]["command"],
            json!({ "id": "knoxchat.defaultQuickAction", "title": "Knox", "arguments": [{ "range": Range { start: at(2, 0), end: at(4, 1) } }] })
        );

        let action = |title: &str, send_to_chat| QuickActionConfig { title: title.into(), prompt: "Do it".into(), send_to_chat };
        let lenses = ask(quick_actions(fake(true), vec![action("Docstring", false), action("Explain", true)]), Value::Null).await["lenses"].clone();
        let commands: Vec<_> = lenses.as_array().unwrap()[..2].iter().map(|lens| lens["command"]["id"].as_str().unwrap()).collect();
        assert_eq!(commands, ["knoxchat.customQuickActionStreamInlineEdit", "knoxchat.customQuickActionSendToChat"]);
        assert_eq!(lenses[0]["command"]["arguments"][0], "Do it");
        assert_eq!(ask(quick_actions(fake(false), Vec::new()), Value::Null).await["lenses"], json!([]));
    }

    #[tokio::test]
    async fn gaps_and_errors_offer_an_edit() {
        let at = |line: u32| Range { start: Position { line, character: 2 }, end: Position { line, character: 5 } };
        let problem = |line: u32, severity| Problem { filepath: FILE.into(), range: at(line), message: "no field `x`".into(), severity };
        let problems = vec![problem(4, Some(ProblemSeverity::Error)), problem(3, Some(ProblemSeverity::Warning))];
        let text = "fn a() {\n    todo!()\n}\n// one\nlet y = b.x;\n";
        let editor = FakeEditor { problems, ..editor(text) };
        let provider = edit_assists(Arc::new(editor));
        assert!(provider.follows_problems);
        let answer = ask(provider, document()).await;
        let lenses: Vec<_> =
            answer["lenses"].as_array().unwrap().iter().map(|lens| (lens["range"]["startLineNumber"].as_u64().unwrap(), lens["command"].clone())).collect();
        assert_eq!(lenses.iter().map(|(line, _)| *line).collect::<Vec<_>>(), [1, 5]);
        assert_eq!(lenses[1].1["title"], "Knox: Fix this error");
        let edit = &lenses[1].1["arguments"][0];
        assert_eq!((&edit["uri"], &edit["startLine"], &edit["endLine"]), (&json!(FILE), &json!(2), &json!(5)), "the file ends there");
        assert_eq!(edit["prompt"], "Fix this problem with a minimal change: no field `x`");
        let editor = FakeEditor { documents: Mutex::new([(FILE.to_owned(), "x".repeat(MAX_ASSISTED_UNITS + 1))].into()), ..Default::default() };
        assert_eq!(ask(edit_assists(Arc::new(editor)), document()).await["lenses"], json!([]));
    }

    #[test]
    fn mentions_of_files_are_no_names_and_no_urls() {
        let found = |line: &'static str| mentioned_files(line).collect::<Vec<_>>();
        assert_eq!(found("Use @file and @problems then @src/app.ts"), [(29, 40, "src/app.ts")]);
        assert_eq!(found("ä𝄞 @lib/util.ts#L3 please"), [(4, 19, "lib/util.ts")]);
        assert_eq!(found("Docs at @https://knoxos.com/x, @docs?q=1 @"), []);
    }

    #[tokio::test]
    async fn an_at_sign_offers_names_and_files() {
        let mut fake = editor("---\nSee @ut now");
        fake.files = vec!["file:///w/src/lib/util.rs".into()];
        fake.tabs = vec![vec![Tab { uri: "file:///w/open.rs".into(), pinned: false }]];
        let fake = Arc::new(fake);
        let place = |column: u32| json!({ "lineNumber": 2, "column": column });
        let answer = ask(prompt_mentions(fake.clone()), place(8)).await;
        let items = answer["b"].as_array().unwrap();
        assert_eq!(items.len(), 8);
        assert_eq!(items[7], json!({ "a": "util.rs", "b": 20, "c": "lib/util.rs", "h": "src/lib/util.rs" }));
        assert_eq!((&answer["a"]["insert"]["startColumn"], &answer["a"]["insert"]["endColumn"]), (&json!(6), &json!(8)));
        let answer = ask(prompt_mentions(fake.clone()), place(6)).await;
        assert_eq!(answer["b"][7]["h"], "open.rs", "nothing typed yet");
        assert_eq!(ask(prompt_mentions(fake), place(4)).await, Value::Null);
    }

    #[tokio::test]
    async fn header_keys_are_offered_before_the_line_that_ends_it() {
        let place = |line: u32, column: u32| json!({ "lineNumber": line, "column": column });
        let keys = |text: &str| prompt_keys(Arc::new(editor(text)));
        let answer = ask(keys("na\n---\nna"), place(1, 3)).await;
        assert_eq!(answer["b"][0], json!({ "a": "name", "b": 9, "d": { "value": "Prompt template name" }, "h": "name: " }));
        assert_eq!(ask(keys("na\n---\nna"), place(3, 3)).await, Value::Null);
        assert_eq!(ask(keys("name: d\n---"), place(1, 8)).await, Value::Null);
        assert_eq!(ask(keys("na"), place(1, 3)).await, Value::Null);
    }

    #[test]
    fn a_new_line_in_the_header_shows_the_keys() {
        assert!(starts_prompt_key("name: a\n\n---\n", 1, 0));
        assert!(!starts_prompt_key("name: a\n\n---\n", 0, 0));
        assert!(!starts_prompt_key("name: a\n  \n---\n", 1, 2));
        assert!(!starts_prompt_key("name: a\n---\n\n", 2, 0));
    }

    #[tokio::test]
    async fn prompt_files_link_to_files_that_are_there() {
        let dir = knox_util::testing::TempDir::new("prompt-links");
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/a.rs"), "").unwrap();
        let mut fake = editor("See @src/a.rs and @src/b.rs");
        fake.folders = vec![dir.path().to_owned()];
        let links = ask(prompt_links(Arc::new(fake)), Value::Null).await["links"].clone();
        let range = json!({ "startLineNumber": 1, "startColumn": 5, "endLineNumber": 1, "endColumn": 14 });
        assert_eq!(links, json!([{ "range": range, "url": uri::editor_uri(&dir.path().join("src/a.rs")) }]));
    }

    #[tokio::test]
    async fn blocks_of_the_config_link_to_their_page() {
        let links =
            ask(config_links(Arc::new(editor("name: Knox\n  - uses: acme/tools\n  # - uses: other/block \n  - uses:   "))), Value::Null).await["links"].clone();
        let range = json!({ "startLineNumber": 2, "startColumn": 11, "endLineNumber": 2, "endColumn": 21 });
        assert_eq!(links[0], json!({ "range": range, "url": "https://knoxos.com/acme/tools" }));
        assert_eq!(links[1]["url"], "https://knoxos.com/other/block");
        assert_eq!(links.as_array().unwrap().len(), 2);
    }
}
