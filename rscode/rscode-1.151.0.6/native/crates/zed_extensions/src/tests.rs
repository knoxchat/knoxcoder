use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use futures::executor::block_on;
use serde_json::{Value, json};

use crate::test_support::{TestHost, fixture};
use crate::{Completion, DebugRequestKind, DebugTaskDefinition, Endpoints, Extension, ExtensionInfo, InstallationStatus, Limits, Project, TcpTemplate, Worktree, api_version};

pub(crate) struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(name: &str) -> TempDir {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!("zed-extensions-{name}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path.canonicalize().unwrap())
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

/// GitHub's releases API and a download, on a local port: the base URL.
fn serve_github() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let asset = |version: &str| json!({ "browser_download_url": format!("{base}/server-{version}.gz"), "digest": "sha256:00", "name": "server.gz" });
    let releases = json!([
        { "assets": [asset("v2.0.0-rc")], "draft": false, "prerelease": true, "tag_name": "v2.0.0-rc" },
        { "assets": [], "draft": false, "prerelease": false, "tag_name": "v1.1.0" },
        { "assets": [asset("v1.0.0")], "draft": false, "prerelease": false, "tag_name": "v1.0.0" },
    ]);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = Vec::new();
            let mut buffer = [0; 4096];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut buffer).unwrap_or(0);
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
            }
            let request = String::from_utf8_lossy(&request);
            let path = request.split_whitespace().nth(1).unwrap_or_default().to_owned();
            let (status, body) = match path.as_str() {
                "/repos/fixture/server/releases?per_page=100" => ("200 OK", releases.to_string().into_bytes()),
                "/repos/fixture/server/releases/tags/v1.0.0" => ("200 OK", releases[2].to_string().into_bytes()),
                "/server-v1.0.0.gz" => ("200 OK", gzip(b"server-binary\n")),
                _ => ("404 Not Found", b"{}".to_vec()),
            };
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(&body);
        }
    });
    base
}

struct Setup {
    extension: Extension,
    host: Arc<TestHost>,
    project: Project,
    work_dir: PathBuf,
    _folders: Vec<TempDir>,
}

fn setup(name: &str, settings: Value) -> Setup {
    setup_with_limits(name, settings, Limits::default())
}

fn setup_with_limits(name: &str, settings: Value, limits: Limits) -> Setup {
    let package = fixture(name);
    let work = TempDir::new("work");
    let root = TempDir::new("root");
    let tools = TempDir::new("tools");
    std::fs::write(root.0.join("fixture.txt"), "from the worktree\n").unwrap();
    let tool = tools.0.join("fixture-tool");
    std::fs::write(&tool, "#!/bin/sh\n").unwrap();
    crate::work_dir::make_executable(&tool).unwrap();
    let settings = settings.as_object().unwrap().iter().map(|(key, value)| (key.clone(), value.clone())).collect();
    let host = Arc::new(TestHost { settings, ..TestHost::default() });
    let info = ExtensionInfo { id: "fixture".into(), languages: vec![("TOML".into(), "toml".into())], location: package, work_dir: work.0.join("zed.fixture") };
    let base = serve_github();
    let extension = Extension::new(info.clone(), host.clone(), Endpoints { github: base.clone(), npm: base }, limits);
    let shell_env = Arc::new(vec![("FIXTURE_SHELL".to_owned(), "from the shell".to_owned()), ("PATH".to_owned(), tools.0.to_string_lossy().into_owned())]);
    let project = Project { worktree: 7, worktrees: vec![Worktree { id: 7, root: root.0.clone(), shell_env }] };
    Setup { extension, host, project, work_dir: info.work_dir, _folders: vec![work, root, tools] }
}

#[test]
fn the_fixtures_name_their_api_versions() {
    assert_eq!(api_version(&std::fs::read(fixture("api-0.7").join("extension.wasm")).unwrap()), Some((0, 7, 0)));
    for (name, version) in [("api-0.0.1", (0, 0, 1)), ("api-0.0.4", (0, 0, 4)), ("api-0.0.6", (0, 0, 6)), ("api-0.1", (0, 1, 0)), ("api-0.5", (0, 5, 0)), ("api-0.8", (0, 8, 0))] {
        assert_eq!(api_version(&std::fs::read(fixture(name).join("extension.wasm")).unwrap()), Some(version), "{name}");
    }
    assert_eq!(api_version(b"\0asm\x01\0\0\0"), None);
}

#[test]
fn a_language_server_command_downloads_its_server_and_reads_the_worktree_and_the_settings() {
    let setup = setup("api-0.7", json!({ "fixture-ls.binary.arguments": ["--stdio"], "[toml]editor.tabSize": 2 }));
    let command = block_on(setup.extension.language_server_command("fixture-ls".into(), "TOML".into(), setup.project.clone())).unwrap();
    let binary = setup.work_dir.join("server-v1.0.0/server");
    assert_eq!(command.command, binary.to_string_lossy());
    let tool = setup._folders[2].0.join("fixture-tool").to_string_lossy().into_owned();
    assert_eq!(command.args, ["from the worktree", tool.as_str(), "from the shell", "run", "server-binary", "v1.0.0"]);
    assert_eq!(command.env, [("ARGUMENTS".to_owned(), "--stdio".to_owned()), ("TAB_SIZE".to_owned(), "2".to_owned())]);
    #[cfg(unix)]
    assert_ne!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&binary).unwrap().permissions()) & 0o111, 0);
    let statuses = setup.host.statuses.lock().unwrap().clone();
    assert_eq!(statuses, [("fixture".to_owned(), "fixture-ls".to_owned(), InstallationStatus::Downloading), ("fixture".to_owned(), "fixture-ls".to_owned(), InstallationStatus::None)]);
}

#[test]
fn options_configuration_and_labels_come_from_the_extension() {
    let setup = setup("api-0.7", json!({ "fixture-ls.settings": { "mode": "strict" } }));
    let extension = &setup.extension;
    let options = block_on(extension.language_server_initialization_options("fixture-ls".into(), "TOML".into(), setup.project.clone())).unwrap();
    assert_eq!(options, Some(json!({ "list": [1], "nested": { "extension": true, "user": false } })));
    let configuration = block_on(extension.language_server_workspace_configuration("fixture-ls".into(), setup.project.clone())).unwrap();
    assert_eq!(configuration, Some(json!({ "fixture": { "mode": "strict" } })));
    let additional = block_on(extension.language_server_additional_initialization_options("fixture-ls".into(), "other-ls".into(), setup.project.clone())).unwrap();
    assert_eq!(additional, Some(json!({ "fromFixture": true, "list": [2] })));
    let none = block_on(extension.language_server_additional_initialization_options("fixture-ls".into(), "fixture-ls".into(), setup.project.clone())).unwrap();
    assert_eq!(none, None);
    let completions = vec![Completion { detail: Some("i32".into()), kind: Some(3), label: "name".into(), ..Completion::default() }];
    let labels = block_on(extension.labels_for_completions("fixture-ls".into(), completions)).unwrap();
    assert_eq!(labels.len(), 1);
    let label = labels[0].clone().unwrap();
    assert_eq!((label.text.as_str(), label.filter_range), ("name: i32", 0..4));
}

#[test]
fn a_debug_adapter_binary_gets_a_free_port_and_the_request_of_its_configuration() {
    let setup = setup("api-0.7", json!({}));
    let config = json!({ "request": "attach", "program": "main" });
    let definition = DebugTaskDefinition { adapter: "fixture-debug".into(), config: config.to_string(), label: "Attach".into(), tcp_connection: Some(TcpTemplate::default()) };
    let binary = block_on(setup.extension.get_dap_binary("fixture-debug".into(), definition, None, setup.project.clone())).unwrap();
    let connection = binary.connection.clone().unwrap();
    assert_eq!(connection.host, std::net::IpAddr::from([127, 0, 0, 1]));
    assert_ne!(connection.port, 0);
    assert_eq!(binary.arguments, ["--port".to_owned(), connection.port.to_string()]);
    assert_eq!(binary.command, Some(setup.work_dir.join("adapter/run").to_string_lossy().into_owned()));
    assert_eq!((binary.request, binary.configuration.as_str()), (DebugRequestKind::Attach, config.to_string().as_str()));
    assert_eq!(block_on(setup.extension.dap_request_kind("fixture-debug".into(), json!({ "request": "launch" }))), Ok(DebugRequestKind::Launch));
    assert_eq!(block_on(setup.extension.dap_request_kind("fixture-debug".into(), json!({ "processId": 7 }))), Ok(DebugRequestKind::Attach));
    let error = block_on(setup.extension.dap_request_kind("fixture-debug".into(), json!({}))).unwrap_err();
    assert_eq!(error.message, "the configuration has no request");
}

#[test]
fn an_extension_error_is_its_message_and_a_trap_starts_a_fresh_instance() {
    let failing = setup("api-0.7", json!({ "fixture-ls.settings": { "fail": true } }));
    let error = block_on(failing.extension.language_server_command("fixture-ls".into(), "TOML".into(), failing.project.clone())).unwrap_err();
    assert_eq!(error.message, "the fixture was asked to fail");
    let trapping = setup("api-0.7", json!({ "fixture-ls.settings": { "trap": true } }));
    let error = block_on(trapping.extension.language_server_command("fixture-ls".into(), "TOML".into(), trapping.project.clone())).unwrap_err();
    assert!(error.message.contains("unreachable"), "{error:?}");
    assert!(error.detail.contains("wasm backtrace"), "{}", error.detail);
    let options = block_on(trapping.extension.language_server_initialization_options("fixture-ls".into(), "TOML".into(), trapping.project.clone())).unwrap();
    assert!(options.is_some());
}

#[test]
fn stopping_an_extension_interrupts_its_running_call() {
    let setup = setup("api-0.7", json!({ "fixture-ls.settings": { "spin": true } }));
    let call = setup.extension.language_server_command("fixture-ls".into(), "TOML".into(), setup.project.clone());
    std::thread::sleep(std::time::Duration::from_millis(200));
    let started = std::time::Instant::now();
    setup.extension.stop();
    let error = block_on(call).unwrap_err();
    assert_eq!(error.message, "the extension is stopped");
    assert!(started.elapsed() < crate::engine::TICK * 4, "{:?}", started.elapsed());
}

#[test]
fn a_call_past_the_guest_time_limit_traps_and_the_next_starts_fresh() {
    let limits = Limits { guest: Duration::from_secs(1), ..Limits::default() };
    let setup = setup_with_limits("api-0.7", json!({ "fixture-ls.settings": { "spin": true } }), limits);
    let started = Instant::now();
    let error = block_on(setup.extension.language_server_command("fixture-ls".into(), "TOML".into(), setup.project.clone())).unwrap_err();
    assert_eq!(error.message, "the extension ran for more than 1 seconds");
    assert!(started.elapsed() < Duration::from_secs(1) + crate::engine::TICK * 4, "{:?}", started.elapsed());
    assert!(block_on(setup.extension.language_server_initialization_options("fixture-ls".into(), "TOML".into(), setup.project.clone())).unwrap().is_some());
}

#[cfg(unix)]
#[test]
fn a_command_past_its_limit_is_killed_and_stopping_kills_a_running_one() {
    let limits = Limits { process: Duration::from_millis(300), ..Limits::default() };
    let setup = setup_with_limits("api-0.7", json!({ "fixture-ls.settings": { "sleep": true } }), limits);
    let started = Instant::now();
    let error = block_on(setup.extension.language_server_command("fixture-ls".into(), "TOML".into(), setup.project.clone())).unwrap_err();
    assert_eq!(error.message, "sleep did not finish within 0.3 seconds");
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    let waiting = setup_with_limits("api-0.7", json!({ "fixture-ls.settings": { "sleep": true } }), Limits::default());
    let call = waiting.extension.language_server_command("fixture-ls".into(), "TOML".into(), waiting.project.clone());
    std::thread::sleep(Duration::from_millis(300));
    let stopped = Instant::now();
    waiting.extension.stop();
    assert!(block_on(call).is_err());
    assert!(stopped.elapsed() < crate::engine::TICK * 4, "{:?}", stopped.elapsed());
}

#[test]
fn a_stopped_extension_runs_nothing() {
    let setup = setup("api-0.7", json!({}));
    assert!(block_on(setup.extension.dap_request_kind("fixture-debug".into(), json!({ "request": "launch" }))).is_ok());
    setup.extension.stop();
    let error = block_on(setup.extension.dap_request_kind("fixture-debug".into(), json!({ "request": "launch" }))).unwrap_err();
    assert_eq!(error.message, "the extension is stopped");
}

#[test]
fn an_extension_on_api_0_1_runs_through_its_own_bindings() {
    let setup = setup("api-0.1", json!({ "early-ls.settings": { "mode": "early" } }));
    let command = block_on(setup.extension.language_server_command("early-ls".into(), "TOML".into(), setup.project.clone())).unwrap();
    let root = setup.project.worktrees[0].root.to_string_lossy().into_owned();
    assert_eq!(command.command, setup.work_dir.join("early-server").to_string_lossy());
    assert_eq!(command.args, ["early", "v1.0.0", root.as_str()]);
    let configuration = block_on(setup.extension.language_server_workspace_configuration("early-ls".into(), setup.project.clone())).unwrap();
    assert_eq!(configuration, Some(json!({ "early": true })));
    let labels = block_on(setup.extension.labels_for_completions("early-ls".into(), vec![Completion { label: "key".into(), ..Completion::default() }])).unwrap();
    assert_eq!(labels[0].as_ref().map(|label| label.text.as_str()), Some("key"));
    let error = block_on(setup.extension.dap_request_kind("any".into(), json!({}))).unwrap_err();
    assert_eq!(error.message, "debug adapters need Zed extension API 0.6.0 or later");
}

#[test]
fn a_missing_wasm_fails_every_call_with_its_path() {
    let work = TempDir::new("missing");
    let info = ExtensionInfo { id: "missing".into(), languages: Vec::new(), location: work.0.clone(), work_dir: work.0.join("work") };
    let extension = Extension::new(info, Arc::new(TestHost::default()), Endpoints::default(), Limits::default());
    let error = block_on(extension.dap_request_kind("any".into(), json!({}))).unwrap_err();
    assert!(error.message.contains(&Path::new(&work.0).join("extension.wasm").to_string_lossy().into_owned()), "{}", error.message);
}

fn tool(setup: &Setup) -> String {
    setup._folders[2].0.join("fixture-tool").to_string_lossy().into_owned()
}

fn root(setup: &Setup) -> String {
    setup.project.worktrees[0].root.to_string_lossy().into_owned()
}

#[test]
fn an_extension_on_api_0_0_1_gets_its_config_record_and_downloads_to_its_output_file_name() {
    let setup = setup("api-0.0.1", json!({}));
    let command = block_on(setup.extension.language_server_command("first-ls".into(), "TOML".into(), setup.project.clone())).unwrap();
    assert_eq!(command.command, setup.work_dir.join("first-server").to_string_lossy());
    assert_eq!(command.args, ["first-ls".to_owned(), "TOML".to_owned(), tool(&setup)]);
    assert_eq!(std::fs::read_to_string(setup.work_dir.join("first-server")).unwrap(), "server-binary\n");
}

#[test]
fn an_extension_on_api_0_0_4_reports_its_status_and_gives_options_as_text() {
    let setup = setup("api-0.0.4", json!({}));
    let command = block_on(setup.extension.language_server_command("fourth-ls".into(), "TOML".into(), setup.project.clone())).unwrap();
    assert_eq!(command.command, setup.work_dir.join("fourth/server").to_string_lossy());
    assert_eq!(command.args, ["fourth-ls".to_owned(), "TOML".to_owned(), tool(&setup)]);
    let statuses: Vec<InstallationStatus> = setup.host.statuses.lock().unwrap().iter().map(|(_, _, status)| status.clone()).collect();
    assert_eq!(statuses, [InstallationStatus::CheckingForUpdate, InstallationStatus::None]);
    let options = block_on(setup.extension.language_server_initialization_options("fourth-ls".into(), "TOML".into(), setup.project.clone())).unwrap();
    assert_eq!(options, Some(json!({ "server": "fourth-ls" })));
}

#[test]
fn an_extension_on_api_0_0_6_reads_its_settings_and_labels_completions() {
    let setup = setup("api-0.0.6", json!({ "sixth-ls.settings": { "mode": "sixth" } }));
    let command = block_on(setup.extension.language_server_command("sixth-ls".into(), "TOML".into(), setup.project.clone())).unwrap();
    assert_eq!(command.command, setup.work_dir.join("sixth/server").to_string_lossy());
    assert_eq!(command.args, ["sixth-ls".to_owned(), "sixth".to_owned(), tool(&setup), root(&setup)]);
    let configuration = block_on(setup.extension.language_server_workspace_configuration("sixth-ls".into(), setup.project.clone())).unwrap();
    assert_eq!(configuration, Some(json!({ "sixth": { "mode": "sixth" } })));
    let labels = block_on(setup.extension.labels_for_completions("sixth-ls".into(), vec![Completion { detail: Some("i32".into()), label: "name".into(), ..Completion::default() }])).unwrap();
    assert_eq!(labels[0].as_ref().map(|label| (label.text.as_str(), label.filter_range.clone())), Some(("name i32", 0..4)));
}

#[cfg(unix)]
#[test]
fn an_extension_on_api_0_5_runs_a_command_and_adds_to_another_server_s_configuration() {
    let setup = setup("api-0.5", json!({ "fifth-ls.binary.env": { "FIFTH": "1" }, "fifth-ls.settings": { "mode": "fifth" } }));
    let command = block_on(setup.extension.language_server_command("fifth-ls".into(), "TOML".into(), setup.project.clone())).unwrap();
    assert_eq!((command.command.clone(), command.args.clone(), command.env.clone()), (tool(&setup), vec!["fifth".to_owned(), "0".to_owned()], vec![("FIFTH".to_owned(), "1".to_owned())]));
    let additional = block_on(setup.extension.language_server_additional_workspace_configuration("fifth-ls".into(), "other-ls".into(), setup.project.clone())).unwrap();
    assert_eq!(additional, Some(json!({ "fromFifth": "other-ls" })));
}

#[test]
fn an_extension_on_api_0_8_gives_schemas_and_an_ipv6_debug_connection() {
    let setup = setup("api-0.8", json!({ "eighth-ls.settings": { "mode": "eighth" } }));
    let command = block_on(setup.extension.language_server_command("eighth-ls".into(), "TOML".into(), setup.project.clone())).unwrap();
    assert_eq!((command.command.clone(), command.args.clone()), (tool(&setup), vec!["eighth-ls".to_owned(), "eighth".to_owned(), root(&setup)]));
    let options = block_on(setup.extension.language_server_initialization_options_schema("eighth-ls".into(), setup.project.clone())).unwrap();
    assert_eq!(options, Some(json!({ "properties": { "mode": { "type": "string" } }, "type": "object" })));
    assert_eq!(block_on(setup.extension.language_server_workspace_configuration_schema("eighth-ls".into(), setup.project.clone())).unwrap(), None);
    let definition = DebugTaskDefinition { adapter: "eighth-debug".into(), config: "{}".into(), label: "Run".into(), tcp_connection: None };
    let binary = block_on(setup.extension.get_dap_binary("eighth-debug".into(), definition, None, setup.project.clone())).unwrap();
    let connection = binary.connection.unwrap();
    assert_eq!(connection.host, std::net::IpAddr::from(std::net::Ipv6Addr::LOCALHOST));
    assert_ne!(connection.port, 0);
}
