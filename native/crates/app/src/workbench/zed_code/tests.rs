use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use config::registry::Registry;
use config::service::{Settings, Target};
use gpui::{TestAppContext, VisualTestContext};
use serde_json::{Value, json};

use super::{BRIDGE_EXTENSIONS_CHANGED, RESTRICTED_MODE};
use crate::commands::Outcome;
use crate::host_sync::{HostMessage, HostSync};
use crate::languages::Languages;
use crate::workbench::Workbench;

struct Fixture {
    dir: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A copy of the API 0.7 fixture extension (port/fixtures/zed-extension/api-0.7) as `zed.<id>` named `name`, its
/// `extension.wasm` left out unless `code`, its server's `FIXTURE_LANGUAGES` replaced by `languages`.
struct Package<'a> {
    code: bool,
    id: &'a str,
    languages: &'a str,
    name: &'a str,
}

const FIXTURE_LANGUAGES: &str = "languages = [\"TOML\"]\nlanguage_ids = { \"TOML\" = \"fixture-toml\" }";

const FIXTURE: Package = Package { code: true, id: "fixture", languages: FIXTURE_LANGUAGES, name: "Fixture" };

/// A window running the API 0.7 fixture extension as `zed.fixture`.
fn workbench_with_fixture<'a>(name: &str, cx: &'a mut TestAppContext) -> (Fixture, gpui::Entity<Workbench>, &'a mut VisualTestContext) {
    workbench_with_packages(name, &[FIXTURE], cx)
}

fn workbench_with_packages<'a>(name: &str, packages: &[Package], cx: &'a mut TestAppContext) -> (Fixture, gpui::Entity<Workbench>, &'a mut VisualTestContext) {
    let dir = std::env::temp_dir().join(format!("code-gpui-zed-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let user = dir.join("data/User");
    std::fs::create_dir_all(&user).unwrap();
    let built = zed_extensions::test_support::fixture("api-0.7");
    let manifest = std::fs::read_to_string(built.join("extension.toml")).unwrap();
    let extensions: Vec<exthost::scan::ScannedExtension> = packages
        .iter()
        .map(|package| {
            let folder = dir.join(format!("extensions/zed.{}-0.1.0", package.id));
            std::fs::create_dir_all(&folder).unwrap();
            let manifest = manifest.replacen("id = \"fixture\"", &format!("id = \"{}\"", package.id), 1).replacen("name = \"Fixture\"", &format!("name = \"{}\"", package.name), 1).replacen(FIXTURE_LANGUAGES, package.languages, 1);
            std::fs::write(folder.join("extension.toml"), manifest).unwrap();
            if package.code {
                std::fs::copy(built.join("extension.wasm"), folder.join("extension.wasm")).unwrap();
            }
            std::fs::create_dir_all(folder.join("debug_adapter_schemas")).unwrap();
            std::fs::write(folder.join("debug_adapter_schemas/fixture-debug.json"), r#"{ "properties": { "program": { "type": "string" } }, "type": "object" }"#).unwrap();
            exthost::scan::scan_extension(&folder, false).unwrap()
        })
        .collect();
    let (workbench, cx) = workbench_running(extensions, user, cx);
    (Fixture { dir }, workbench, cx)
}

fn workbench_running(extensions: Vec<exthost::scan::ScannedExtension>, user: PathBuf, cx: &mut TestAppContext) -> (gpui::Entity<Workbench>, &mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let descriptions: Vec<(&str, &Value)> = extensions.iter().map(|extension| (extension.id.as_str(), &*extension.description)).collect();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&descriptions), user, None)));
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root, None, Languages::new(&[]), settings, HostSync::new(sender), cx));
    workbench.update(cx, |workbench, cx| workbench.set_running_extensions(extensions, cx));
    (workbench, cx)
}

fn notifications(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<String> {
    workbench.read_with(cx, |workbench, _| workbench.notifications.model.items.iter().map(|item| item.message.raw.clone()).collect())
}

fn set(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, key: &str, value: Value) {
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value(key, Some(&value), Target::User, None, &[]).unwrap());
}

/// Runs a `_zed.*` command to its answer, an error as its message: the extension answers from its own thread.
fn run(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, command: &str, request: Value) -> Result<Value, Value> {
    let outcome = workbench.update_in(cx, |workbench, window, cx| workbench.execute_command(command, vec![request], window, cx));
    answer(cx, outcome).map_err(|error| error["message"].clone())
}

fn answer(cx: &mut VisualTestContext, outcome: Outcome) -> Result<Value, Value> {
    let mut receiver = match outcome {
        Outcome::Ready(result) => return result,
        Outcome::Pending(receiver) => receiver,
    };
    cx.executor().allow_parking();
    for _ in 0..1000 {
        cx.run_until_parked();
        match receiver.try_recv() {
            Ok(Some(result)) => return result,
            Ok(None) => {}
                Err(_) => return Err(json!({ "message": "cancelled" })),
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the command did not answer");
}

#[gpui::test]
fn the_language_servers_of_a_language_come_from_the_running_zed_extensions(cx: &mut TestAppContext) {
    let (_fixture, workbench, cx) = workbench_with_fixture("servers", cx);
    let servers = run(&workbench, cx, "_zed.languageServers", json!("toml")).unwrap();
    assert_eq!(
        servers,
        json!([{ "codeActionKinds": null, "extensionId": "zed.fixture", "extensionName": "Fixture", "languageIds": { "toml": "fixture-toml" }, "languages": ["toml"], "name": "Fixture Server", "optInLanguages": [], "server": "fixture-ls" }])
    );
    assert_eq!(run(&workbench, cx, "_zed.debugAdapters", Value::Null).unwrap(), json!([{ "adapter": "fixture-debug", "extensionId": "zed.fixture", "extensionName": "Fixture" }]));
    assert_eq!(run(&workbench, cx, "_zed.languageServers", json!("rust")).unwrap(), json!([]));
    let status = json!({ "extensionId": "zed.fixture", "server": "fixture-ls" });
    assert_eq!(run(&workbench, cx, "_zed.languageServerStatus", status.clone()).unwrap(), json!({ "status": "none" }));
    workbench.update(cx, |workbench, _| workbench.zed_code.statuses.lock().unwrap().insert(("zed.fixture".into(), "fixture-ls".into()), zed_extensions::InstallationStatus::Downloading));
    assert_eq!(run(&workbench, cx, "_zed.languageServerStatus", status.clone()).unwrap(), json!({ "status": "downloading" }));
    workbench.update(cx, |workbench, cx| workbench.set_running_extensions(Vec::new(), cx));
    workbench.read_with(cx, |workbench, _| assert!(workbench.zed_code.statuses.lock().unwrap().is_empty(), "an uninstalled extension's statuses are gone"));
}

/// extensions/builtin/blood with its committed `extension.wasm`.
fn blood_extension() -> exthost::scan::ScannedExtension {
    exthost::scan::scan_extension(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../extensions/builtin/blood"), true).unwrap()
}

#[gpui::test]
fn the_blood_extension_starts_blood_lsp_from_the_path_or_the_setting(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("code-gpui-blood-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let _fixture = Fixture { dir: dir.clone() };
    let (workbench, cx) = workbench_running(vec![blood_extension()], dir.join("User"), cx);
    workbench.update(cx, |workbench, _| workbench.zed_code.shell_env.set(Arc::new(vec![("PATH".into(), dir.to_string_lossy().into_owned())])).unwrap());
    let servers = run(&workbench, cx, "_zed.languageServers", json!("blood")).unwrap();
    assert_eq!((&servers[0]["extensionId"], &servers[0]["server"], &servers[0]["languageIds"]), (&json!("rscode.blood"), &json!("blood"), &json!({ "blood": "blood" })));

    let request = json!({ "extensionId": "rscode.blood", "folder": dir, "language": "blood", "server": "blood" });
    let missing = run(&workbench, cx, "_zed.languageServerCommand", request.clone()).unwrap_err();
    assert!(missing.as_str().unwrap().contains("blood.binary.path"), "{missing}");

    let blood = dir.join(if cfg!(windows) { "blood.exe" } else { "blood" });
    std::fs::write(&blood, "").unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&blood, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    assert_eq!(run(&workbench, cx, "_zed.languageServerCommand", request.clone()).unwrap(), json!({ "args": ["lsp"], "command": blood, "env": {} }));

    set(&workbench, cx, "blood.binary.path", json!("/opt/blood"));
    assert_eq!(run(&workbench, cx, "_zed.languageServerCommand", request).unwrap(), json!({ "args": ["lsp"], "command": "/opt/blood", "env": {} }));
}

#[test]
fn the_blood_extension_colors_blood_files() {
    let languages = Languages::new(&[blood_extension()]);
    let grammar = languages.grammars.grammar("blood").unwrap();
    let scope_of = |line: &str, text: &str| {
        let at = line.find(text).unwrap();
        let (tokens, _) = grammar.tokenize_line(line, None).unwrap();
        tokens.iter().find(|token| token.start <= at && at < token.end).unwrap().scopes.names().last().unwrap().to_string()
    };
    let line = r#"pub fn page_size() -> u64 { "page ${n + 25}" } // rows"#;
    let expected = [("pub", "storage.modifier.blood"), ("fn", "storage.type.blood"), ("page_size", "entity.name.function.blood"), ("u64", "support.type.primitive.blood"), ("page ", "string.quoted.double.blood"), ("25", "constant.numeric.blood"), ("// rows", "comment.line.double-slash.blood")];
    for (text, scope) in expected {
        assert_eq!(scope_of(line, text), scope, "{text}");
    }
}

#[gpui::test]
fn a_server_needs_code_leaves_out_its_opt_in_languages_and_names_each_language_s_lsp_id(cx: &mut TestAppContext) {
    let packages = [
        Package { code: false, id: "no-code", languages: "languages = [\"TOML\"]", name: "No Code" },
        Package { code: true, id: "opt-in", languages: "languages = [\"TOML\", \"JSON\", \"Plain Text\"]\nopt_in_languages = [\"TOML\"]\nlanguage_ids = { \"JSON\" = \"jsonc\" }", name: "Opt In" },
    ];
    let (_fixture, workbench, cx) = workbench_with_packages("opt-in", &packages, cx);
    let servers = run(&workbench, cx, "_zed.languageServers", Value::Null).unwrap();
    let listed: Vec<(Value, Value, Value, Value)> = servers.as_array().unwrap().iter().map(|server| (server["extensionId"].clone(), server["languages"].clone(), server["optInLanguages"].clone(), server["languageIds"].clone())).collect();
    assert_eq!(listed, [(json!("zed.opt-in"), json!(["json", "plaintext"]), json!(["toml"]), json!({ "json": "jsonc", "plaintext": "plaintext", "toml": "toml" }))]);
    assert_eq!(run(&workbench, cx, "_zed.languageServers", json!("toml")).unwrap(), json!([]));
    assert_eq!(run(&workbench, cx, "_zed.languageServerCommand", json!({ "extensionId": "zed.no-code", "server": "fixture-ls" })), Err(json!("'No Code' has no code")));
}

#[gpui::test]
fn another_extension_s_failing_additions_are_left_out_and_logged_against_it(cx: &mut TestAppContext) {
    let packages = [FIXTURE, Package { name: "Fixture Two", id: "fixture-two", ..FIXTURE }];
    let (fixture, workbench, cx) = workbench_with_packages("additions", &packages, cx);
    let logs = fixture.dir.join("logs/window1");
    workbench.update(cx, |workbench, _| workbench.register_window_log(logs.join("renderer.log")));
    set(&workbench, cx, "fixture-ls.settings", json!({ "fail": true }));
    let request = json!({ "extensionId": "zed.fixture", "language": "toml", "server": "fixture-ls" });
    assert_eq!(run(&workbench, cx, "_zed.languageServerInitializationOptions", request).unwrap(), json!({ "list": [1], "nested": { "extension": true, "user": false } }));
    assert_eq!(notifications(&workbench, cx), Vec::<String>::new());
    let log = std::fs::read_to_string(logs.join("exthost/zed.fixture-two/Fixture Two.log")).unwrap();
    assert!(log.contains("the fixture was asked to fail"), "{log}");
}

#[gpui::test]
fn restricted_mode_runs_no_zed_code(cx: &mut TestAppContext) {
    let (_fixture, workbench, cx) = workbench_with_fixture("restricted", cx);
    workbench.update(cx, |workbench, _| {
        let mut storage = storage::Storage::in_memory();
        let startup = crate::workspace_trust::Startup { empty_window_trusted: false, enabled: true, workspace: None, workspace_storage: &mut storage, user_data: std::path::Path::new("") };
        workbench.workspace_trust = crate::workspace_trust::WorkspaceTrust::new(Arc::new(Mutex::new(storage::Storage::in_memory())), startup);
        assert!(!workbench.workspace_trust.is_trusted());
    });
    let request = json!({ "extensionId": "zed.fixture", "server": "fixture-ls" });
    for command in ["_zed.completionLabels", "_zed.debugAdapter", "_zed.languageServerCommand", "_zed.languageServerInitializationOptions", "_zed.languageServerSchemas", "_zed.languageServerWorkspaceConfiguration"] {
        assert_eq!(run(&workbench, cx, command, request.clone()), Err(json!(RESTRICTED_MODE)), "{command}");
    }
    workbench.read_with(cx, |workbench, _| assert!(workbench.zed_code.instances.is_empty(), "no instance was made"));
}

#[gpui::test]
fn options_merge_the_user_s_over_the_extension_s_and_a_binary_path_skips_the_extension(cx: &mut TestAppContext) {
    let (fixture, workbench, cx) = workbench_with_fixture("options", cx);
    let folder = fixture.dir.join("project");
    std::fs::create_dir_all(&folder).unwrap();
    set(&workbench, cx, "fixture-ls.initializationOptions", json!({ "nested": { "user": true } }));
    set(&workbench, cx, "fixture-ls.settings", json!({ "mode": "strict" }));
    let request = json!({ "extensionId": "zed.fixture", "folder": folder.to_string_lossy(), "language": "toml", "server": "fixture-ls" });
    assert_eq!(run(&workbench, cx, "_zed.languageServerInitializationOptions", request.clone()).unwrap(), json!({ "list": [1], "nested": { "extension": true, "user": true } }));
    assert_eq!(run(&workbench, cx, "_zed.languageServerWorkspaceConfiguration", request.clone()).unwrap(), json!({ "fixture": { "mode": "strict" } }));
    set(&workbench, cx, "fixture-ls.binary.path", json!("/opt/fixture/server"));
    set(&workbench, cx, "fixture-ls.binary.arguments", json!(["--stdio"]));
    assert_eq!(run(&workbench, cx, "_zed.languageServerCommand", request).unwrap(), json!({ "args": ["--stdio"], "command": "/opt/fixture/server", "env": {} }));
}

#[gpui::test]
fn completion_labels_and_debug_adapters_come_from_the_extension(cx: &mut TestAppContext) {
    let (fixture, workbench, cx) = workbench_with_fixture("labels", cx);
    let labels = run(&workbench, cx, "_zed.completionLabels", json!({ "completions": [{ "detail": "i32", "kind": 3, "label": "name" }], "extensionId": "zed.fixture", "server": "fixture-ls" })).unwrap();
    assert_eq!(labels, json!([{ "detail": ": i32", "filterRange": [0, 4], "label": "name", "text": "name: i32" }]));
    let adapter = run(&workbench, cx, "_zed.debugAdapter", json!({ "adapter": "fixture-debug", "configuration": { "name": "Run", "request": "launch", "type": "fixture-debug" }, "extensionId": "zed.fixture" })).unwrap();
    assert_eq!((adapter["request"].clone(), adapter["configuration"]["name"].clone(), adapter["connection"]["host"].clone()), (json!("launch"), json!("Run"), json!("127.0.0.1")));
    assert!(Path::new(adapter["command"].as_str().unwrap()).ends_with("globalStorage/zed.fixture/adapter/run"), "{adapter}");
    let installed = json!(fixture.dir.join("adapter"));
    set(&workbench, cx, "fixture-debug.binary.path", installed.clone());
    let attach = run(&workbench, cx, "_zed.debugAdapter", json!({ "adapter": "fixture-debug", "configuration": { "name": "Attach", "processId": 7, "type": "fixture-debug" }, "extensionId": "zed.fixture" })).unwrap();
    assert_eq!((attach["request"].clone(), attach["configuration"]["request"].clone(), attach["command"].clone()), (json!("attach"), json!("attach"), installed));
    let schemas = run(&workbench, cx, "_zed.languageServerSchemas", json!({ "extensionId": "zed.fixture", "server": "fixture-ls" })).unwrap();
    assert_eq!(schemas, json!({ "initializationOptions": null, "workspaceConfiguration": null }));
}

#[gpui::test]
fn a_failing_extension_answers_its_message_and_logs_it_without_a_notification(cx: &mut TestAppContext) {
    let (fixture, workbench, cx) = workbench_with_fixture("failure", cx);
    let logs = fixture.dir.join("logs/window1");
    workbench.update(cx, |workbench, _| workbench.register_window_log(logs.join("renderer.log")));
    set(&workbench, cx, "fixture-ls.settings", json!({ "fail": true }));
    let request = json!({ "extensionId": "zed.fixture", "language": "toml", "server": "fixture-ls" });
    for _ in 0..2 {
        assert_eq!(run(&workbench, cx, "_zed.languageServerCommand", request.clone()), Err(json!("the fixture was asked to fail")));
    }
    assert_eq!(notifications(&workbench, cx), Vec::<String>::new());
    let log = std::fs::read_to_string(logs.join("exthost/zed.fixture/Fixture.log")).unwrap();
    assert_eq!(log.matches("the fixture was asked to fail").count(), 2, "{log}");
}

#[gpui::test]
fn the_bridge_reads_the_zed_extensions_again_once_the_window_knows_them(cx: &mut TestAppContext) {
    let (_fixture, workbench, cx) = workbench_with_fixture("bridge-refresh", cx);
    let (sender, messages) = std::sync::mpsc::channel::<HostMessage>();
    let bridge_calls = || messages.try_iter().filter(|message| message.method == "$executeContributedCommand" && message.args == [json!(BRIDGE_EXTENSIONS_CHANGED)]).count();
    let running = workbench.update(cx, |workbench, cx| {
        workbench.host = HostSync::new(sender);
        let running = workbench.extensions.clone();
        workbench.set_running_extensions(Vec::new(), cx);
        workbench.set_running_extensions(running.clone(), cx);
        running
    });
    assert_eq!(bridge_calls(), 0, "no bridge registered its command");
    workbench.update(cx, |workbench, cx| {
        let registration = workbench.commands.register(BRIDGE_EXTENSIONS_CHANGED, |_, _, _, _| Outcome::done());
        workbench.extension_commands.insert(BRIDGE_EXTENSIONS_CHANGED.to_owned(), registration);
        workbench.set_running_extensions(running.clone(), cx);
    });
    assert_eq!(bridge_calls(), 0, "the Zed extensions did not change");
    workbench.update(cx, |workbench, cx| workbench.set_running_extensions(Vec::new(), cx));
    assert_eq!(bridge_calls(), 1);
    assert_eq!(run(&workbench, cx, "_zed.debugAdapters", Value::Null).unwrap(), json!([]), "the bridge asks after the window knows the extensions");
}

#[gpui::test]
fn remapping_a_language_drops_the_old_zed_instance(cx: &mut TestAppContext) {
    let (_fixture, workbench, cx) = workbench_with_fixture("remap", cx);
    workbench.update(cx, |workbench, _| {
        let mut previous = workbench.extensions.clone();
        Arc::make_mut(&mut previous[0].description)["contributes"]["languages"] = json!([{ "id": "toml", "zedName": "TOML" }]);
        let settings = workbench.settings.clone();
        workbench.zed_code.target(&settings, &previous[0]).unwrap();
        workbench.zed_code.retain_running(&previous, &previous);
        assert_eq!(workbench.zed_code.instances.len(), 1);
        let mut remapped = previous.clone();
        Arc::make_mut(&mut remapped[0].description)["contributes"]["languages"][0]["id"] = json!("another-toml");
        workbench.zed_code.retain_running(&previous, &remapped);
        assert!(workbench.zed_code.instances.is_empty());
    });
}

/// A language server that logs what it receives as JSON lines to `$FAKE_SERVER_LOG`, each with the root it was
/// started for, asks for three configuration sections once initialized and answers a hover over `package`.
const FAKE_SERVER: &str = r#"
const fs = require('node:fs');
let root = null;
const log = record => fs.appendFileSync(process.env.FAKE_SERVER_LOG, JSON.stringify({ root, ...record }) + '\n');
const send = message => {
	const body = Buffer.from(JSON.stringify({ jsonrpc: '2.0', ...message }));
	process.stdout.write(Buffer.concat([Buffer.from(`Content-Length: ${body.length}\r\n\r\n`), body]));
};
const receive = message => {
	if (message.method === 'initialize') {
		root = message.params.rootUri;
		log({ initializationOptions: message.params.initializationOptions, method: message.method, workspaceFolders: message.params.workspaceFolders });
		send({ id: message.id, result: { capabilities: { hoverProvider: true, textDocumentSync: 1 } } });
	} else if (message.method === 'initialized') {
		send({ id: 'configuration', method: 'workspace/configuration', params: { items: [{ section: 'fixture' }, { section: 'missing' }, {}] } });
	} else if (message.id === 'configuration') {
		log({ error: message.error, method: 'workspace/configuration', result: message.result });
	} else if (message.method === 'workspace/didChangeConfiguration') {
		log({ method: message.method, settings: message.params.settings });
	} else if (message.method === 'textDocument/didOpen') {
		log({ languageId: message.params.textDocument.languageId, method: message.method, uri: message.params.textDocument.uri });
	} else if (message.method === 'textDocument/hover') {
		log({ method: message.method, position: message.params.position, uri: message.params.textDocument.uri });
		send({ id: message.id, result: { contents: { kind: 'markdown', value: 'Fixture **hover**' }, range: { end: { character: 8, line: 0 }, start: { character: 1, line: 0 } } } });
	} else if (message.method === 'shutdown') {
		log({ method: message.method });
		send({ id: message.id, result: null });
	} else if (message.method === 'exit') {
		log({ method: message.method });
		process.exit(0);
	}
};
let buffer = Buffer.alloc(0);
process.stdin.on('end', () => process.exit(0));
process.stdin.on('data', chunk => {
	buffer = Buffer.concat([buffer, chunk]);
	for (let end = buffer.indexOf('\r\n\r\n'); end >= 0; end = buffer.indexOf('\r\n\r\n')) {
		const length = Number(/Content-Length: (\d+)/i.exec(buffer.subarray(0, end).toString())[1]);
		if (buffer.length < end + 4 + length) {
			return;
		}
		const message = JSON.parse(buffer.subarray(end + 4, end + 4 + length).toString());
		buffer = buffer.subarray(end + 4 + length);
		receive(message);
	}
});
"#;

/// A TCP debug adapter: listens on `--port`, answers every request with success, and starts a helper process,
/// writing its own and the helper's process id beside itself.
#[cfg(unix)]
const FAKE_ADAPTER: &str = r#"#!/usr/bin/env bun
const fs = require('node:fs');
const net = require('node:net');
const helper = require('node:child_process').spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], { stdio: 'ignore' });
fs.writeFileSync(`${__filename}.pids`, `${process.pid} ${helper.pid}`);
const port = Number(process.argv[process.argv.indexOf('--port') + 1]);
net.createServer(socket => {
	let buffer = Buffer.alloc(0);
	socket.on('data', chunk => {
		buffer = Buffer.concat([buffer, chunk]);
		for (let end = buffer.indexOf('\r\n\r\n'); end >= 0; end = buffer.indexOf('\r\n\r\n')) {
			const length = Number(/Content-Length: (\d+)/i.exec(buffer.subarray(0, end).toString())[1]);
			if (buffer.length < end + 4 + length) {
				return;
			}
			const request = JSON.parse(buffer.subarray(end + 4, end + 4 + length).toString());
			buffer = buffer.subarray(end + 4 + length);
			const body = Buffer.from(JSON.stringify({ command: request.command, request_seq: request.seq, seq: request.seq, success: true, type: 'response' }));
			socket.write(Buffer.concat([Buffer.from(`Content-Length: ${body.length}\r\n\r\n`), body]));
		}
	});
}).listen(port, '127.0.0.1');
"#;

/// Whether a process runs: it has an entry in `/proc` that is not a zombie.
#[cfg(target_os = "linux")]
fn alive(pid: &str) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| stat.rsplit_once(") ").is_some_and(|(_, rest)| !rest.starts_with('Z')))
}

/// The bridge (extensions/builtin/zed-support) in a real extension host, through the `_zed.*` commands: the fixture
/// extension's server starts for a TOML file of the workspace folder and for a loose one, each with its folder as
/// root, the user's options merged over the extension's and the language id of the manifest's `language_ids`; it gets
/// its configuration on request and after `initialized`, and its hover reaches `_executeHoverProvider` and the
/// editor's hover. It gets its configuration again on a `<server>.settings` change, restarts on a
/// `<server>.binary.*` change and stops with the extension. A launch configuration of the extension's debugger
/// resolves to the adapter's request and runs over the bridge's relay to its TCP adapter, which stops with the
/// session, the processes it started too.
#[gpui::test]
#[ignore = "starts the extension host and a language server: bun port/tools/build/build-exthost, then port/tools/checks/cargo-test -p app --ignored the_bridge"]
fn the_bridge_starts_a_zed_server_with_the_extension_s_options_and_configuration(cx: &mut TestAppContext) {
    use exthost::main_thread_configuration::{MainThreadConfiguration, changed_args};
    use exthost::rpc::Arg;
    use exthost::session::{Session, SessionPaths, init_data, workspace_data};
    use exthost::{ExtensionHost, HostOptions, Runtime};
    use std::time::{Duration, Instant};

    let (fixture, workbench, cx) = workbench_with_fixture("bridge", cx);
    let (host_sender, host_messages) = std::sync::mpsc::channel::<HostMessage>();
    workbench.update(cx, |workbench, _| workbench.host = HostSync::new(host_sender));
    let folder = fixture.dir.join("project");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("Cargo.toml"), "[package]\n").unwrap();
    let loose = fixture.dir.join("loose");
    std::fs::create_dir_all(&loose).unwrap();
    std::fs::write(loose.join("notes.toml"), "a = 1\n").unwrap();
    let server = fixture.dir.join("server.js");
    std::fs::write(&server, FAKE_SERVER).unwrap();
    let log = fixture.dir.join("server.log");
    set(&workbench, cx, "fixture-ls.binary.path", json!(Runtime::Bun.executable()));
    set(&workbench, cx, "fixture-ls.binary.arguments", json!([server]));
    set(&workbench, cx, "fixture-ls.binary.env", json!({ "FAKE_SERVER_LOG": log }));
    set(&workbench, cx, "fixture-ls.initializationOptions", json!({ "nested": { "user": true } }));
    set(&workbench, cx, "fixture-ls.settings", json!({ "mode": "strict" }));

    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut extensions = workbench.read_with(cx, |workbench, _| workbench.extensions.clone());
    extensions.push(exthost::scan::scan_extension(&checkout.join("extensions/builtin/zed-support"), true).unwrap());
    let user_data = fixture.dir.join("host-data");
    let workspace = config::workspace::Workspace::folder(folder.clone());
    let paths = SessionPaths { app_root: Path::new(env!("VSCODE_SRC")), user_data: &user_data, workspace: Some(&workspace) };
    let init = init_data(&paths, &extensions, "1.151.0");
    let entry = checkout.join("out-exthost/bootstrap-exthost.js");
    let host = ExtensionHost::start(HostOptions { runtime: Runtime::Bun, entry: &entry, extra_env: vec![], extra_args: vec![], inbox: Default::default() }, &init).unwrap();
    let mut session = Session::new(host);
    let settings = workbench.read_with(cx, |workbench, _| workbench.settings.clone());
    session.configuration = Some(MainThreadConfiguration::new(settings.clone(), false));
    let (sender, requests) = std::sync::mpsc::channel();
    let (_replies, replies) = std::sync::mpsc::channel();
    session.forward(crate::main_thread_commands::path, move |request| drop(sender.send(request)), replies);
    session.start(&extensions, Some(workspace_data(&init, &workspace))).unwrap();
    let document = |path: PathBuf| json!({ "EOL": "\n", "encoding": "utf8", "isDirty": false, "languageId": "toml", "lines": ["[package]", ""], "uri": { "$mid": 1, "path": path, "scheme": "file" }, "versionId": 1 });
    session.notify("ExtHostDocumentsAndEditors", "$acceptDocumentsAndEditorsDelta", vec![json!({ "addedDocuments": [document(folder.join("Cargo.toml")), document(loose.join("notes.toml"))] })]);

    cx.executor().allow_parking();
    let registrations = std::cell::RefCell::new(Vec::new());
    let adapter_messages = std::cell::RefCell::new(Vec::new());
    let hover_providers = std::cell::Cell::new(0);
    let hovers_asked = std::cell::RefCell::new(Vec::new());
    let serve = |session: &mut Session, cx: &mut VisualTestContext| {
        session.pump(Duration::from_millis(50)).unwrap();
        for message in host_messages.try_iter().filter(|message| message.method == "$provideHover") {
            let req = session.notify_cancellable(message.proxy, message.method, message.args);
            hovers_asked.borrow_mut().push((req, message.reply.expect("a call")));
        }
        let asked = std::mem::take(&mut *hovers_asked.borrow_mut());
        for (req, reply) in asked {
            match session.take_result(req) {
                Some(result) => drop(reply.send(result)),
                None => hovers_asked.borrow_mut().push((req, reply)),
            }
        }
        cx.run_until_parked();
        for request in requests.try_iter() {
            let answer = match (request.proxy, request.method.as_str(), request.args.first().and_then(Value::as_str)) {
                ("MainThreadCommands", "$executeCommand", Some(command)) if command.starts_with("_zed.") => {
                    run(&workbench, cx, command, request.args[1][0].clone()).map_err(|message| crate::commands::error_value(message.as_str().unwrap_or_default()))
                }
                ("MainThreadDebugService", "$registerDebugAdapterDescriptorFactory" | "$registerDebugConfigurationProvider", _) => {
                    registrations.borrow_mut().push((request.method.clone(), request.args.clone()));
                    Ok(Value::Null)
                }
                ("MainThreadLanguageFeatures", "$registerHoverProvider", _) => {
                    workbench.update(cx, |workbench, _| workbench.language_features.register("$registerHoverProvider", request.args.clone()));
                    hover_providers.set(hover_providers.get() + 1);
                    Ok(Value::Null)
                }
                ("MainThreadDebugService", "$acceptDAMessage", _) => {
                    adapter_messages.borrow_mut().push(request.args[1].clone());
                    Ok(Value::Null)
                }
                _ => Ok(Value::Null),
            };
            session.reply(request.req, answer);
        }
    };
    let received = || -> Vec<Value> { std::fs::read_to_string(&log).unwrap_or_default().lines().map(|line| serde_json::from_str(line).unwrap()).collect() };
    let uri = |path: &Path| format!("file://{}", path.display());
    let roots = [uri(&folder), uri(&loose)];
    let count = |received: &[Value], root: &str, method: &str| received.iter().filter(|record| record["root"] == root && record["method"] == method).count();
    let until = |session: &mut Session, cx: &mut VisualTestContext, what: &str, done: &dyn Fn(&[Value]) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !done(&received()) {
            assert!(Instant::now() < deadline, "{what}: {:#?}\nactivated: {:?} {:?}\nconsole: {:#?}", received(), session.log.activated, session.log.activation_errors, session.log.console);
            serve(session, cx);
        }
    };
    let configure = |session: &mut Session, key: &str, value: Value| {
        let mut settings = settings.lock().unwrap();
        let change = settings.update_value(key, Some(&value), config::service::Target::User, None, &[]).unwrap();
        session.notify("ExtHostConfiguration", "$acceptConfigurationChanged", changed_args(&settings, false, &change));
    };

    let started = ["initialize", "textDocument/didOpen", "workspace/configuration", "workspace/didChangeConfiguration"];
    until(&mut session, cx, "both servers start", &|received| roots.iter().all(|root| started.iter().all(|method| count(received, root, method) == 1)));
    let record = |root: &str, method: &str| received().into_iter().find(|record| record["root"] == root && record["method"] == method).unwrap();
    for (root, name) in roots.iter().zip(["project", "loose"]) {
        let initialize = record(root, "initialize");
        assert_eq!(initialize["initializationOptions"], json!({ "list": [1], "nested": { "extension": true, "user": true } }));
        assert_eq!(initialize["workspaceFolders"], json!([{ "name": name, "uri": root }]));
        assert_eq!(record(root, "workspace/configuration")["result"], json!([{ "mode": "strict" }, null, { "fixture": { "mode": "strict" } }]));
        assert_eq!(record(root, "workspace/didChangeConfiguration")["settings"], json!({ "fixture": { "mode": "strict" } }));
        assert_eq!(record(root, "textDocument/didOpen")["languageId"], json!("fixture-toml"));
    }

    let deadline = Instant::now() + Duration::from_secs(30);
    while hover_providers.get() < 2 {
        assert!(Instant::now() < deadline, "the servers' hover providers did not register: {:#?}", session.log.console);
        serve(&mut session, cx);
    }
    let cargo_toml = folder.join("Cargo.toml");
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.open_file(cargo_toml.clone(), true, window, cx);
        workbench.editors.active_mut().unwrap().document_mut().language_id = "toml".into();
    });
    let hover_range = json!({ "endColumn": 9, "endLineNumber": 1, "startColumn": 2, "startLineNumber": 1 });
    let outcome = workbench.update_in(cx, |workbench, window, cx| {
        let uri = json!({ "$mid": 1, "path": cargo_toml, "scheme": "file" });
        workbench.execute_command("_executeHoverProvider", vec![uri, json!({ "column": 3, "lineNumber": 1 })], window, cx)
    });
    let Outcome::Pending(mut hovers) = outcome else { panic!("the providers answer later") };
    let deadline = Instant::now() + Duration::from_secs(30);
    let hovers = loop {
        if let Ok(Some(hovers)) = hovers.try_recv() {
            break hovers.unwrap();
        }
        assert!(Instant::now() < deadline, "_executeHoverProvider did not answer: {:#?}", received());
        serve(&mut session, cx);
    };
    let hovers = hovers.as_array().unwrap();
    assert_eq!(hovers.len(), 1, "{hovers:#?}");
    assert_eq!((hovers[0]["contents"][0]["value"].clone(), hovers[0]["range"].clone()), (json!("Fixture **hover**"), hover_range));
    let asked = record(&roots[0], "textDocument/hover");
    assert_eq!((asked["position"].clone(), asked["uri"].clone()), (json!({ "character": 2, "line": 0 }), json!(uri(&cargo_toml))));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("editor.action.showHover", vec![], window, cx)));
    let shown = |cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, _| workbench.content_hover.shown.is_some().then(|| workbench.hover_accessible_content(None, window)));
    let deadline = Instant::now() + Duration::from_secs(30);
    while !shown(cx).is_some_and(|content| content.contains("Fixture hover")) {
        assert!(Instant::now() < deadline, "the editor's hover did not show the server's hover: {:?}", shown(cx));
        serve(&mut session, cx);
    }

    configure(&mut session, "fixture-ls.settings", json!({ "mode": "relaxed" }));
    let relaxed = |received: &[Value], root: &str| received.iter().any(|record| record["root"] == root && record["settings"] == json!({ "fixture": { "mode": "relaxed" } }));
    until(&mut session, cx, "a settings change sends the configuration", &|received| roots.iter().all(|root| relaxed(received, root)));

    configure(&mut session, "fixture-ls.binary.arguments", json!([server, "--restarted"]));
    until(&mut session, cx, "a binary change restarts the servers", &|received| roots.iter().all(|root| count(received, root, "exit") == 1 && count(received, root, "workspace/didChangeConfiguration") == 3));
    assert!(roots.iter().all(|root| count(&received(), root, "initialize") == 2), "{:#?}", received());

    let registered: Vec<(String, Value)> = registrations.borrow().iter().map(|(method, args)| (method.clone(), args[0].clone())).collect();
    assert_eq!(registered, [("$registerDebugAdapterDescriptorFactory".to_owned(), json!("fixture-debug")), ("$registerDebugConfigurationProvider".to_owned(), json!("fixture-debug"))], "{:#?}", session.log.console);
    let handle = registrations.borrow()[1].1[5].clone();
    let configuration = json!({ "name": "Run", "preLaunchTask": "build", "request": "launch", "type": "fixture-debug" });
    let folder_uri = json!({ "$mid": 1, "path": folder, "scheme": "file" });
    let call = |session: &mut Session, cx: &mut VisualTestContext, method: &str, args: Vec<Arg>| {
        let req = session.send_request("ExtHostDebugService", method, args);
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(result) = session.take_result(req) {
                break result.unwrap_or_else(|error| panic!("{method}: {error}\nconsole: {:#?}", session.log.console));
            }
            assert!(Instant::now() < deadline, "{method} did not answer");
            serve(session, cx);
        }
    };
    let resolved = call(&mut session, cx, "$resolveDebugConfigurationWithSubstitutedVariables", vec![Arg::Json(handle.clone()), Arg::Json(folder_uri.clone()), Arg::Json(configuration)]);
    assert_eq!((resolved["name"].clone(), resolved["preLaunchTask"].clone(), resolved["request"].clone(), resolved["type"].clone()), (json!("Run"), json!("build"), json!("launch"), json!("fixture-debug")));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let adapter = fixture.dir.join("adapter.js");
        std::fs::write(&adapter, FAKE_ADAPTER).unwrap();
        std::fs::set_permissions(&adapter, std::fs::Permissions::from_mode(0o755)).unwrap();
        set(&workbench, cx, "fixture-debug.binary.path", json!(adapter));
        let resolved = call(&mut session, cx, "$resolveDebugConfigurationWithSubstitutedVariables", vec![Arg::Json(handle), Arg::Json(folder_uri.clone()), Arg::Json(json!({ "name": "Run", "request": "launch", "type": "fixture-debug" }))]);
        let debug_session = json!({ "configuration": resolved, "folderUri": folder_uri, "id": "fixture-session", "name": "Run", "type": "fixture-debug" });
        call(&mut session, cx, "$startDASession", vec![Arg::Json(json!(1)), Arg::Json(debug_session)]);
        session.notify("ExtHostDebugService", "$sendDAMessage", vec![json!(1), json!({ "arguments": { "adapterID": "fixture-debug" }, "command": "initialize", "seq": 1, "type": "request" })]);
        let deadline = Instant::now() + Duration::from_secs(30);
        while adapter_messages.borrow().is_empty() {
            assert!(Instant::now() < deadline, "the adapter did not answer: {:#?}", session.log.console);
            serve(&mut session, cx);
        }
        let response = adapter_messages.borrow()[0].clone();
        assert_eq!((response["command"].clone(), response["request_seq"].clone(), response["success"].clone()), (json!("initialize"), json!(1), json!(true)));
        #[cfg(target_os = "linux")]
        let pids = std::fs::read_to_string(fixture.dir.join("adapter.js.pids")).unwrap();
        call(&mut session, cx, "$stopDASession", vec![Arg::Json(json!(1))]);
        #[cfg(target_os = "linux")]
        {
            let deadline = Instant::now() + Duration::from_secs(10);
            while pids.split(' ').any(alive) {
                assert!(Instant::now() < deadline, "the adapter's processes {pids} still run");
                serve(&mut session, cx);
            }
        }
    }

    let without_fixture: Vec<_> = workbench.read_with(cx, |workbench, _| workbench.extensions.iter().filter(|extension| extension.id != "zed.fixture").cloned().collect());
    workbench.update(cx, |workbench, cx| workbench.set_running_extensions(without_fixture, cx));
    session.delta_extensions(&[], &["zed.fixture".to_owned()]).unwrap();
    session.send_request("ExtHostCommands", "$executeContributedCommand", vec![Arg::Json(json!(BRIDGE_EXTENSIONS_CHANGED))]);
    until(&mut session, cx, "stopping the extension stops its servers", &|received| roots.iter().all(|root| count(received, root, "exit") == 2));
}

#[gpui::test]
fn rscode_wasm_commands_follow_workspace_trust_update_and_removal(cx: &mut TestAppContext) {
    let (fixture, workbench, cx) = workbench_with_packages("rscode", &[], cx);
    let dir = fixture.dir.join("example");
    std::fs::create_dir_all(&dir).unwrap();
    let mut manifest: Value = serde_json::from_str(include_str!("../../../../../../extensions/examples/rust/package.json")).unwrap();
    std::fs::write(dir.join("package.json"), manifest.to_string()).unwrap();
    let extension = exthost::scan::scan_extension(&dir, false).unwrap();
    let command = "example.rust.answer";
    workbench.update(cx, |workbench, cx| {
        let mut storage = storage::Storage::in_memory();
        let startup = crate::workspace_trust::Startup { empty_window_trusted: false, enabled: true, workspace: None, workspace_storage: &mut storage, user_data: Path::new("") };
        workbench.workspace_trust = crate::workspace_trust::WorkspaceTrust::new(Arc::new(Mutex::new(storage::Storage::in_memory())), startup);
        workbench.set_running_extensions(vec![extension], cx);
    });
    assert_eq!(run(&workbench, cx, command, Value::Null), Err(json!("Trust the workspace to run WebAssembly commands.")));
    std::fs::copy(zed_extensions::test_support::rscode_component(), dir.join("extension.wasm")).unwrap();
    workbench.update(cx, |workbench, _| workbench.workspace_trust = Default::default());
    assert_eq!(run(&workbench, cx, command, Value::Null), Ok(json!(42)));
    manifest["version"] = json!("2.0.0");
    manifest["contributes"]["commands"][0]["command"] = json!("example.updated");
    std::fs::write(dir.join("package.json"), manifest.to_string()).unwrap();
    let updated = exthost::scan::scan_extension(&dir, false).unwrap();
    workbench.update(cx, |workbench, cx| {
        workbench.set_running_extensions(vec![updated], cx);
        assert!(workbench.commands.get(command).is_none());
        assert!(workbench.commands.get("example.updated").is_some());
        workbench.set_running_extensions(Vec::new(), cx);
        assert!(workbench.commands.get("example.updated").is_none());
    });
}
