// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::context::{CallOptions, Services, WebSearch};
use crate::registry;
use crate::testing::{MemoryIde, args, context, run};
use async_trait::async_trait;
use knox_types::{AgentPolicy, PolicyRule};
use knox_util::clock;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Deserialize)]
struct Row {
    tool: String,
    args: Value,
    files: BTreeMap<String, String>,
    #[serde(default)]
    diff: [Vec<String>; 2],
    #[serde(default)]
    web: bool,
    result: Vec<[String; 3]>,
    written: BTreeMap<String, String>,
}

struct Web;

#[async_trait]
impl WebSearch for Web {
    async fn search(&self, query: &str, _: usize) -> Result<Vec<ContextItem>> {
        Ok(vec![ContextItem::new("Hit", "", format!("about {query}")), ContextItem::new("Two", "", "x")])
    }
}

#[tokio::test]
async fn results_are_those_of_2x() {
    clock::set_for_test(Some(1_700_000_000_000));
    let rows: Vec<Row> = serde_json::from_str(include_str!("../../../fixtures/composites.json")).unwrap();
    for Row { tool, args: call, files, diff, web, mut result, written } in rows {
        let ide = MemoryIde::with([]);
        files.iter().for_each(|(uri, text)| ide.0.put(uri, text));
        *ide.0.diff.lock().unwrap() = diff;
        let web_search = web.then(|| Arc::new(Web) as Arc<dyn WebSearch>);
        let cx = ToolContext { services: Arc::new(Services { web_search, ..Services::default() }), ..context(ide.clone()) };
        let items = registry::find(&tool).unwrap().run(args(call.clone()), &cx).await.unwrap();
        let mut items: Vec<[String; 3]> = items.into_iter().map(|item| [item.name, item.description, item.content]).collect();

        // The search has a test of its own.
        if tool == "composite_investigate_bug" {
            items[0][2] = "SEARCH".into();
        }
        for item in &mut items {
            // Its message is longer than that of the stand-in.
            if item[0] == "Web Search" {
                item[2].truncate("Could not perform web search: ".len());
                item[2].push_str("The search service is not available");
            }
        }
        // 2.x called it a success when nothing had changed.
        if items.last().unwrap()[0] == "Not Modified" {
            assert!(written.is_empty() && result.last().unwrap()[0] == "Modification Complete");
            items.pop();
            result.pop();
        }
        assert_eq!(items, result, "{tool} {call}");
        for (uri, text) in &written {
            assert_eq!(ide.0.text(uri).as_ref(), Some(text), "{tool} {uri}");
        }
        let writes = ide.0.log().iter().filter(|line| line.starts_with("write ")).count();
        assert_eq!(writes, written.len(), "{tool} {call}");
    }
}

#[test]
fn replacements_are_those_of_javascript() {
    for (text, from, to, expected) in [
        ("ab ab", "(a)(b)", "$2$1", "ba ba"),
        ("a", "a", "$$1 $& $1 $", "$1 a $1 $"),
        ("ab", "(a)b", "$12-$01-$00", "a2-a-$00"),
        ("x", "(y)?x", "[$1]", "[]"),
        ("é1٣", r"\d", "n", "én٣"),
    ] {
        assert_eq!(replace_all(text, &pattern(from).unwrap(), to), expected, "{from} {to}");
    }
    assert!(pattern("(a").unwrap_err().to_string().starts_with("Invalid regular expression: /(a/: "));
}

/// The policy knows the tools that write by name, and a composite tool is not among them.
#[tokio::test]
async fn the_policy_counts_for_each_file() {
    let ide = MemoryIde::with([("file:///ws/secret/key.ts", "TODO password"), ("file:///ws/src/a.ts", "a")]);
    let mut cx = context(ide.clone());
    let paths = Some(vec![PolicyRule { pattern: "secret/**".into(), action: PolicyAction::Deny }]);
    cx.options = Arc::new(CallOptions { policy: Some(AgentPolicy { paths, ..AgentPolicy::default() }), ..CallOptions::default() });

    let edit = json!({"filepath": "secret/key.ts", "modification": {"type": "insert", "target": "T", "content": "x", "dryRun": true}});
    let error = run(&smart_edit::SmartEdit, edit, &cx).await.unwrap_err().to_string();
    assert!(error.contains("secret/**"), "{error}");

    let bug = json!({"bugDescription": "x", "affectedFiles": ["secret/key.ts", "/etc/hostname"]});
    let items = run(&investigate_bug::InvestigateBug, bug, &cx).await.unwrap();
    assert!(items[1].content.contains("secret/**") && !items[1].content.contains("TODO"), "{}", items[1].content);
    assert_eq!(items[2].description, "Could not analyze");

    let feature = json!({"featureName": "card", "description": "d", "targetDirectory": "secret"});
    let items = run(&implement_feature::ImplementFeature, feature, &cx).await.unwrap();
    assert_eq!(items.iter().filter(|item| item.name.starts_with("Failed: secret/card/") && item.content.contains("secret/**")).count(), 3);
    assert_eq!(ide.0.log(), [] as [String; 0]);
}

#[tokio::test]
async fn a_dry_run_of_a_feature_writes_nothing() {
    let ide = MemoryIde::with([("file:///ws/src/a.ts", "a")]);
    let cx = context(ide.clone());
    let call = |more: &str| {
        let mut call = json!({"featureName": "card", "description": "d", "generateDocs": false});
        call[more] = json!(more == "dryRun");
        call
    };
    let items = run(&implement_feature::ImplementFeature, call("dryRun"), &cx).await.unwrap();
    assert_eq!((items.last().unwrap().name.as_str(), ide.0.log().len()), ("Scaffold Plan", 0));
    let items = run(&implement_feature::ImplementFeature, call("generateTests"), &cx).await.unwrap();
    assert_eq!(items.last().unwrap().name, "Scaffolded: src/card/types.ts");
}
