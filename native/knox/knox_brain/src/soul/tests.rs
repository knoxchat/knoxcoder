// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The texts of 2.x: names of checkpoints, events, leaves and verdicts (`tests/fixtures/soul.json`).

use super::pointer::{self, Leaf};
use super::text::{self, Settled};
use super::{Event, Recorded, oracle, outcome, turn};
use crate::testing::{fixture, same_json as same};
use knox_types::ContextItem;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

fn read<T: DeserializeOwned + Default>(value: &Value) -> T {
    if value.is_null() { T::default() } else { T::deserialize(value).unwrap_or_else(|error| panic!("{error}: {value}")) }
}

fn leaf_of(value: &Value) -> Leaf {
    let text = |name: &str| value[name].as_str().unwrap_or_default().to_owned();
    Leaf {
        workspace_checkpoint_id: text("workspaceCheckpointId"),
        memory_checkpoint_id: value["memoryCheckpointId"].as_i64(),
        label: text("label"),
        session_id: text("sessionId"),
        files: read(&value["files"]),
        recipe_ids: read(&value["recipeIds"]),
    }
}

#[test]
fn texts_are_those_of_2x() {
    let all: Value = fixture("soul.json");
    let rows = |name: &str| all[name].as_array().unwrap().iter();
    let text = |row: &Value, name: &str| row[name].as_str().unwrap().to_owned();
    for row in rows("labels") {
        let (message, files) = (text(row, "message"), read::<Vec<String>>(&row["files"]));
        let ours = (turn::intent(&message), turn::common_folder(&files), turn::label(&message, &files));
        assert_eq!(ours, (text(row, "intent"), text(row, "folder"), text(row, "label")), "{row}");
    }
    // `knox_tools::patch` reads the patches.
    let patch_paths = |patch: &str| {
        let path = |line: &str| line.strip_prefix("*** Update File: ").or(line.strip_prefix("*** Add File: ")).map(str::to_owned);
        patch.lines().filter_map(path).collect()
    };
    for row in rows("calls") {
        same(text::files(&text(row, "tool"), &row["args"], patch_paths), &row["files"], "files of a call");
    }
    for row in rows("texts") {
        assert_eq!(text::event(&read::<Event>(&row["event"])), text(row, "text"));
    }
    for row in rows("settled") {
        let tool = |tool: &Value| {
            let text = |name: &str| tool[name].as_str().unwrap_or_default().to_owned();
            Settled { name: text("name"), status: text("status"), files: read(&tool["files"]), ok: tool["ok"].as_bool() }
        };
        let tools: Vec<_> = row["tools"].as_array().unwrap().iter().map(tool).collect();
        assert_eq!(text::settled_tools(&tools), text(row, "text"));
    }
    for row in rows("notices") {
        let rewound = (row["memoryRewound"] == true).then(|| row["memoryMessage"].as_str().unwrap_or_default());
        let notice = text::restore_notice("cp", row["description"].as_str(), &read::<Vec<String>>(&row["restoredFiles"]), rewound);
        assert_eq!(notice, text(row, "text"));
    }
    for row in rows("leaves") {
        let leaf = leaf_of(&row["leaf"]);
        assert_eq!(leaf.text(), text(row, "text"));
        same(leaf.metadata(), &row["metadata"], "metadata of a leaf");
        let metadata = row["metadata"].to_string();
        assert_eq!(Leaf::parse(&leaf.text(), Some(&metadata)), Some(leaf_of(&row["parsed"])));
        assert_eq!(Leaf::parse(&leaf.text(), None), Some(leaf_of(&row["fromText"])));
        assert_eq!(pointer::inject("[M1]", &leaf.workspace_checkpoint_id, &leaf.label), text(row, "inject"));
        assert!(pointer::is_leaf(&leaf.text(), Some(&metadata)) && !pointer::looks_like_dump(&leaf.text()));
    }
}

#[test]
fn verdicts_are_those_of_2x() {
    let all: Value = fixture("soul.json");
    let rows = |name: &str| all[name].as_array().unwrap().iter();
    for row in rows("oracles") {
        same(oracle::of_edit(&read::<Vec<ContextItem>>(&row["items"])), &row["verdict"], "verdict");
    }
    for row in rows("commands") {
        assert_eq!(json!(oracle::kind_of_command(row["command"].as_str().unwrap())), row["kind"], "{row}");
    }
    for row in rows("outcomes") {
        let found = outcome::of_turn(&read::<Vec<Recorded>>(&row["events"]), row["after"].as_i64().unwrap());
        let expected = &row["outcome"];
        assert_eq!((found.succeeded, found.is_corrected), (expected["turnSucceeded"].as_bool(), expected["userCorrected"] == true), "{row}");
    }
}
