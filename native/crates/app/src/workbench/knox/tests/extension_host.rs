// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The models, the tools and the exports of Knox, used by an extension in a real extension host.

use std::time::{Duration, Instant};

use exthost::Runtime;
use exthost::extension_management::UserExtensions;
use gpui::{TestAppContext, VisualTestContext};

use super::extensions::{KEY, extension, load_config, model, own_home, write_config, write_machine_id};
use super::*;
use crate::extension_host_start::{HostLaunch, HostProcess, HostStart};

struct Live(Fixture);

/// A window with Knox, its model, and an extension host that runs `vscode.knox` and the extension of the test. `None` as in [`own_home`].
fn start<'a>(test: &str, is_trusted: bool, cx: &'a mut TestAppContext) -> Option<(Live, &'a mut VisualTestContext)> {
    write_config(&own_home(&format!("{}::{test}", module_path!().split_once("::").unwrap().1))?, &model("Hi."));
    let (fixture, cx) = open_folder("live", Some("work"), cx);
    write_machine_id(&fixture.dir);
    std::fs::write(fixture.dir.join("work/a.txt"), "some text\n").unwrap();
    let folder = fixture.dir.join("live");
    let manifest = json!({
        "name": "live", "publisher": "test", "version": "1.0.0", "displayName": "Live One", "engines": { "vscode": "*" }, "main": "./extension.js",
        "activationEvents": ["onCommand:live.run"],
        "contributes": {
            "commands": [{ "command": "live.run", "title": "Run" }],
            "languageModelChatProviders": [{ "vendor": "acme", "displayName": "Acme" }],
            "textModelApiAssistProviders": [{ "vendor": "acme-of-2x", "displayName": "Acme" }],
            "languageModelTools": [{ "name": "acme_count", "displayName": "Count", "modelDescription": "Counts.", "inputSchema": { "type": "object" } }]
        }
    });
    let live = extension(&folder, manifest);
    let crate_folder = Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::copy(crate_folder.join("src/workbench/knox/tests/extension_host.js"), folder.join("extension.js")).unwrap();
    let checkout = crate_folder.join("../../..");
    let knox = exthost::scan::scan_extension(&checkout.join("extensions/builtin/knox"), true).unwrap();
    load_config(&fixture, cx);
    let _activated = fixture.workbench.update_in(cx, |workbench, window, cx| {
        workbench.workspace_trust.trust_flag().store(is_trusted, std::sync::atomic::Ordering::Relaxed);
        workbench.extensions = vec![knox.clone(), live.clone()];
        workbench.extensions_viewlet.builtins = vec![knox, live];
        workbench.extensions_viewlet.user = Some(UserExtensions::new(fixture.dir.join("extensions"), "1.151.0"));
        let (start, host) = HostStart::new(workbench.theme.kind, &workbench.languages);
        workbench.host = host;
        workbench.spawn_extension_host(start, HostLaunch { process: HostProcess::Runtime(Runtime::Bun), user_data: fixture.dir.join("user-data") }, None, window, cx)
    });
    Some((Live(fixture), cx))
}

impl Live {
    /// Runs a step of the extension. `press` is the button for each question; the questions come back with the answer.
    fn step(&self, cx: &mut VisualTestContext, step: &str, press: usize) -> (Value, Vec<String>) {
        let run = self.0.workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("live.run", vec![json!(step)], window, cx));
        let Outcome::Pending(mut answer) = run else { panic!("nobody has the command") };
        let mut questions = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            cx.run_until_parked();
            self.0.workbench.update(cx, |workbench, cx| {
                if let Some(shown) = workbench.dialogs.first() {
                    questions.push(format!("{}\n{}", shown.dialog.message, shown.dialog.detail.clone().unwrap_or_default()));
                    workbench.close_custom_dialog(press, cx);
                }
            });
            if let Some(result) = answer.try_recv().expect("the host runs") {
                let result = result.unwrap_or_else(|error| panic!("{step}: {error}"));
                eprintln!("{step}: {result} {questions:?}");
                assert!(!result.to_string().contains(KEY));
                return (result, questions);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("{step} did not end");
    }
}

#[gpui::test]
#[ignore = "starts the extension host: bun port/tools/build/build-exthost, then port/tools/checks/cargo-test -p app --ignored extension_host::"]
fn an_extension_talks_to_the_models_of_knox_and_of_others(cx: &mut TestAppContext) {
    let Some((live, cx)) = start("an_extension_talks_to_the_models_of_knox_and_of_others", true, cx) else { return };
    let (selected, questions) = live.step(cx, "select", 0);
    assert_eq!((&selected["ids"], &selected["of2x"], questions.len()), (&json!(["fake"]), &json!(["fake"]), 0), "{selected}");

    let (refused, questions) = live.step(cx, "refused", 1);
    assert!(refused["code"] == "NoPermissions" && questions.len() == 1 && questions[0].contains("'Live One'") && questions[0].contains("To test it"), "{refused} {questions:?}");
    let (sent, questions) = live.step(cx, "send", 0);
    assert_eq!((sent, questions.len()), (json!({ "text": "Hi.", "tokens": 2 }), 1));
    assert_eq!(live.step(cx, "send", 1).1.len(), 0, "the answer holds");

    assert_eq!(live.step(cx, "provide", 0).0, json!([["acme", "You said hi", 3], ["acme-of-2x", "You said hi", 3]]));
    let upstream = live.step(cx, "upstream", 0).0;
    assert_eq!((&upstream["stream"], &upstream["requestFails"][0], &upstream["streamFails"][0]), (&json!("Hello"), &json!(true), &json!(true)), "{upstream}");
    for (step, message) in [("blockedSync", "You have been blocked SYNC"), ("blockedAsync", "You have been blocked ASYNC")] {
        assert_eq!(upstream[step], json!([true, true, message]));
    }
    assert_eq!(live.step(cx, "sameAccess", 0).0, true);
    let names = live.step(cx, "names", 0).0;
    assert!(names.as_array().is_some_and(|names| names.len() == 10 && names.iter().all(|name| name[1] == true)), "{names}");
}

#[gpui::test]
#[ignore = "starts the extension host: bun port/tools/build/build-exthost, then port/tools/checks/cargo-test -p app --ignored extension_host::"]
fn an_extension_runs_the_tools_of_knox(cx: &mut TestAppContext) {
    let Some((live, cx)) = start("an_extension_runs_the_tools_of_knox", true, cx) else { return };
    let (ran, questions) = live.step(cx, "tools", 1);
    assert!(ran["read"].as_str().is_some_and(|text| text.contains("some text")) && ran["count"] == "4" && questions.is_empty(), "{ran} {questions:?}");
    let count = ran["tools"].as_array().unwrap().iter().filter(|tool| tool["tags"][0] == "knox").count();
    assert_eq!(count, knox_host::lm::tools().len());
    let (refused, questions) = live.step(cx, "run", 1);
    assert!(refused["name"] == "Canceled" && questions.len() == 1 && questions[0].contains("touch made"), "{refused} {questions:?}");
    assert!(!live.0.dir.join("work/made").exists());
    assert_eq!(live.step(cx, "run", 0).0, Value::Null);
    assert!(live.0.dir.join("work/made").exists());
}

#[gpui::test]
#[ignore = "starts the extension host: bun port/tools/build/build-exthost, then port/tools/checks/cargo-test -p app --ignored extension_host::"]
fn an_extension_uses_the_exports_of_knox_until_it_is_off(cx: &mut TestAppContext) {
    let Some((live, cx)) = start("an_extension_uses_the_exports_of_knox_until_it_is_off", true, cx) else { return };
    let (used, questions) = live.step(cx, "exports", 1);
    assert_eq!(questions, Vec::<String>::new());
    assert_eq!(used["names"], json!(["enabled", "onDidChangeEnablement", "getAPI", "registerCustomContextProvider", "agentMode"]));
    let methods = ["isAgentModeActive", "toggleAgentMode", "executeToolCall", "registerCustomContextProvider", "openChat", "newSession", "handleGuiMessage", "onDidChangeAgentMode", "onDidReceiveGuiMessage"];
    assert_eq!((&used["methods"], &used["enabled"], &used["before"]), (&json!(methods), &json!(true), &json!(true)));
    assert_eq!(used["version"]["message"], "No Knox API version 2 found.");
    assert!(used["items"][0]["content"].as_str().is_some_and(|text| text.contains("some text")), "{used}");
    assert!(used["refused"]["message"].as_str().is_some_and(|message| message.contains("config/addModel")), "{used}");

    let heard = live.step(cx, "heard", 0).0;
    let kinds: Vec<&str> = heard.as_array().unwrap().iter().filter_map(|heard| heard["messageType"].as_str()).collect();
    assert_eq!((&heard[0], kinds), (&json!(["agentMode", false]), vec!["focusKnoxInputWithoutClear", "newSession", "copyText"]), "{heard}");

    // The provider answers for the chat.
    let window = live.0.workbench.read_with(cx, |workbench, _| workbench.knox.window.clone().unwrap());
    let request = knox_types::protocol::core::GetContextItems { name: "tickets".into(), query: "login".into(), full_input: "fix it".into(), selected_code: Vec::new(), selected_model_title: "fake".into() };
    let asked = knox_host::runtime().spawn(async move { window.messenger.request(request).await });
    live.0.wait(cx, "the items", |_| asked.is_finished());
    let items = knox_host::runtime().block_on(asked).unwrap().unwrap();
    assert_eq!((items[0].name.as_str(), items[0].description.as_str()), ("T-1", "login"));
    assert_eq!(serde_json::from_str::<Value>(&items[0].content).unwrap(), json!({ "fullInput": "fix it", "selectedCode": [] }));

    live.0.workbench.update(cx, |workbench, cx| {
        workbench.workspace_trust.trust_flag().store(false, std::sync::atomic::Ordering::Relaxed);
        workbench.take_knox_from_extensions(cx);
    });
    cx.run_until_parked();
    let off = live.step(cx, "off", 0).0;
    assert_eq!((&off["enabled"], &off["open"]["message"], &off["models"], &off["tools"]), (&json!(false), &json!("Knox is off."), &json!(0), &json!(0)), "{off}");
    let heard = live.step(cx, "heard", 0).0;
    assert!(heard.as_array().unwrap().contains(&json!(["enabled", false])), "{heard}");
}

#[gpui::test]
#[ignore = "starts the extension host: bun port/tools/build/build-exthost, then port/tools/checks/cargo-test -p app --ignored extension_host::"]
fn without_trust_an_extension_finds_no_knox(cx: &mut TestAppContext) {
    let Some((live, cx)) = start("without_trust_an_extension_finds_no_knox", false, cx) else { return };
    assert_eq!(live.step(cx, "connectWithoutKnox", 0).0, json!({ "exports": "undefined", "models": 0, "tools": 0 }));
}
