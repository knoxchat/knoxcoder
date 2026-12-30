use std::path::PathBuf;

use config::workspace::{Workspace, WorkspaceFolder};
use exthost::stores::test_support::{TarEntry, closed_url, serve_zed, tar_gz};
use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::json;

use super::ADD_GITIGNORE;
use crate::commands::Outcome;
use crate::workbench::Workbench;

fn archive() -> Vec<u8> {
    tar_gz(&[
        TarEntry::Directory("gitignore-1/"),
        TarEntry::File("gitignore-1/README.md", b"readme", 0o644),
        TarEntry::File("gitignore-1/Rust.gitignore", b"target\n", 0o644),
        TarEntry::File("gitignore-1/Leiningen.gitignore", b"pom.xml\n", 0o644),
        TarEntry::Symlink("gitignore-1/Clojure.gitignore", "Leiningen.gitignore"),
        TarEntry::File("gitignore-1/Global/macOS.gitignore", b".DS_Store\n", 0o644),
        TarEntry::File("gitignore-1/community/Hugo.gitignore", b"public\n", 0o644),
    ])
}

/// The URL of a server that answers with `archive`.
fn serve_archive() -> String {
    let (url, _) = serve_zed(Vec::new(), vec![(("gitignore".into(), "1".into()), archive())]);
    format!("{url}/extensions/gitignore/1/download")
}

struct Fixture {
    dir: PathBuf,
    _messages: std::sync::mpsc::Receiver<crate::host_sync::HostMessage>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A workbench on the folders `folders` of a new temporary folder.
fn workbench_on<'a>(name: &str, folders: &[&str], cx: &'a mut TestAppContext) -> (Fixture, Entity<Workbench>, &'a mut VisualTestContext) {
    let dir = std::env::temp_dir().join(format!("code-gpui-gitignore-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let user = dir.join("data/User");
    std::fs::create_dir_all(&user).unwrap();
    let folders: Vec<WorkspaceFolder> = folders
        .iter()
        .map(|folder| {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
            WorkspaceFolder::file(dir.join(folder), (*folder).to_owned())
        })
        .collect();
    let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let mut settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), user, None);
    settings.workspace = (!folders.is_empty()).then_some(Workspace { file: None, folders, transient: false });
    let settings = std::sync::Arc::new(std::sync::Mutex::new(settings));
    let (sender, messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root, None, crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(sender), cx));
    (Fixture { dir, _messages: messages }, workbench, cx)
}

fn add_gitignore(workbench: &Entity<Workbench>, url: &str, cx: &mut VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.add_gitignore(url.into(), window, cx)));
    cx.run_until_parked();
}

/// The labels of the shown pick, none without one.
fn shown(workbench: &Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<String> {
    workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().map(|input| input.order.iter().map(|row| input.rows[*row].item.label.clone()).collect()).unwrap_or_default())
}

fn pick(workbench: &Entity<Workbench>, label: &str, cx: &mut VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.with_current_quick_input(window, cx, |input| {
            let handle = input.rows.iter().find(|row| row.item.label == label).unwrap().item.handle;
            input.set_active_items(&[handle]);
            input.accept_from_ui();
        }))
    });
    cx.run_until_parked();
}

/// The notifications, sorted.
fn notifications(workbench: &Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<String> {
    let mut messages: Vec<String> = workbench.read_with(cx, |workbench, _| workbench.notifications.model.items.iter().map(|item| item.message.raw.clone()).collect());
    messages.sort();
    messages
}

/// The extension lists the repository's root and Global, sorted by name; a template that is a symbolic link has the
/// contents of its target.
#[test]
fn the_templates_are_those_of_the_root_and_global() {
    let templates = super::templates(&archive()).unwrap();
    let listed: Vec<_> = templates.iter().map(|template| (template.name.as_str(), template.path.as_str(), template.content.as_slice())).collect();
    assert_eq!(listed, [
        ("Clojure", "Clojure.gitignore", b"pom.xml\n".as_slice()),
        ("Leiningen", "Leiningen.gitignore", b"pom.xml\n"),
        ("macOS", "Global/macOS.gitignore", b".DS_Store\n"),
        ("Rust", "Rust.gitignore", b"target\n"),
    ]);
}

/// The command is one palette entry, also with the extension installed.
#[test]
fn the_palette_lists_the_command_once() {
    let extension = exthost::scan::ScannedExtension { id: "codezombiech.gitignore".into(), location: PathBuf::new(), description: json!({ "name": "gitignore", "publisher": "codezombiech", "contributes": { "commands": [{ "command": ADD_GITIGNORE, "title": "Add gitignore" }] } }).into() };
    let titles: Vec<String> = crate::command_palette::menu(&[extension]).into_iter().filter(|item| item.id == ADD_GITIGNORE).map(|item| item.title).collect();
    assert_eq!(titles, ["Add Gitignore"]);
}

#[gpui::test]
fn a_template_creates_then_appends_then_overwrites(cx: &mut TestAppContext) {
    let (fixture, workbench, cx) = workbench_on("write", &["project"], cx);
    let file = fixture.dir.join("project/.gitignore");
    let url = serve_archive();
    let read = || std::fs::read_to_string(&file).unwrap();

    add_gitignore(&workbench, &url, cx);
    assert_eq!(shown(&workbench, cx), ["Clojure", "Leiningen", "macOS", "Rust"]);
    pick(&workbench, "Rust", cx);
    assert_eq!(read(), "target\n");

    add_gitignore(&workbench, &url, cx);
    pick(&workbench, "macOS", cx);
    assert_eq!(shown(&workbench, cx), ["Append", "Overwrite"]);
    assert_eq!(read(), "target\n");
    pick(&workbench, "Append", cx);
    assert_eq!(read(), "target\n\n.DS_Store\n");

    add_gitignore(&workbench, &url, cx);
    pick(&workbench, "Clojure", cx);
    pick(&workbench, "Overwrite", cx);
    assert_eq!(read(), "pom.xml\n");
    assert_eq!(notifications(&workbench, cx), [
        "Appended Global/macOS.gitignore to the existing .gitignore in the project root",
        "Created .gitignore file in the project root based on Clojure.gitignore",
        "Created .gitignore file in the project root based on Rust.gitignore",
    ]);
}

/// Dismissing any of the picks leaves the file as it is and says nothing.
#[gpui::test]
fn a_dismissed_pick_writes_nothing(cx: &mut TestAppContext) {
    let (fixture, workbench, cx) = workbench_on("dismiss", &["project"], cx);
    let file = fixture.dir.join("project/.gitignore");
    std::fs::write(&file, "mine\n").unwrap();
    let hide = |cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| {
            let id = workbench.quick_inputs.current().expect("a pick").id;
            workbench.hide_quick_input_by_id(id, window, cx);
        });
        cx.run_until_parked();
    };
    let url = serve_archive();
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.add_gitignore(url.clone(), window, cx)));
    assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().unwrap().busy), "the pick shows while the templates download");
    hide(cx);
    add_gitignore(&workbench, &url, cx);
    pick(&workbench, "Rust", cx);
    hide(cx);
    assert_eq!(shown(&workbench, cx), Vec::<String>::new());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine\n");
    assert_eq!(notifications(&workbench, cx), Vec::<String>::new());
}

/// The extension's handler is a promise that settles at its end, which `runCommands` waits for.
#[gpui::test]
fn the_command_is_pending_until_the_file_is_written(cx: &mut TestAppContext) {
    let (_fixture, workbench, cx) = workbench_on("pending", &["project"], cx);
    let url = serve_archive();
    let Outcome::Pending(mut finished) = workbench.update_in(cx, |workbench, window, cx| workbench.add_gitignore(url, window, cx)) else { panic!("finished before the pick") };
    cx.run_until_parked();
    assert_eq!(finished.try_recv(), Ok(None), "the template pick is open");
    pick(&workbench, "Rust", cx);
    assert_eq!(finished.try_recv(), Ok(Some(Ok(serde_json::Value::Null))));
}

/// As the extension's `a` flag does.
#[gpui::test]
fn append_creates_a_file_deleted_while_the_pick_is_open(cx: &mut TestAppContext) {
    let (fixture, workbench, cx) = workbench_on("deleted", &["project"], cx);
    let file = fixture.dir.join("project/.gitignore");
    std::fs::write(&file, "mine\n").unwrap();
    add_gitignore(&workbench, &serve_archive(), cx);
    pick(&workbench, "Rust", cx);
    std::fs::remove_file(&file).unwrap();
    pick(&workbench, "Append", cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "\ntarget\n");
}

#[gpui::test]
fn a_multi_root_workspace_asks_for_the_folder(cx: &mut TestAppContext) {
    let (fixture, workbench, cx) = workbench_on("multi-root", &["one", "two"], cx);
    add_gitignore(&workbench, &serve_archive(), cx);
    pick(&workbench, "Rust", cx);
    assert_eq!(shown(&workbench, cx), ["one", "two"]);
    pick(&workbench, "two", cx);
    assert_eq!(std::fs::read_to_string(fixture.dir.join("two/.gitignore")).unwrap(), "target\n");
    assert!(!fixture.dir.join("one/.gitignore").exists());
}

/// A repository can carry a link that leads out of the workspace folder, to a file or to a name that is free.
#[cfg(unix)]
#[gpui::test]
fn a_symbolic_link_is_not_written_through(cx: &mut TestAppContext) {
    let (fixture, workbench, cx) = workbench_on("link", &["project"], cx);
    let outside = fixture.dir.join("outside");
    let file = fixture.dir.join("project/.gitignore");
    std::os::unix::fs::symlink(&outside, &file).unwrap();
    let url = serve_archive();
    add_gitignore(&workbench, &url, cx);
    pick(&workbench, "Rust", cx);
    assert!(!outside.exists());
    std::fs::write(&outside, "mine\n").unwrap();
    add_gitignore(&workbench, &url, cx);
    pick(&workbench, "Rust", cx);
    assert_eq!(shown(&workbench, cx), Vec::<String>::new());
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "mine\n");
    let messages = notifications(&workbench, cx);
    assert!(!messages.is_empty() && messages.iter().all(|message| message.ends_with("is a symbolic link, which Git does not read")), "{messages:?}");
}

#[gpui::test]
fn a_failed_download_closes_the_pick_and_keeps_the_file(cx: &mut TestAppContext) {
    let (fixture, workbench, cx) = workbench_on("offline", &["project"], cx);
    let file = fixture.dir.join("project/.gitignore");
    std::fs::write(&file, "mine\n").unwrap();
    add_gitignore(&workbench, &closed_url(), cx);
    assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().is_none()));
    assert_eq!(notifications(&workbench, cx).len(), 1);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine\n");
}

/// Through the command, which without a folder stops before the download.
#[gpui::test]
fn without_a_folder_the_command_says_so(cx: &mut TestAppContext) {
    let (_fixture, workbench, cx) = workbench_on("empty", &[], cx);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(ADD_GITIGNORE, Vec::new(), window, cx)));
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().is_none()));
    assert_eq!(notifications(&workbench, cx), ["No workspace/directory open"]);
}
