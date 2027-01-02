use std::path::Path;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use futures::FutureExt;
use gpui::{Entity, TestAppContext, VisualTestContext};

use super::manage::{MANAGE_ACCOUNTS, MANAGE_TRUSTED_EXTENSIONS};
use super::*;
use crate::host_sync::{HostMessage, HostSync};

const FIRST: &str = "first@example.com";
const SECOND: &str = "second@example.com";

/// A window with an extension that asks for accounts, and what the window tells the extension host.
struct Fixture {
    workbench: Entity<Workbench>,
    host: Receiver<HostMessage>,
    _dir: knox_util::testing::TempDir,
}

fn session(id: &str, account: &str) -> Value {
    json!({ "id": id, "account": { "id": account, "label": account }, "accessToken": format!("token of {id}"), "scopes": ["repo"] })
}

fn open(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = knox_util::testing::TempDir::new("authentication");
    let extension = |name: &str, contributes: Value| {
        let folder = dir.path().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let manifest = json!({ "name": name, "publisher": "test", "displayName": format!("The {name}"), "version": "1.0.0", "engines": { "vscode": "*" }, "contributes": contributes });
        std::fs::write(folder.join("package.json"), manifest.to_string()).unwrap();
        exthost::scan::scan_extension(&folder, false).unwrap()
    };
    let extensions = vec![extension("asker", json!({})), extension("provider", json!({ "authentication": [{ "id": "github", "label": "GitHub" }] }))];
    let root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    // Questions are drawn in the window, where a test sees them.
    let user = dir.path().join("User");
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(user.join("settings.json"), r#"{ "window.dialogStyle": "custom" }"#).unwrap();
    let settings = Arc::new(Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), user, None)));
    let (sender, host) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, root, None, crate::languages::Languages::new(&[]), settings, HostSync::new(sender), cx));
    workbench.update(cx, |workbench, _| workbench.extensions = extensions);
    (Fixture { workbench, host, _dir: dir }, cx)
}

impl Fixture {
    fn ask(&self, cx: &mut VisualTestContext, method: &str, args: Vec<Value>) -> Outcome {
        let request = ForwardedRequest { req: 1, proxy: "MainThreadAuthentication", method: method.into(), args };
        let outcome = self.workbench.update_in(cx, |workbench, window, cx| workbench.handle_host_request(request, window, cx));
        cx.run_until_parked();
        outcome
    }

    fn register(&self, cx: &mut VisualTestContext, many: bool) {
        self.ask(cx, "$registerAuthenticationProvider", vec![json!({ "id": "github", "label": "GitHub", "supportsMultipleAccounts": many, "supportedAuthorizationServers": [{ "scheme": "https", "authority": "github.com", "path": "/login/oauth" }] })]);
    }

    fn get_session(&self, cx: &mut VisualTestContext, options: Value) -> Outcome {
        self.ask(cx, "$getSession", vec![json!("github"), json!(["repo"]), json!("test.asker"), json!("Somebody Else"), options])
    }

    /// Answers the next message to the host with this method. Its arguments.
    fn answer(&self, cx: &mut VisualTestContext, method: &str, answer: Value) -> Vec<Value> {
        cx.run_until_parked();
        let message = self.host.try_iter().find(|message| message.method == method).unwrap_or_else(|| panic!("the host is not asked {method}"));
        if let Some(reply) = message.reply {
            let _ = reply.send(Ok(answer));
        }
        cx.run_until_parked();
        message.args
    }

    /// Presses a button of the question that shows. Its text.
    fn press(&self, cx: &mut VisualTestContext, button: usize) -> String {
        cx.run_until_parked();
        let text = self.workbench.update(cx, |workbench, cx| {
            let text = workbench.dialogs.first().expect("a question").dialog.message.clone();
            workbench.close_custom_dialog(button, cx);
            text
        });
        cx.run_until_parked();
        text
    }

    /// The labels of the list that shows, of which the one at `index` is taken.
    fn pick(&self, cx: &mut VisualTestContext, index: usize) -> Vec<String> {
        cx.run_until_parked();
        let labels = self.workbench.update(cx, |workbench, _| {
            let input = workbench.quick_inputs.current_mut().expect("a list");
            let labels = input.rows.iter().map(|row| row.item.label.clone()).collect();
            (0..index).for_each(|_| input.focus(crate::quick_input::Focus::Next, 10));
            labels
        });
        self.run(cx, "quickInput.accept", Vec::new());
        labels
    }

    fn run(&self, cx: &mut VisualTestContext, command: &str, args: Vec<Value>) -> Outcome {
        let outcome = self.workbench.update_in(cx, |workbench, window, cx| workbench.execute_command(command, args, window, cx));
        cx.run_until_parked();
        outcome
    }

    fn stored(&self, cx: &mut VisualTestContext, key: &str) -> Option<Value> {
        let text = self.workbench.read_with(cx, |workbench, _| workbench.application_storage.lock().unwrap().get(key).map(str::to_owned));
        text.map(|text| serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
}

#[track_caller]
fn done(outcome: Outcome) -> Answer {
    match outcome {
        Outcome::Ready(result) => result,
        Outcome::Pending(answer) => answer.now_or_never().expect("the answer is there").unwrap(),
    }
}

#[gpui::test]
fn an_extension_signs_in_once_the_user_allows_it(cx: &mut TestAppContext) {
    let (fixture, cx) = open(cx);
    fixture.register(cx, true);

    let refused = fixture.get_session(cx, json!({ "createIfNone": true }));
    assert_eq!(fixture.answer(cx, "$getSessions", json!([])), [json!("github"), json!(["repo"]), json!({ "silent": false })]);
    // The name is the one of the manifest.
    assert_eq!(fixture.press(cx, 1), "The extension 'The asker' wants to sign in using GitHub.");
    assert_eq!(done(refused).unwrap_err()["message"], "User did not consent to login.");

    let allowed = fixture.get_session(cx, json!({ "createIfNone": { "detail": "To read issues" } }));
    fixture.answer(cx, "$getSessions", json!([]));
    fixture.press(cx, 0);
    assert_eq!(fixture.answer(cx, "$createSession", session("one", FIRST)), [json!("github"), json!(["repo"]), json!({ "activateImmediate": true })]);
    assert_eq!(done(allowed).unwrap()["accessToken"], "token of one");
    // As 2.x keeps it.
    assert_eq!(fixture.stored(cx, "github-first@example.com"), Some(json!([{ "id": "test.asker", "name": "The asker", "allowed": true }])));
    assert_eq!(fixture.stored(cx, "test.asker-github"), Some(json!(FIRST)));
    assert_eq!(fixture.stored(cx, "github-first@example.com-usages").unwrap()[0]["extensionName"], "The asker");

    // Once is enough, and nothing is created without a question.
    for options in [json!({}), json!({ "silent": true }), json!({ "createIfNone": true })] {
        let again = fixture.get_session(cx, options);
        fixture.answer(cx, "$getSessions", json!([session("one", FIRST)]));
        assert_eq!(done(again).unwrap()["id"], "one");
    }
    for options in [json!({ "silent": true, "createIfNone": true }), json!({ "forceNewSession": {}, "silent": true })] {
        assert!(done(fixture.get_session(cx, options)).unwrap_err()["message"].as_str().unwrap().starts_with("Invalid combination of options."));
    }
}

#[gpui::test]
fn the_user_chooses_among_several_accounts(cx: &mut TestAppContext) {
    let (fixture, cx) = open(cx);
    fixture.register(cx, true);
    let both = json!([session("one", FIRST), session("two", SECOND)]);
    let choosing = fixture.get_session(cx, json!({ "createIfNone": true }));
    fixture.answer(cx, "$getSessions", both.clone());
    fixture.press(cx, 0);
    fixture.answer(cx, "$getSessions", both.clone());
    assert_eq!(fixture.pick(cx, 1), [FIRST, SECOND, "Sign in to another account"]);
    assert_eq!(done(choosing).unwrap()["id"], "two");

    // A new account that is not the one asked for is a question.
    let forcing = fixture.get_session(cx, json!({ "forceNewSession": true }));
    fixture.answer(cx, "$getSessions", both.clone());
    assert_eq!(fixture.press(cx, 0), "The extension 'The asker' wants you to sign in again using GitHub.");
    assert_eq!(fixture.answer(cx, "$createSession", session("one", FIRST))[2]["account"]["label"], SECOND);
    assert_eq!(fixture.press(cx, 1), "Incorrect account detected");
    fixture.answer(cx, "$createSession", session("three", SECOND));
    assert_eq!(done(forcing).unwrap()["id"], "three");

    let accounts = fixture.ask(cx, "$getAccounts", vec![json!("github")]);
    assert_eq!(fixture.answer(cx, "$getSessions", both)[1], undefined());
    assert_eq!(done(accounts).unwrap().as_array().unwrap().len(), 2);
}

#[gpui::test]
fn a_provider_registers_when_its_extension_starts(cx: &mut TestAppContext) {
    let (fixture, cx) = open(cx);
    let ensured = fixture.ask(cx, "$ensureProvider", vec![json!("github")]);
    assert_eq!(fixture.answer(cx, "$activateByEvent", Value::Null), [json!("onAuthenticationRequest:github"), json!(1)]);
    done(ensured).unwrap();
    let asking = fixture.get_session(cx, json!({ "silent": true }));
    fixture.answer(cx, "$activateByEvent", Value::Null);
    fixture.register(cx, false);
    fixture.answer(cx, "$getSessions", json!([]));
    assert_eq!(done(asking).unwrap(), undefined());

    // Nobody provides this one.
    let missing = fixture.ask(cx, "$getSession", vec![json!("nobody"), json!([]), json!("test.asker"), json!("The asker"), json!({})]);
    fixture.answer(cx, "$activateByEvent", Value::Null);
    cx.executor().advance_clock(REGISTRATION_TIME);
    cx.run_until_parked();
    assert_eq!(done(missing).unwrap_err()["message"], "Timed out waiting for authentication provider 'nobody' to register.");

    // The host is gone with its providers.
    fixture.workbench.update(cx, |workbench, cx| workbench.stop_extension_host(cx));
    let gone = fixture.ask(cx, "$removeSession", vec![json!("github"), json!("one")]);
    assert_eq!(done(gone).unwrap_err()["message"], "No authentication provider 'github' is currently registered.");
}

/// KnoxCoder 2.x had no place for these requests.
#[gpui::test]
fn a_request_that_does_not_interrupt_waits_in_manage_accounts(cx: &mut TestAppContext) {
    let (fixture, cx) = open(cx);
    fixture.register(cx, false);
    for _ in 0..2 {
        let asking = fixture.get_session(cx, json!({}));
        fixture.answer(cx, "$getSessions", json!([]));
        assert_eq!(done(asking).unwrap(), undefined());
    }
    let managing = fixture.run(cx, MANAGE_ACCOUNTS, Vec::new());
    fixture.answer(cx, "$getSessions", json!([]));
    assert_eq!(fixture.pick(cx, 0), ["Sign in with GitHub to use The asker (1)"]);
    fixture.answer(cx, "$createSession", session("one", FIRST));
    done(managing).unwrap();
    assert_eq!(fixture.stored(cx, "test.asker-github"), Some(json!(FIRST)));
    assert!(fixture.workbench.read_with(cx, |workbench, _| workbench.authentication.waiting.is_empty()));

    // An account that another extension signed in to is a question of access, which goes with the account.
    fixture.workbench.update(cx, |workbench, _| workbench.set_account_access("github", FIRST, &[("test.asker", "The asker", false)]));
    let asking = fixture.get_session(cx, json!({}));
    fixture.answer(cx, "$getSessions", json!([session("one", FIRST)]));
    done(asking).unwrap();
    let titles = |cx: &mut VisualTestContext| fixture.workbench.read_with(cx, |workbench, _| workbench.authentication.waiting.iter().map(|waiting| waiting.sessions.len()).collect::<Vec<_>>());
    assert_eq!(titles(cx), [1]);
    fixture.ask(cx, "$sendDidChangeSessions", vec![json!("github"), json!({ "removed": [session("one", FIRST)] })]);
    assert!(titles(cx).is_empty());
    assert_eq!(fixture.answer(cx, "$onDidChangeAuthenticationSessions", Value::Null).len(), 2);
}

#[gpui::test]
fn the_user_takes_access_back_and_signs_out(cx: &mut TestAppContext) {
    let (fixture, cx) = open(cx);
    fixture.register(cx, true);
    let signing_in = fixture.get_session(cx, json!({ "createIfNone": true }));
    fixture.answer(cx, "$getSessions", json!([]));
    fixture.press(cx, 0);
    fixture.answer(cx, "$createSession", session("one", FIRST));
    done(signing_in).unwrap();

    let account = vec![json!({ "providerId": "github", "accountLabel": FIRST })];
    let managing = fixture.run(cx, MANAGE_TRUSTED_EXTENSIONS, account.clone());
    fixture.workbench.update(cx, |workbench, _| {
        let input = workbench.quick_inputs.current_mut().expect("the list");
        assert!(input.can_select_many && input.checked_count() == 1);
        input.toggle_all();
    });
    fixture.run(cx, "quickInput.accept", Vec::new());
    done(managing).unwrap();
    assert_eq!(fixture.stored(cx, "github-first@example.com").unwrap()[0]["allowed"], false);
    let asking = fixture.get_session(cx, json!({ "silent": true }));
    fixture.answer(cx, "$getSessions", json!([session("one", FIRST)]));
    assert_eq!(done(asking).unwrap(), undefined());

    let leaving = fixture.run(cx, "_signOutOfAccount", account);
    fixture.answer(cx, "$getSessions", json!([session("one", FIRST), session("two", SECOND)]));
    assert!(fixture.press(cx, 0).contains("The asker"));
    assert_eq!(fixture.answer(cx, "$removeSession", Value::Null), [json!("github"), json!("one")]);
    done(leaving).unwrap();
    assert_eq!((fixture.stored(cx, "github-first@example.com"), fixture.stored(cx, "github-first@example.com-usages")), (None, None));
    assert!(done(fixture.run(cx, "_signOutOfAccount", Vec::new())).is_err());
}
