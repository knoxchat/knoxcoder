// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which files a tool touched, and the texts that carry events to the model.

use super::Event;
use indexmap::IndexSet;
use knox_util::js;
use regex::Regex;
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::sync::LazyLock;

/// The arguments of a tool: an object, or the JSON of one. `None` for all else.
pub fn arguments(args: &Value) -> Option<Cow<'_, Map<String, Value>>> {
    match args {
        Value::Object(args) => Some(Cow::Borrowed(args)),
        Value::String(text) => match serde_json::from_str(text) {
            Ok(Value::Object(args)) => Some(Cow::Owned(args)),
            _ => None,
        },
        _ => None,
    }
}

/// The paths that a call names, so that nothing has to be read from what the assistant says. `patch_paths` reads the format
/// of `builtin_apply_patch`; a patch that it cannot read names none.
pub fn files(tool: &str, args: &Value, patch_paths: impl Fn(&str) -> Vec<String>) -> Vec<String> {
    let Some(args) = arguments(args) else { return Vec::new() };
    let text = |key: &str| args.get(key).and_then(Value::as_str);
    let mut found: Vec<String> = Vec::new();
    if tool == "builtin_apply_patch" {
        found.extend(patch_paths(text("patch").or_else(|| text("diff")).unwrap_or_default()));
    }
    let keys = ["filepath", "file_path", "target_file", "path", "outputPath", "output_path", "test_file_path", "directory_path", "target_directory"];
    found.extend(keys.into_iter().filter_map(text).map(Into::into));
    found.extend(args.get("paths").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(Into::into));
    let unique: IndexSet<_> = found.iter().map(|path| js::trim(path)).filter(|path| !path.is_empty()).collect();
    unique.into_iter().map(Into::into).collect()
}

/// An event as an episodic memory.
pub fn event(event: &Event) -> String {
    let part =
        |name: &str, value: &Option<String>| value.as_ref().filter(|value| !value.is_empty()).map_or_else(String::new, |value| format!(" {name}={value}"));
    let files = if event.files.is_empty() { "(no paths recorded)".into() } else { event.files.join(", ") };
    let (tool, checkpoint) = (part("tool", &event.tool_name), part("checkpoint_id", &event.workspace_checkpoint_id));
    js::trim(&format!("[soul {}]{tool}{checkpoint} ok={} files={files}\n{}", event.kind, event.ok, event.summary)).into()
}

/// Marks a result with the file checkpoint from before it. [`checkpoint_id`] reads it.
pub fn checkpoint_stamp(id: &str) -> String {
    format!("[soul checkpoint={id}]")
}

/// The first checkpoint that one of the texts is stamped with.
pub fn checkpoint_id<'a>(texts: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    static STAMP: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\[soul checkpoint=([^\s\]]+)\]"));
    texts.into_iter().find_map(|text| Some(STAMP.captures(text)?.get(1)?.as_str()))
}

/// A tool call that is over.
#[derive(Clone, Debug, Default)]
pub struct Settled {
    pub name: String,
    /// `done`, `canceled`, …
    pub status: String,
    pub files: Vec<String>,
    /// The status decides when absent.
    pub ok: Option<bool>,
}

/// The tools of a turn, for the memories that are made after it.
pub fn settled_tools(tools: &[Settled]) -> String {
    let line = |tool: &Settled| {
        let is_done = tool.status == "done";
        let name = if tool.name.is_empty() { "tool" } else { &tool.name };
        let ok = if tool.ok.unwrap_or(is_done) { "ok" } else { "fail" };
        let status = if is_done || tool.status.is_empty() { String::new() } else { format!(" status={}", tool.status) };
        let files = if tool.files.is_empty() { String::new() } else { format!(" files={}", tool.files[..tool.files.len().min(8)].join(", ")) };
        format!("\n- {name} {ok}{status}{files}")
    };
    if tools.is_empty() { String::new() } else { format!("## Tools this turn{}", tools.iter().map(line).collect::<String>()) }
}

/// Tells the model that files were put back, and whether its memory was.
pub fn restore_notice(checkpoint_id: &str, description: Option<&str>, files: &[String], rewound: Option<&str>) -> String {
    let named = match files.len() {
        0 => "(see checkpoint details)".into(),
        count if count > 20 => format!("{} (+{} more)", files[..20].join(", "), count - 20),
        _ => files.join(", "),
    };
    let memory = match rewound {
        Some(message) => js::trim(&format!("Working memory was rewound to this checkpoint. {message}")).to_owned(),
        None => format!(
            "Memory was not rewound. Use builtin_workspace_checkpoint action=restore checkpoint_id={checkpoint_id} rewind_memory=true if you also want working memory to match this disk state."
        ),
    };
    let description = description.filter(|text| !text.is_empty()).map_or_else(String::new, |text| format!(" ({text})"));
    format!(
        "## Workspace restore\nThe workspace was restored to checkpoint {checkpoint_id}{description}.\nRestored files: {named}\n{memory}\n\
         Do not assume later edits still exist. Re-read files before editing."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::soul::EventKind;
    use serde_json::json;

    #[test]
    fn a_call_names_its_files() {
        let none = |_: &str| Vec::new();
        assert_eq!(files("builtin_edit_file", &json!({ "filepath": "src/a.ts", "old_string": "x", "new_string": "y" }), none), ["src/a.ts"]);
        assert_eq!(files("builtin_edit_file", &json!(r#" {"path": " src/a.ts ", "paths": ["b.ts", "src/a.ts", 1, ""]} "#), none), ["src/a.ts", "b.ts"]);
        for args in [json!(null), json!(""), json!("[1]"), json!("{"), json!(["src/a.ts"]), json!({ "path": 1 })] {
            assert!(files("builtin_edit_file", &args, none).is_empty(), "{args}");
        }
        let patch = |text: &str| text.split(' ').map(Into::into).collect::<Vec<_>>();
        assert_eq!(files("builtin_apply_patch", &json!({ "patch": "src/b.ts src/a.ts" }), patch), ["src/b.ts", "src/a.ts"]);
        assert_eq!(files("builtin_apply_patch", &json!({ "diff": "src/b.ts" }), patch), ["src/b.ts"]);
        assert!(files("builtin_edit_file", &json!({ "patch": "src/b.ts" }), patch).is_empty());
    }

    #[test]
    fn an_event_as_text() {
        let edit = Event {
            kind: EventKind::ToolSuccess,
            tool_name: Some("builtin_edit_file".into()),
            files: vec!["src/a.ts".into()],
            workspace_checkpoint_id: Some("cp-1".into()),
            ok: true,
            summary: "replaced x".into(),
            ..Event::default()
        };
        assert_eq!(event(&edit), "[soul tool_success] tool=builtin_edit_file checkpoint_id=cp-1 ok=true files=src/a.ts\nreplaced x");
        assert_eq!(event(&Event::default()), "[soul tool_success] ok=false files=(no paths recorded)");
    }

    #[test]
    fn a_restore_is_told() {
        let notice = restore_notice("cp-1", Some("before edit"), &["src/a.ts".into()], None);
        assert_eq!(
            notice,
            "## Workspace restore\nThe workspace was restored to checkpoint cp-1 (before edit).\nRestored files: src/a.ts\n\
             Memory was not rewound. Use builtin_workspace_checkpoint action=restore checkpoint_id=cp-1 rewind_memory=true if you also want working memory to match this disk state.\n\
             Do not assume later edits still exist. Re-read files before editing."
        );
        let many: Vec<_> = (0..22).map(|n| format!("{n}.ts")).collect();
        let notice = restore_notice("cp-1", None, &many, Some("Trimmed 2 later episodic turns"));
        assert!(notice.contains("Working memory was rewound to this checkpoint. Trimmed 2 later episodic turns\n") && notice.contains("19.ts (+2 more)\n"));
        assert!(restore_notice("cp-1", None, &[], Some("")).contains("(see checkpoint details)\nWorking memory was rewound to this checkpoint.\n"));
    }

    #[test]
    fn a_stamp_is_read_back() {
        let stamp = checkpoint_stamp("cp-1");
        assert_eq!(checkpoint_id([stamp.as_str()]), Some("cp-1"));
        assert_eq!(checkpoint_id(["ok", &stamp, "[soul checkpoint=cp-2]"]), Some("cp-1"));
        assert_eq!(checkpoint_id(["ok"]), None);
    }

    #[test]
    fn tools_that_are_over() {
        let settled = |name: &str, status: &str, files: &[&str], ok| Settled {
            name: name.into(),
            status: status.into(),
            files: files.iter().map(ToString::to_string).collect(),
            ok,
        };
        assert_eq!(settled_tools(&[]), "");
        let tools = [
            settled("builtin_edit_file", "done", &["src/a.ts"], Some(true)),
            settled("builtin_run_terminal_command", "canceled", &[], Some(false)),
            settled("", "", &[], None),
        ];
        assert_eq!(
            settled_tools(&tools),
            "## Tools this turn\n- builtin_edit_file ok files=src/a.ts\n- builtin_run_terminal_command fail status=canceled\n- tool fail"
        );
    }
}
