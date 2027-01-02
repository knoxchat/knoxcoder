// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What other extensions can do with Knox, seen from the extension host's end of the window: `vscode.lm`, the commands that run a tool and
//! the commands behind the exports of `vscode.knox`. `extension_host.rs` does the same with a real host.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::pin::pin;
use std::process::Command;
use std::sync::mpsc::Receiver;
use std::task::{Context as TaskContext, Poll, Waker};
use std::time::{Duration, Instant};

use exthost::rpc::WITH_BUFFERS_KEY;
use exthost::session::ForwardedRequest;
use gpui::{TestAppContext, VisualTestContext, px};
use knox_types::protocol::core::ConfigUpdateSharedConfig;
use knox_util::testing::TempDir;

use super::*;
use crate::host_sync::{HostMessage, HostSync};

/// Set in the process that a test starts for itself.
const OWN_HOME: &str = "KNOX_TEST_OWN_HOME";
/// Stands for a key of the user's, and may be in nothing that goes to the host.
pub(super) const KEY: &str = "sk-knox-fixture-secret";
const TERMINAL: &str = "builtin_run_terminal_command";
/// Makes a file in every shell.
const MAKE: &str = "echo made > made";
/// Windows needs seconds to refuse a connection, and a model is asked again.
const PATIENCE: Duration = Duration::from_secs(30);

/// A model on this machine that answers everything with `text`. Its address.
pub(super) fn model(text: &'static str) -> String {
    format!("http://{}/v1", serve(text, None))
}

/// The same, or a proxy in front of it that takes only this `Proxy-Authorization`.
fn serve(text: &'static str, login: Option<&'static str>) -> std::net::SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut request = BufReader::new(stream.try_clone().unwrap());
            let (mut first, mut line, mut length, mut has_login) = (String::new(), String::new(), 0, login.is_none());
            let _ = request.read_line(&mut first);
            while request.read_line(&mut line).is_ok_and(|read| read > 2) {
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                has_login |= login.is_some_and(|login| line.split_once(": ").is_some_and(|(name, value)| name.eq_ignore_ascii_case("proxy-authorization") && value.trim() == login));
                line.clear();
            }
            let _ = request.read_exact(&mut vec![0; length]);
            if !has_login {
                let _ = write!(stream, "HTTP/1.1 407 Log In\r\nproxy-authenticate: Basic realm=\"office\"\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                continue;
            }
            let chunk = json!({ "id": "x", "object": "chat.completion.chunk", "created": 0, "model": "fake", "choices": [{ "index": 0, "delta": { "role": "assistant", "content": text } }] });
            let (status, kind, body) = if first.starts_with("POST") { ("200 OK", "text/event-stream", format!("data: {chunk}\n\ndata: [DONE]\n\n")) } else { ("404 Not Found", "application/json", "{}".to_owned()) };
            let _ = write!(stream, "HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        }
    });
    address
}

/// The home folder of Knox for a test that needs its config. Knox works on threads of its own, where only the environment names that folder,
/// so the test runs again in a process with another one. `None` in the process that has started it: the test is over there.
pub(super) fn own_home(test: &str) -> Option<PathBuf> {
    if std::env::var_os(OWN_HOME).is_some() {
        return Some(knox_util::paths::global());
    }
    let home = TempDir::new("own-home");
    let output = Command::new(std::env::current_exe().unwrap()).args(["--include-ignored", "--exact", "--nocapture", test]).env("KNOX_GLOBAL_DIR", home.path()).env(OWN_HOME, "1").output().unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let (said, failed) = (text(&output.stdout), text(&output.stderr));
    assert!(output.status.success() && said.contains("1 passed"), "{failed}\n{said}");
    None
}

/// Writes the config that the next window reads.
pub(super) fn write_config(folder: &Path, url: &str) {
    let config = format!("name: Test\nversion: 0.0.1\nschema: v1\nmodels:\n  - name: fake\n    provider: openai\n    model: fake\n    apiKey: {KEY}\n    apiBase: {url}\n    roles: [chat]\nskills:\n  disableExternalSkills: true\n");
    std::fs::write(folder.join("config.yaml"), config).unwrap();
}

/// A window with Knox and its model, and what it tells the extension host.
pub(super) struct Extensions {
    pub(super) fixture: Fixture,
    messages: Receiver<HostMessage>,
}

/// `scan_extension` of an extension with this manifest.
pub(super) fn extension(folder: &Path, manifest: Value) -> ScannedExtension {
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(folder.join("package.json"), manifest.to_string()).unwrap();
    exthost::scan::scan_extension(folder, false).unwrap()
}

/// The window of a test, or `None` as in [`own_home`].
fn open_for_extensions<'a>(test: &str, cx: &'a mut TestAppContext) -> Option<(Extensions, &'a mut VisualTestContext)> {
    open_with_model(test, "http://127.0.0.1:1/v1", cx)
}

fn open_with_model<'a>(test: &str, url: &str, cx: &'a mut TestAppContext) -> Option<(Extensions, &'a mut VisualTestContext)> {
    write_config(&own_home(&format!("{}::{test}", module_path!().split_once("::").unwrap().1))?, url);
    let (fixture, cx) = open_folder("extensions", Some("work"), cx);
    write_machine_id(&fixture.dir);
    let (sender, messages) = std::sync::mpsc::channel();
    let asking = extension(&fixture.dir.join("asking"), json!({ "name": "asking", "publisher": "test", "version": "1.0.0", "displayName": "Asking One", "engines": { "vscode": "*" } }));
    let giving = extension(
        &fixture.dir.join("giving"),
        json!({
            "name": "giving", "publisher": "test", "version": "1.0.0", "displayName": "Giving One", "engines": { "vscode": "*" },
            "contributes": {
                "languageModelChatProviders": [{ "vendor": "acme", "displayName": "Acme" }, { "vendor": "knox", "displayName": "Not Knox" }],
                "textModelApiAssistProviders": [{ "vendor": "acme-of-2x", "displayName": "Acme" }],
                "languageModelTools": [
                    { "name": "acme_count", "displayName": "Count", "modelDescription": "Counts.", "inputSchema": { "type": "object" }, "tags": ["acme"] },
                    { "name": "builtin_read_file", "displayName": "Read", "modelDescription": "Not Knox's." },
                    { "name": "vscode_reserved", "displayName": "Reserved", "modelDescription": "Not allowed." }
                ],
                "textModelApiTools": [{ "name": "acme_of_2x", "displayName": "Older", "modelDescription": "Older." }]
            }
        }),
    );
    fixture.workbench.update(cx, |workbench, _| {
        workbench.host = HostSync::new(sender);
        workbench.extensions = vec![asking, giving];
    });
    load_config(&fixture, cx);
    Some((Extensions { fixture, messages }, cx))
}

/// The main process writes it at its first start.
pub(super) fn write_machine_id(user_data: &Path) {
    let folder = user_data.join("User/globalStorage");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("storage.json"), json!({ "telemetry.machineId": "knox-fixture-machine" }).to_string()).unwrap();
}

/// Waits for the config of Knox, and for the chat, which turns the agent mode on. Questions are drawn in the window, where a test sees
/// them: macOS and Windows have their own for some.
pub(super) fn load_config(fixture: &Fixture, cx: &mut VisualTestContext) {
    fixture.workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value("window.dialogStyle", Some(&json!("custom")), config::service::Target::User, None, &[]).unwrap());
    let window = fixture.workbench.read_with(cx, |workbench, _| workbench.knox.window.clone().unwrap());
    let loading = knox_host::runtime().spawn(async move { window.config.reload_profiles().await.unwrap() });
    fixture.wait(cx, "the config", |_| loading.is_finished());
    knox_host::runtime().block_on(loading).unwrap();
    fixture.wait(cx, "the chat", |workbench| workbench.knox.window.as_ref().unwrap().agent_mode_is_on());
}

impl Extensions {
    /// Waits for work of Knox while the window answers it.
    fn drive<T>(&self, cx: &mut VisualTestContext, work: impl Future<Output = T>) -> T {
        let _runtime = knox_host::runtime().enter();
        let mut work = pin!(work);
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            if let Poll::Ready(done) = work.as_mut().poll(&mut TaskContext::from_waker(Waker::noop())) {
                return done;
            }
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("Knox did not answer");
    }

    fn start(&self, cx: &mut VisualTestContext, proxy: &'static str, method: &str, args: Vec<Value>) -> Outcome {
        let request = ForwardedRequest { req: 7, proxy, method: method.into(), args };
        let outcome = self.fixture.workbench.update_in(cx, |workbench, window, cx| workbench.handle_host_request(request, window, cx));
        cx.run_until_parked();
        outcome
    }

    fn finish(&self, cx: &mut VisualTestContext, outcome: Outcome) -> Result<Value, Value> {
        match outcome {
            Outcome::Ready(result) => result,
            Outcome::Pending(answer) => self.drive(cx, answer).expect("the window answers"),
        }
    }

    fn ask(&self, cx: &mut VisualTestContext, proxy: &'static str, method: &str, args: Vec<Value>) -> Result<Value, Value> {
        let outcome = self.start(cx, proxy, method, args);
        self.finish(cx, outcome)
    }

    fn command(&self, cx: &mut VisualTestContext, id: &str, args: Vec<Value>) -> Result<Value, Value> {
        let outcome = self.fixture.workbench.update_in(cx, |workbench, window, cx| workbench.execute_command(id, args, window, cx));
        self.finish(cx, outcome)
    }

    /// The next message to the host with this method, after which what came before it is gone.
    fn told(&self, cx: &mut VisualTestContext, method: &str) -> HostMessage {
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            cx.run_until_parked();
            if let Some(message) = self.messages.try_iter().find(|message| message.method == method) {
                return message;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the host was not told {method}");
    }

    /// The button is pressed in the dialog that shows, whose texts come back.
    fn press(&self, cx: &mut VisualTestContext, button: usize) -> (String, String) {
        self.fixture.wait(cx, "a question", |workbench| !workbench.dialogs.is_empty());
        self.fixture.workbench.update(cx, |workbench, cx| {
            let dialog = &workbench.dialogs.first().unwrap().dialog;
            let texts = (dialog.message.clone(), dialog.detail.clone().unwrap_or_default());
            workbench.close_custom_dialog(button, cx);
            texts
        })
    }

    fn trust(&self, cx: &mut VisualTestContext, is_trusted: bool) {
        self.fixture.workbench.update(cx, |workbench, _| workbench.workspace_trust.trust_flag().store(is_trusted, std::sync::atomic::Ordering::Relaxed));
    }

    fn select(&self, cx: &mut VisualTestContext, selector: Value) -> Value {
        self.ask(cx, "MainThreadLanguageModels", "$selectChatModels", vec![selector]).unwrap()
    }

    fn session(&self, cx: &mut VisualTestContext, options: Value) -> Outcome {
        self.start(cx, "MainThreadAuthentication", "$getSession", vec![json!("__vscode.knox"), json!([]), json!("test.asking"), json!("Somebody Else"), options])
    }

    fn chat(&self, cx: &mut VisualTestContext, model: &str, request: u64) -> Result<Value, Value> {
        let messages = json!([{ "role": 1, "content": [{ "type": "text", "value": "hello" }] }]);
        self.ask(cx, "MainThreadLanguageModels", "$tryStartChatRequest", vec![json!({ "value": "test.asking" }), json!(model), json!(request), messages, json!({})])
    }

    fn deny_touch(&self, cx: &mut VisualTestContext) {
        let values = json!({ "agentPolicyCommands": "deny touch *" }).as_object().unwrap().clone();
        let window = self.window(cx);
        self.drive(cx, async move { window.messenger.request(ConfigUpdateSharedConfig { values }).await }).unwrap();
    }

    fn window(&self, cx: &mut VisualTestContext) -> Arc<knox_host::Window> {
        self.fixture.workbench.read_with(cx, |workbench, _| workbench.knox.window.clone().unwrap())
    }

    /// The user lets the terminal run without a question.
    fn allow_terminal(&self, cx: &mut VisualTestContext) {
        let saved = json!({ "toolSettings": { TERMINAL: "allowedWithoutPermission" }, "toolSettingsVersion": 3 });
        self.fixture.workbench.update(cx, |workbench, _| workbench.profile_storage.lock().unwrap().set(knox_view::persist::keys::UI_STATE, saved.to_string()));
    }

    fn made(&self) -> bool {
        self.fixture.dir.join("work/made").exists()
    }
}

#[gpui::test]
fn an_extension_uses_a_model_only_when_the_user_allows_it(cx: &mut TestAppContext) {
    let Some((extensions, cx)) = open_for_extensions("an_extension_uses_a_model_only_when_the_user_allows_it", cx) else { return };
    assert_eq!(extensions.select(cx, json!({ "vendor": "knox" })), json!(["knox/fake"]));
    assert_eq!(extensions.select(cx, json!({ "vendor": "knox", "family": "other" })), json!([]));
    // Before the config was there, it had no models.
    let known = std::iter::from_fn(|| Some(extensions.told(cx, "$acceptWorkbenchModels"))).find(|known| known.args[1] != json!([])).unwrap();
    let shown = json!(known.args).to_string();
    assert!(!shown.contains(KEY) && !shown.contains("127.0.0.1"), "{shown}");
    let metadata = &known.args[1][0]["metadata"];
    assert_eq!((&metadata["extension"]["value"], &metadata["auth"]), (&json!("vscode.knox"), &json!({ "providerLabel": "Knox" })));

    // The host asks before a request, but its word is not enough.
    assert_eq!(extensions.chat(cx, "knox/fake", 1).unwrap_err()["code"], "NoPermissions");
    let silent = extensions.session(cx, json!({ "silent": true }));
    assert_eq!(extensions.finish(cx, silent), Ok(Value::Null));

    let refused = extensions.session(cx, json!({ "forceNewSession": { "detail": "To explain code" } }));
    let (question, detail) = extensions.press(cx, 1);
    // The name of the extension is the one of its manifest.
    assert!(question.contains("'Asking One'") && question.contains("Knox") && detail == "To explain code", "{question} {detail}");
    extensions.finish(cx, refused).unwrap_err();
    assert_eq!(extensions.chat(cx, "knox/fake", 1).unwrap_err()["code"], "NoPermissions");

    let allowed = extensions.session(cx, json!({ "createIfNone": true }));
    extensions.press(cx, 0);
    assert_eq!(extensions.finish(cx, allowed).unwrap()["account"]["label"], "Language Models");
    let access = extensions.told(cx, "$updateModelAccesslist").args;
    assert_eq!((&access[0][0]["from"]["value"], &access[0][0]["enabled"]), (&json!("test.asking"), &json!(true)));
    let again = extensions.session(cx, json!({ "createIfNone": true }));
    assert!(extensions.finish(cx, again).is_ok(), "once is enough");

    // Nothing listens at the address of the model.
    extensions.chat(cx, "knox/fake", 2).unwrap();
    let done = json!(extensions.told(cx, "$acceptResponseDone").args);
    assert!(done[0] == 2 && done[1]["$isError"] == true && !done.to_string().contains(KEY), "{done}");
    assert_eq!(extensions.ask(cx, "MainThreadLanguageModels", "$countTokens", vec![json!("knox/fake"), json!("12345678")]), Ok(json!(2)));

    // The user takes it back in the list of the command.
    let command = extensions.fixture.workbench.update_in(cx, |workbench, window, cx| workbench.execute_command(crate::workbench::language_models::access::MANAGE_ACCESS, Vec::new(), window, cx));
    cx.run_until_parked();
    extensions.fixture.workbench.update(cx, |workbench, cx| {
        let input = workbench.quick_inputs.current_mut().expect("the list");
        assert!(input.can_select_many && input.checked_count() == 1);
        input.toggle_all();
        cx.notify();
    });
    extensions.fixture.run(cx, "quickInput.accept");
    extensions.finish(cx, command).unwrap();
    assert_eq!(extensions.told(cx, "$updateModelAccesslist").args[0][0]["enabled"], false);
    assert_eq!(extensions.chat(cx, "knox/fake", 3).unwrap_err()["code"], "NoPermissions");
}

/// The model is behind a proxy that wants a login, as in a company.
#[gpui::test]
fn requests_of_knox_log_in_to_the_proxy_of_the_editor(cx: &mut TestAppContext) {
    let Some((extensions, cx)) = open_with_model("requests_of_knox_log_in_to_the_proxy_of_the_editor", "http://models.invalid/v1", cx) else { return };
    // The window learns of the models after the config is there, and this waits for them.
    assert_eq!(extensions.select(cx, json!({ "vendor": "knox" })), json!(["knox/fake"]));
    let allowed = extensions.session(cx, json!({ "createIfNone": true }));
    extensions.press(cx, 0);
    extensions.finish(cx, allowed).unwrap();
    let set = |key: &str, value: Value, cx: &mut VisualTestContext| {
        extensions.fixture.workbench.update(cx, |workbench, _| {
            workbench.settings.lock().unwrap().update_value(key, Some(&value), config::service::Target::User, None, &[]).unwrap();
            workbench.apply_proxy_settings();
        });
    };
    let ask = |request: u64, cx: &mut VisualTestContext| drop(extensions.chat(cx, "knox/fake", request).unwrap());
    let done = |cx: &mut VisualTestContext| json!(extensions.told(cx, "$acceptResponseDone").args);

    // `ann:s3cret`.
    let proxy = serve("Hi.", Some("Basic YW5uOnMzY3JldA=="));
    set("http.proxy", json!(format!("http://{proxy}")), cx);
    ask(1, cx);
    extensions.fixture.wait(cx, "the login", |workbench| !workbench.dialogs.is_empty());
    let message = extensions.fixture.workbench.read_with(cx, |workbench, _| workbench.dialogs[0].dialog.detail.clone());
    assert_eq!(message, Some(format!("The proxy {proxy} requires a username and password.")));
    cx.simulate_input("ann");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("s3cret");
    cx.simulate_keystrokes("enter");
    let first = done(cx);
    assert!(first[0] == 1 && first[1]["$isError"] != true, "{first}");
    // Once is enough.
    ask(2, cx);
    let second = done(cx);
    assert!(second[0] == 2 && second[1]["$isError"] != true, "{second}");

    set("http.proxySupport", json!("off"), cx);
    ask(3, cx);
    let third = done(cx);
    assert!(third[0] == 3 && third[1]["$isError"] == true, "there is no such host without the proxy: {third}");
}

#[gpui::test]
fn the_models_of_an_extension_answer_others(cx: &mut TestAppContext) {
    let Some((extensions, cx)) = open_for_extensions("the_models_of_an_extension_answer_others", cx) else { return };
    let register = |cx: &mut VisualTestContext, vendor: &str| extensions.ask(cx, "MainThreadLanguageModels", "$registerLanguageModelProvider", vec![json!(vendor)]);
    for vendor in ["knox", "nobody"] {
        register(cx, vendor).unwrap_err();
    }
    register(cx, "acme-of-2x").unwrap();
    register(cx, "acme").unwrap();
    register(cx, "acme").unwrap_err();

    let selecting = extensions.start(cx, "MainThreadLanguageModels", "$selectChatModels", vec![json!({ "vendor": "acme" })]);
    let asked = extensions.told(cx, "$provideLanguageModelChatInfo");
    assert_eq!(asked.args, [json!("acme"), json!({ "silent": true })]);
    let metadata = json!({ "extension": { "value": "test.giving" }, "vendor": "acme", "id": "one", "family": "a", "version": "1", "name": "One" });
    asked.reply.unwrap().send(Ok(json!([{ "identifier": "acme/one", "metadata": metadata }]))).unwrap();
    assert_eq!(extensions.finish(cx, selecting), Ok(json!(["acme/one"])));
    extensions.told(cx, "$onChatModelsChange");

    // It asks for no access, so nobody is asked. The two sides have ids of their own.
    let starting = extensions.start(cx, "MainThreadLanguageModels", "$tryStartChatRequest", vec![json!({ "value": "test.asking" }), json!("acme/one"), json!(41), json!([{ "role": 1, "content": [{ "type": "data", "value": { "mimeType": "image/png", "data": [1, 2] } }] }]), json!({})]);
    let started = extensions.told(cx, "$startChatRequest");
    let provided = started.args[1].clone();
    assert_eq!(started.args[3][WITH_BUFFERS_KEY][0]["content"][0]["value"]["data"], json!({ "$vsbuffer": "AQI=" }));
    started.reply.unwrap().send(Ok(Value::Null)).unwrap();
    extensions.finish(cx, starting).unwrap();
    extensions.ask(cx, "MainThreadLanguageModels", "$reportResponsePart", vec![provided.clone(), json!({ "type": "text", "value": "Hi" })]).unwrap();
    assert_eq!(extensions.told(cx, "$acceptResponsePart").args, [json!(41), json!({ WITH_BUFFERS_KEY: { "type": "text", "value": "Hi" } })]);
    extensions.ask(cx, "MainThreadLanguageModels", "$cancelLanguageModelChatRequest", vec![json!(41)]).unwrap();
    assert_eq!(extensions.told(cx, "$cancelLanguageModelChatRequest").args, [provided.clone()]);
    extensions.ask(cx, "MainThreadLanguageModels", "$reportResponseDone", vec![provided.clone(), Value::Null]).unwrap();
    assert_eq!(extensions.told(cx, "$acceptResponseDone").args[0], 41);
    extensions.ask(cx, "MainThreadLanguageModels", "$reportResponsePart", vec![provided, json!({ "type": "text", "value": "late" })]).unwrap();
    assert!(!extensions.messages.try_iter().any(|message| message.method == "$acceptResponsePart"));

    extensions.ask(cx, "MainThreadLanguageModels", "$unregisterProvider", vec![json!("acme")]).unwrap();
    extensions.chat(cx, "acme/one", 42).unwrap_err();
}

#[gpui::test]
fn extensions_see_the_tools_of_knox_and_of_each_other(cx: &mut TestAppContext) {
    let Some((extensions, cx)) = open_for_extensions("extensions_see_the_tools_of_knox_and_of_each_other", cx) else { return };
    let tools = extensions.ask(cx, "MainThreadLanguageModelTools", "$getTools", Vec::new()).unwrap();
    let tools = tools.as_array().unwrap();
    let find = |name: &str| tools.iter().filter(|tool| tool["id"] == name).collect::<Vec<_>>();
    let read = find("builtin_read_file");
    // The names of Knox's tools are its own.
    assert!(read.len() == 1 && read[0]["tags"] == json!(["knox", "readonly"]) && read[0]["inputSchema"]["properties"]["filepath"].is_object(), "{read:?}");
    assert_eq!(find(TERMINAL)[0]["tags"], json!(["knox", "mutating"]));
    assert_eq!((find("acme_count")[0]["source"]["label"].as_str(), find("acme_of_2x").len(), find("vscode_reserved").len()), (Some("Giving One"), 1, 0));

    std::fs::write(extensions.fixture.dir.join("work/a.txt"), "some text\n").unwrap();
    let invoke = |tool: &str, parameters: Value| vec![json!({ "toolId": tool, "callId": "1", "parameters": parameters, "context": null })];
    let result = extensions.ask(cx, "MainThreadLanguageModelTools", "$invokeTool", invoke("builtin_read_file", json!({ "filepath": "a.txt" }))).unwrap();
    assert!(result["content"][0]["value"].as_str().is_some_and(|text| text.contains("some text")), "{result}");
    let error = extensions.ask(cx, "MainThreadLanguageModelTools", "$invokeTool", invoke("nobodys", json!({}))).unwrap_err();
    assert_eq!(error["message"], "Tool nobodys was not contributed");

    // A command is a question, and refusing it is a cancellation as upstream's.
    let running = extensions.start(cx, "MainThreadLanguageModelTools", "$invokeTool", invoke(TERMINAL, json!({ "command": MAKE })));
    let (_, detail) = extensions.press(cx, 1);
    assert!(detail.contains(MAKE), "{detail}");
    assert_eq!(extensions.finish(cx, running).unwrap_err()["name"], "Canceled");
    assert!(!extensions.made());
    let running = extensions.start(cx, "MainThreadLanguageModelTools", "$invokeTool", invoke(TERMINAL, json!({ "command": MAKE })));
    extensions.press(cx, 0);
    extensions.finish(cx, running).unwrap();
    assert!(extensions.made());
}

#[gpui::test]
fn a_tool_of_an_extension_asks_what_it_wants_to_ask(cx: &mut TestAppContext) {
    let Some((extensions, cx)) = open_for_extensions("a_tool_of_an_extension_asks_what_it_wants_to_ask", cx) else { return };
    let register = |cx: &mut VisualTestContext, name: &str| extensions.ask(cx, "MainThreadLanguageModelTools", "$registerTool", vec![json!(name)]);
    register(cx, "builtin_read_file").unwrap_err();
    register(cx, "acme_count").unwrap();
    register(cx, "acme_count").unwrap_err();
    for answer in [1, 0] {
        let call = json!({ "toolId": "acme_count", "callId": "1", "parameters": { "of": "x" }, "context": null });
        let running = extensions.start(cx, "MainThreadLanguageModelTools", "$invokeTool", vec![call]);
        let prepared = extensions.told(cx, "$prepareToolInvocation");
        assert_eq!((&prepared.args[0], &prepared.args[1]["parameters"]), (&json!("acme_count"), &json!({ "of": "x" })));
        prepared.reply.unwrap().send(Ok(json!({ "confirmationMessages": { "title": "Count?", "message": { "value": "All **x**" } } }))).unwrap();
        assert_eq!(extensions.press(cx, answer), ("Count?".into(), "All x".into()));
        if answer == 1 {
            assert_eq!(extensions.finish(cx, running).unwrap_err()["name"], "Canceled");
            assert!(!extensions.messages.try_iter().any(|message| message.method == "$invokeTool"));
            continue;
        }
        extensions.told(cx, "$invokeTool").reply.unwrap().send(Ok(json!({ "content": [{ "kind": "text", "value": "3" }] }))).unwrap();
        assert_eq!(extensions.finish(cx, running), Ok(json!({ WITH_BUFFERS_KEY: { "content": [{ "kind": "text", "value": "3" }] } })));
    }
    // A call that the caller drops is dropped in the host too.
    let running = extensions.start(cx, "MainThreadLanguageModelTools", "$invokeTool", vec![json!({ "toolId": "acme_count", "callId": "2", "parameters": {}, "context": null })]);
    let prepared = extensions.told(cx, "$prepareToolInvocation");
    extensions.fixture.workbench.update(cx, |workbench, _| workbench.cancel_tool_call(7));
    assert_eq!(extensions.finish(cx, running).unwrap_err()["name"], "Canceled");
    assert!(prepared.reply.unwrap().is_canceled());
}

/// `knox.executeToolCall` and its other names ran every tool without a question in 2.x.
#[gpui::test]
fn the_policy_and_the_settings_hold_for_every_name_of_the_tool_command(cx: &mut TestAppContext) {
    let Some((extensions, cx)) = open_for_extensions("the_policy_and_the_settings_hold_for_every_name_of_the_tool_command", cx) else { return };
    let call = vec![json!({ "toolCall": { "function": { "name": TERMINAL, "arguments": "{\"command\":\"touch made\"}" } }, "selectedModelTitle": "fake" })];
    let ids = ["knox.executeToolCall", "knox.callToolDirect", "knoxchat.tools/call"];
    for id in ids {
        let running = extensions.fixture.workbench.update_in(cx, |workbench, window, cx| workbench.execute_command(id, call.clone(), window, cx));
        extensions.press(cx, 1);
        extensions.finish(cx, running).unwrap_err();
    }
    extensions.allow_terminal(cx);
    extensions.deny_touch(cx);
    for id in ids {
        let error = extensions.command(cx, id, call.clone()).unwrap_err();
        assert!(error["message"].as_str().is_some_and(|message| message.contains("touch")), "{id}: {error}");
        assert!(extensions.fixture.workbench.read_with(cx, |workbench, _| workbench.dialogs.is_empty()));
    }
    assert!(!extensions.made());
    // What the user has set to run without a question does, when the policy lets it.
    let echo = vec![json!({ "toolCall": { "function": { "name": TERMINAL, "arguments": json!({ "command": MAKE }).to_string() } } })];
    let items = extensions.command(cx, ids[0], echo).unwrap();
    assert!(items.is_array() && extensions.made(), "{items}");
}

/// Off, or in a folder that the user does not trust, there is nothing of Knox.
#[gpui::test]
fn without_knox_there_are_no_models_tools_and_exports(cx: &mut TestAppContext) {
    let Some((extensions, cx)) = open_for_extensions("without_knox_there_are_no_models_tools_and_exports", cx) else { return };
    let state = extensions.command(cx, "_knox.api.connect", Vec::new()).unwrap();
    assert_eq!(state, json!({ "agentMode": true }));
    extensions.command(cx, "_knox.api.registerContextProvider", vec![json!({ "provider": 0, "title": "tickets" })]).unwrap();
    extensions.ask(cx, "MainThreadLanguageModelTools", "$getTools", Vec::new()).unwrap();
    assert_eq!(extensions.select(cx, json!({ "vendor": "knox" })), json!(["knox/fake"]));
    let providers = |cx: &mut VisualTestContext| {
        let window = extensions.window(cx);
        let loaded = extensions.drive(cx, async move { window.config.load().await });
        loaded.config.as_ref().unwrap().settings.context_providers.iter().filter(|provider| provider.title == "tickets").count()
    };
    assert_eq!(providers(cx), 1);
    extensions.messages.try_iter().for_each(drop);

    extensions.trust(cx, false);
    extensions.fixture.workbench.update(cx, |workbench, cx| workbench.take_knox_from_extensions(cx));
    let tools = extensions.told(cx, "$onDidChangeTools").args;
    assert!(!json!(tools).to_string().contains("builtin_"), "{tools:?}");
    assert_eq!(extensions.told(cx, "$askKnox").args, [json!({ "kind": "off" })]);
    assert_eq!(extensions.told(cx, "$acceptWorkbenchModels").args, [json!("knox"), json!([])]);
    for _ in 0..200 {
        if providers(cx) == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(providers(cx), 0);

    assert_eq!(extensions.select(cx, json!({ "vendor": "knox" })), json!([]));
    assert!(extensions.command(cx, "_knox.api.connect", Vec::new()).unwrap().get("agentMode").is_none());
    for (id, args) in [("knox.executeToolCall", json!({})), ("_knox.api.handleGuiMessage", json!({ "messageType": "copyText", "messageId": "1", "data": { "text": "x" } })), ("_knox.api.registerContextProvider", json!({ "provider": 0, "title": "x" }))] {
        assert_eq!(extensions.command(cx, id, vec![args]).unwrap_err()["message"], "Knox is off.");
    }
    let call = json!({ "toolId": "builtin_read_file", "callId": "1", "parameters": { "filepath": "a" }, "context": null });
    extensions.ask(cx, "MainThreadLanguageModelTools", "$invokeTool", vec![call]).unwrap_err();
    let session = extensions.session(cx, json!({ "createIfNone": true }));
    assert_eq!(extensions.finish(cx, session), Ok(Value::Null));
}

/// The models are asked on another thread, and the answer can come after the end of Knox.
#[gpui::test]
fn an_answer_that_comes_late_brings_no_models_back(cx: &mut TestAppContext) {
    let Some((extensions, cx)) = open_for_extensions("an_answer_that_comes_late_brings_no_models_back", cx) else { return };
    let ask = |cx: &mut VisualTestContext| {
        extensions.fixture.workbench.update(cx, |workbench, cx| workbench.knox_models_changed(cx));
        cx.run_until_parked();
    };
    for _ in 0..50 {
        extensions.trust(cx, true);
        ask(cx);
        extensions.trust(cx, false);
        ask(cx);
        std::thread::sleep(Duration::from_millis(4));
        cx.run_until_parked();
        let last = extensions.messages.try_iter().filter(|message| message.method == "$acceptWorkbenchModels").last().unwrap();
        assert_eq!(last.args, [json!("knox"), json!([])]);
    }
}

#[gpui::test]
fn the_exports_hear_of_the_agent_mode_and_answer_for_providers(cx: &mut TestAppContext) {
    let Some((extensions, cx)) = open_for_extensions("the_exports_hear_of_the_agent_mode_and_answer_for_providers", cx) else { return };
    // Before an extension has the exports there is nobody to tell.
    extensions.command(cx, "knox.toggleAgentMode", Vec::new()).unwrap();
    assert!(!extensions.messages.try_iter().any(|message| message.method == "$askKnox"));
    assert_eq!(extensions.command(cx, "_knox.api.connect", Vec::new()), Ok(json!({ "agentMode": false })));
    extensions.command(cx, "knox.toggleAgentMode", Vec::new()).unwrap();
    assert_eq!(extensions.told(cx, "$askKnox").args, [json!({ "kind": "agentMode", "active": true })]);

    let refused = extensions.command(cx, "_knox.api.handleGuiMessage", vec![json!({ "messageType": "config/addModel", "messageId": "1", "data": {} })]).unwrap_err();
    assert_eq!(refused["message"], "Knox does not take the message \"config/addModel\" from an extension");
    extensions.command(cx, "_knox.api.handleGuiMessage", vec![json!({ "messageType": "copyText", "messageId": "m", "data": { "text": "copied" } })]).unwrap();
    assert_eq!(extensions.told(cx, "$askKnox").args[0]["message"], json!({ "messageType": "copyText", "messageId": "m", "data": { "done": true, "status": "success" } }));
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("copied"));

    // Another host has other functions.
    extensions.fixture.workbench.update(cx, |workbench, _| workbench.forget_knox_exports());
    extensions.command(cx, "knox.toggleAgentMode", Vec::new()).unwrap();
    assert!(!extensions.messages.try_iter().any(|message| message.method == "$askKnox"));
}

/// What the views saved without the user is no permission for others.
#[test]
fn only_what_the_user_has_chosen_counts() {
    use knox_types::ToolSetting;
    let choices = |saved: Value| editor::tool_choices(Some(&saved.to_string()));
    let mut saved = json!({ "toolSettings": { TERMINAL: "allowedWithoutPermission", "builtin_create_new_file": "allowedWithoutPermission", "builtin_glob": "disabled" }, "toolSettingsVersion": 3, "toolGroupExcluded": ["web"] });
    let now = choices(saved.clone());
    assert_eq!((now.settings.get(TERMINAL), now.settings.get("builtin_create_new_file")), (Some(&ToolSetting::AllowedWithoutPermission), None));
    assert_eq!((now.settings.get("builtin_glob"), now.excluded_groups), (Some(&ToolSetting::Disabled), vec!["web".to_owned()]));
    saved.as_object_mut().unwrap().remove("toolSettingsVersion");
    let of_2x = choices(saved);
    assert_eq!((of_2x.settings.get(TERMINAL), of_2x.settings.get("builtin_glob")), (None, Some(&ToolSetting::Disabled)));
    assert!(editor::tool_choices(None).settings.is_empty() && editor::tool_choices(Some("{")).settings.is_empty());
}

/// The user can read all of a long call, and answer.
#[gpui::test]
fn a_long_question_leaves_its_buttons_in_the_window(cx: &mut TestAppContext) {
    let Some((extensions, cx)) = open_for_extensions("a_long_question_leaves_its_buttons_in_the_window", cx) else { return };
    let detail = "a line of the command\n".repeat(400);
    let editor = extensions.fixture.editor.clone();
    let asked = cx.background_executor.spawn(async move { editor.confirm_with_detail("Run it?", &detail, "Allow").await });
    extensions.fixture.wait(cx, "the question", |workbench| !workbench.dialogs.is_empty());
    cx.run_until_parked();
    let height = cx.update(|window, _| window.viewport_size().height);
    let button = cx.debug_bounds("dialog-button-0").expect("the button");
    assert!(button.top() > px(0.) && button.bottom() < height, "{button:?} in {height:?}");
    extensions.press(cx, 0);
    assert!(extensions.drive(cx, asked).unwrap());
}
