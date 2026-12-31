use std::path::Path;
use std::sync::mpsc::Receiver;

use gpui::{TestAppContext, VisualTestContext};
use serde_json::{Value, json};

use crate::host_sync::{HostMessage, HostSync};
use crate::workbench::Workbench;

fn workbench_in<'a>(name: &str, cx: &'a mut TestAppContext) -> (gpui::Entity<Workbench>, Receiver<HostMessage>, &'a mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), settings, HostSync::new(sender), cx));
    (workbench, receiver, cx)
}

fn register(handle: u64, root: &str) -> Vec<Value> {
    let input = json!({ "scheme": "vscode-scm", "path": format!("git/scm{handle}/input") });
    vec![json!(handle), Value::Null, json!("git"), json!("Git"), json!({ "scheme": "file", "path": root }), Value::Null, input]
}

/// The Repositories tree as `depth label`: `+` an expandable row, `/-` an expanded folder, `/+` a collapsed one,
/// `=` an artifact whose time is the row above's.
fn tree_rows(workbench: &Workbench) -> Vec<String> {
    use crate::workbench::scm_repositories_view::RepositoryRow;
    let plus = |expandable: bool| if expandable { " +" } else { "" };
    let rows = workbench.scm_repository_tree();
    rows.iter()
        .map(|row| match row {
            RepositoryRow::Repository { provider, depth, expandable } => format!("{depth} repo{}{}", provider.handle, plus(*expandable)),
            RepositoryRow::ArtifactGroup { group, expandable, .. } => format!("1 {}{}", group.name, plus(*expandable)),
            RepositoryRow::ArtifactFolder { label, depth, expanded, .. } => format!("{depth} {label}/{}", if *expanded { "-" } else { "+" }),
            RepositoryRow::Artifact { label, depth, hide_timestamp, .. } => format!("{depth} {label}{}", if *hide_timestamp { " =" } else { "" }),
        })
        .collect()
}

/// Answers the host calls waiting in `receiver`, one per method, and returns their arguments.
fn answer<const N: usize>(receiver: &Receiver<HostMessage>, answers: [(&str, Value); N]) -> [Vec<Value>; N] {
    let mut messages: Vec<HostMessage> = receiver.try_iter().collect();
    answers.map(|(method, value)| {
        let index = messages.iter().position(|message| message.method == method).unwrap_or_else(|| panic!("no {method}"));
        let message = messages.remove(index);
        message.reply.unwrap().send(Ok(value)).unwrap();
        message.args
    })
}

fn selections(receiver: &Receiver<HostMessage>) -> Vec<Value> {
    receiver.try_iter().filter(|message| message.method == "$setSelectedSourceControl").map(|message| message.args[0].clone()).collect()
}

#[gpui::test]
fn scm_repositories_focus_the_first_and_edit_the_focused_input(cx: &mut TestAppContext) {
    let (workbench, receiver, cx) = workbench_in("scm-repositories", cx);
    workbench.update_in(cx, |workbench, window, cx| {
        for (handle, root) in [(0, "/w/zeta"), (1, "/w/alpha")] {
            drop(workbench.handle_scm_request("$registerSourceControl", &register(handle, root), window, cx));
        }
    });
    let shown = |workbench: &Workbench| workbench.visible_scm_providers().iter().map(|provider| provider.handle).collect::<Vec<_>>();
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(shown(workbench), [0, 1]);
        assert_eq!(workbench.scm.focused, Some(0));
    });
    assert_eq!(selections(&receiver), [json!(0)]);

    workbench.update_in(cx, |workbench, window, cx| {
        workbench.focus_scm_repository(Some(1));
        workbench.edit_scm_input(|input| input.set_value("message".into()), window, cx);
    });
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.scm.model.provider(1).unwrap().input.value, "message");
        assert_eq!(workbench.scm.model.provider(0).unwrap().input.value, "");
        assert_eq!(workbench.active_scm_provider().unwrap().handle, 1);
    });
    assert_eq!(selections(&receiver), [json!(1)]);

    // scmViewService.ts `onDidRemoveRepository`: the first shown repository takes the focus.
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_scm_request("$unregisterSourceControl", &[json!(1)], window, cx)));
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.scm.focused, Some(0)));
    assert_eq!(selections(&receiver), [json!(0)]);
}

#[gpui::test]
fn scm_repositories_sort_by_name(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-repositories-sort", cx);
    workbench.update_in(cx, |workbench, window, cx| {
        for (handle, root) in [(0, "/w/zeta"), (1, "/w/alpha")] {
            drop(workbench.handle_scm_request("$registerSourceControl", &register(handle, root), window, cx));
        }
        workbench.settings.lock().unwrap().update_value_derived("scm.repositories.sortOrder", Some(&json!("name"))).unwrap();
    });
    workbench.read_with(cx, |workbench, _| {
        let names: Vec<String> = workbench.visible_scm_providers().iter().map(|provider| workbench.scm_repository_name(provider)).collect();
        assert_eq!(names, ["alpha", "zeta"]);
    });
}

/// scmRepositoryRenderer.ts: same-named repositories are told apart by labels.ts `shorten` of their parent folders.
#[gpui::test]
fn same_named_repositories_show_their_shortened_parent_folders(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-repositories-same-name", cx);
    workbench.update_in(cx, |workbench, window, cx| {
        for (handle, root) in [(0, "/w/a/src/app"), (1, "/w/b/src/app"), (2, "/w/other")] {
            drop(workbench.handle_scm_request("$registerSourceControl", &register(handle, root), window, cx));
        }
    });
    workbench.read_with(cx, |workbench, _| {
        let repositories = workbench.scm_repositories();
        let descriptions: Vec<_> = repositories.iter().map(|provider| workbench.scm_repository_description(&repositories, provider)).collect();
        let label = |path: &str| Some(path.replace('/', std::path::MAIN_SEPARATOR_STR));
        assert_eq!(descriptions, [label("/w/a/\u{2026}"), label("/w/b/\u{2026}"), None]);
    });
}

/// activity.ts `command.id ? command : undefined`: Git's sync item has an empty command id while a sync runs.
#[gpui::test]
fn a_status_bar_command_with_an_empty_id_is_not_clickable(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-status-empty-command", cx);
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/repo"), window, cx));
        let commands = json!([{ "id": "git.checkout", "title": "main" }, { "id": "", "title": "$(sync~spin)" }]);
        drop(workbench.handle_scm_request("$updateSourceControl", &[json!(0), json!({ "statusBarCommands": commands })], window, cx));
    });
    workbench.read_with(cx, |workbench, _| {
        let entry = |id: &str| workbench.status_entries.iter().find(|entry| entry.entry_id == id).unwrap();
        assert_eq!(entry("status.scm.0").command.as_ref().unwrap()["id"], "git.checkout");
        assert_eq!(entry("status.scm.1").text, "$(sync~spin)");
        assert_eq!(entry("status.scm.1").command, None);
    });
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(cx.debug_bounds("codicon-sync-spin").is_some(), "the syncing SCM status bar item draws a spinning sync icon");
}

#[gpui::test]
fn scm_input_models_survive_the_release_of_host_models(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-input-model", cx);
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/repo"), window, cx));
        workbench.release_host_models(cx);
        assert!(workbench.editors.model("vscode-scm", Path::new("git/scm0/input")).is_some());
    });
}

/// viewPaneContainer.ts `mergeViewWithContainerWhenSingleView`: Changes alone merges into the container; a history
/// provider adds the Graph pane, and the panes' collapsed state goes to `workbench.scm.views.state`.
#[gpui::test]
fn the_scm_container_lays_out_changes_and_graph_as_panes(cx: &mut TestAppContext) {
    use crate::workbench::view_panes::{PaneContainer, SCM_CHANGES_VIEW, SCM_HISTORY_VIEW};
    let (workbench, _receiver, cx) = workbench_in("scm-panes", cx);
    let ids = |workbench: &Workbench| workbench.panes(PaneContainer::Scm).view.as_ref().unwrap().ids().to_vec();
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/repo"), window, cx));
        workbench.layout_view_panes(700., cx);
        assert_eq!(ids(workbench), [SCM_CHANGES_VIEW]);
        assert!(workbench.view_pane_expanded(PaneContainer::Scm, SCM_CHANGES_VIEW));
        drop(workbench.handle_scm_request("$updateSourceControl", &[json!(0), json!({ "hasHistoryProvider": true })], window, cx));
        workbench.layout_view_panes(700., cx);
        assert_eq!(ids(workbench), [SCM_CHANGES_VIEW, SCM_HISTORY_VIEW]);
        workbench.set_pane_expanded(PaneContainer::Scm, 1, false, cx);
        assert!(!workbench.view_pane_expanded(PaneContainer::Scm, SCM_HISTORY_VIEW));
    });
    let stored = workbench.read_with(cx, |workbench, _| workbench.workspace_storage.lock().unwrap().get("workbench.scm.views.state").map(str::to_owned)).unwrap();
    let stored: Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(stored[SCM_HISTORY_VIEW]["collapsed"], json!(true));
    assert_eq!(stored[SCM_CHANGES_VIEW]["collapsed"], json!(false));
}

/// scmRepositoriesViewPane.ts: Repositories is hidden by default and `workbench.scm.repositories.focus` shows it above
/// Changes, with a child repository nested under its parent (`RepositoryTreeDataSource`).
#[gpui::test]
fn the_repositories_view_shows_on_focus_with_nested_repositories(cx: &mut TestAppContext) {
    use crate::workbench::view_panes::{PaneContainer, SCM_CHANGES_VIEW, SCM_REPOSITORIES_VIEW};
    let (workbench, _receiver, cx) = workbench_in("scm-repositories-view", cx);
    let ids = |workbench: &Workbench| workbench.panes(PaneContainer::Scm).view.as_ref().unwrap().ids().to_vec();
    workbench.update_in(cx, |workbench, window, cx| {
        let mut child = register(2, "/w/zeta/sub");
        child[1] = json!(0);
        for args in [register(0, "/w/zeta"), register(1, "/w/alpha"), child] {
            drop(workbench.handle_scm_request("$registerSourceControl", &args, window, cx));
        }
        workbench.layout_view_panes(700., cx);
        assert_eq!(ids(workbench), [SCM_CHANGES_VIEW]);
        drop(workbench.execute_command("workbench.scm.repositories.focus", vec![], window, cx));
        workbench.layout_view_panes(700., cx);
        assert_eq!(ids(workbench), [SCM_REPOSITORIES_VIEW, SCM_CHANGES_VIEW]);
        assert!(workbench.scm.repositories.focus.is_focused(window));
        assert_eq!(tree_rows(workbench), ["0 repo0 +", "1 repo2", "0 repo1"]);
    });
}

/// abstractTree.ts and modernUI padding.css: the Repositories rows sit 4px in from the pane, a selected nested
/// repository's parent draws its indent guide, and scmRepositoryRenderer.ts `connectPrimaryMenu` puts the menu's
/// actions outside `inline` behind the row's "...".
#[gpui::test]
fn the_repositories_rows_draw_inset_guides_and_more_actions(cx: &mut TestAppContext) {
    use crate::menus::{Entry, MenuAction, MenuId, MenuItem};
    let (workbench, _receiver, cx) = workbench_in("scm-repositories-guides", cx);
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    workbench.update_in(cx, |workbench, window, cx| {
        let mut child = register(1, "/w/zeta/sub");
        child[1] = json!(0);
        for args in [register(0, "/w/zeta"), child] {
            drop(workbench.handle_scm_request("$registerSourceControl", &args, window, cx));
        }
        let entry = Entry::Command { id: "git.fetch".into(), precondition: None, toggled: None, alt: None };
        workbench.menus.push(MenuItem { menu: MenuId::ScmSourceControlInline, entry, title: "Fetch".into(), group: "1_more".into(), order: 0., when: None });
        drop(workbench.execute_command("workbench.view.scm", vec![], window, cx));
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
        drop(workbench.execute_command("workbench.scm.repositories.focus", vec![], window, cx));
        workbench.click_scm_tree_row("repo:1", Default::default());
    });
    cx.run_until_parked();
    let body = cx.debug_bounds("scm-repositories").expect("the Repositories view draws");
    let guide = cx.debug_bounds("tree-guide").expect("the selected child's parent draws its guide");
    assert_eq!(f32::from(guide.origin.x - body.origin.x), 4. + 16.);
    let more = cx.debug_bounds("scm-repository-more-ScmSourceControlInline-1").expect("the row draws its \"...\"");
    assert_eq!(f32::from(body.origin.x + body.size.width - (more.origin.x + more.size.width)), 4. + 4.);
    cx.simulate_mouse_down(more.center(), gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        let menu = workbench.context_menu.as_ref().expect("the \"...\" opens");
        assert!(matches!(&menu.levels[0].actions[..], [MenuAction::Command { id, .. }] if id == "git.fetch"), "{:?}", menu.levels[0].actions);
        assert_eq!(menu.args, [json!({ "$mid": 5, "handle": 1 })]);
    });
}

/// menus.ts `getRepositoryContextMenu` and `getRepositoryMenu` (#1651): a repository's right-click menu and its row's
/// actions read the provider's `contextValue` as `scmProviderContext`, so Git's worktree actions show on a worktree
/// and not on a repository or a provider without the value.
#[gpui::test]
fn a_repositorys_menus_read_its_context_value(cx: &mut TestAppContext) {
    use crate::menus::{Entry, MenuAction, MenuId, MenuItem};
    let (workbench, _receiver, cx) = workbench_in("scm-provider-context", cx);
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    workbench.update_in(cx, |workbench, window, cx| {
        for (handle, root, context) in [(0, "/w/repo", Some("repository")), (1, "/w/worktree", Some("worktree")), (2, "/w/plain", None)] {
            drop(workbench.handle_scm_request("$registerSourceControl", &register(handle, root), window, cx));
            if let Some(context) = context {
                drop(workbench.handle_scm_request("$updateSourceControl", &[json!(handle), json!({ "contextValue": context })], window, cx));
            }
        }
        for menu in [MenuId::ScmSourceControl, MenuId::ScmSourceControlInline] {
            let entry = Entry::Command { id: "git.openWorktree".into(), precondition: None, toggled: None, alt: None };
            let when = crate::contextkey::Expr::deserialize("scmProvider == git && scmProviderContext == worktree");
            workbench.menus.push(MenuItem { menu, entry, title: "Open Worktree".into(), group: "1_worktree".into(), order: 1., when });
        }
        drop(workbench.execute_command("workbench.view.scm", vec![], window, cx));
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
        drop(workbench.execute_command("workbench.scm.repositories.focus", vec![], window, cx));
    });
    cx.run_until_parked();
    for (handle, shown) in [(0, false), (1, true), (2, false)] {
        workbench.update_in(cx, |workbench, window, cx| {
            workbench.show_scm_source_control_menu(handle, Vec::new(), Default::default(), window, cx);
            let menu = workbench.context_menu.take();
            let found = menu.is_some_and(|menu| menu.levels[0].actions.iter().any(|action| matches!(action, MenuAction::Command { id, .. } if id == "git.openWorktree")));
            assert_eq!(found, shown, "the right-click menu of repository {handle}");
        });
    }
    // The row draws its "..." only when an action outside `inline` matches.
    assert!(cx.debug_bounds("scm-repository-more-ScmSourceControlInline-1").is_some(), "the worktree's row has the action");
    assert!(cx.debug_bounds("scm-repository-more-ScmSourceControlInline-0").is_none(), "the repository's row does not");
    assert!(cx.debug_bounds("scm-repository-more-ScmSourceControlInline-2").is_none(), "a row without a context value does not");
}

/// scmViewPane.ts `SCMActionButton` (#1210): the action button's chevron opens `secondaryCommands`, a separator
/// between groups and labels without their icons (menu.ts `stripIcons`); its hover is button.ts `ButtonWithDropdown`'s
/// "More Actions..."; and an entry runs its own command with its own arguments, as git's share `git.commit`.
#[gpui::test]
fn the_action_buttons_chevron_runs_a_secondary_command(cx: &mut TestAppContext) {
    use crate::menus::MenuAction;
    let (workbench, receiver, cx) = workbench_in("scm-action-button-dropdown", cx);
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    let commit = |title: &str, post: Value| json!({ "id": "git.commit", "title": title, "arguments": [0, Value::Null, post] });
    workbench.update_in(cx, |workbench, window, cx| {
        let command = exthost::session::ForwardedRequest { req: 1, proxy: "MainThreadCommands", method: "$registerCommand".into(), args: vec![json!("git.commit")] };
        drop(workbench.handle_host_request(command, window, cx));
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/zeta"), window, cx));
        let button = json!({
            "command": { "id": "git.commit", "title": "Commit" },
            "secondaryCommands": [[commit("$(check) Commit", Value::Null), commit("$(arrow-up) Commit & Push", json!("git.push"))], [commit("$(sync) Commit & Sync", json!("git.sync"))]],
            "enabled": true,
        });
        drop(workbench.handle_scm_request("$updateSourceControl", &[json!(0), json!({ "actionButton": button })], window, cx));
        drop(workbench.execute_command("workbench.view.scm", vec![], window, cx));
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
    });
    cx.run_until_parked();
    let chevron = cx.debug_bounds("scm-action-button-dropdown-0").expect("the button draws its chevron");
    cx.simulate_mouse_move(chevron.center(), None, gpui::Modifiers::none());
    cx.executor().advance_clock(std::time::Duration::from_millis(1500));
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.hovers.shown_text().map(str::to_owned)).as_deref(), Some("More Actions..."));
    cx.simulate_click(chevron.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        let menu = workbench.context_menu.as_ref().expect("the chevron opens the menu");
        let titles: Vec<_> = menu.levels[0]
            .actions
            .iter()
            .map(|action| match action {
                MenuAction::Command { title, .. } => title.as_str(),
                _ => "-",
            })
            .collect();
        assert_eq!(titles, ["Commit", "Commit & Push", "-", "Commit & Sync"]);
    });
    receiver.try_iter().for_each(drop);
    workbench.update_in(cx, |workbench, window, cx| workbench.run_context_menu_item(0, 1, false, window, cx));
    cx.run_until_parked();
    let calls: Vec<_> = receiver.try_iter().filter(|message| message.method == "$executeContributedCommand").map(|message| message.args).collect();
    assert_eq!(calls, [vec![json!("git.commit"), json!(0), Value::Null, json!("git.push")]]);
}

/// scmInputLayout.test.ts "root controls have symmetric insets without flattening nested controls" (#350697): with no
/// repository rows, the input sits 8px in from its row on both sides; the row sits 4px in from the view.
#[gpui::test]
fn a_root_scm_input_has_symmetric_insets(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-input-insets", cx);
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/zeta"), window, cx));
        drop(workbench.execute_command("workbench.view.scm", vec![], window, cx));
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
    });
    cx.run_until_parked();
    let list = cx.debug_bounds("scm-list").expect("the view draws its list");
    let input = cx.debug_bounds("scm-input-field-0").expect("the view draws the input");
    assert_eq!(f32::from(input.origin.x - list.origin.x), 4. + 8.);
    assert_eq!(f32::from(list.origin.x + list.size.width - (input.origin.x + input.size.width)), 4. + 8.);
}

/// scmInput.ts and scmViewPane.ts `InputRenderer` (#618): the input editor types and pastes line breaks, and its field
/// grows with its lines, 20px each (`scm.inputFontSize` 13 times 1.5) with 2px padding and the 1px border, from
/// `scm.inputMinLineCount` up to `scm.inputMaxLineCount` lines.
#[gpui::test]
fn the_scm_input_takes_line_breaks_and_grows_with_its_lines(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-input-lines", cx);
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/zeta"), window, cx));
        drop(workbench.execute_command("workbench.view.scm", vec![], window, cx));
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
        workbench.focus_scm_input(window, cx);
    });
    cx.run_until_parked();
    let field_height = |lines: f32| lines * 20. + 4. + 2.;
    let drawn = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        f32::from(cx.debug_bounds("scm-input-field-0").expect("the view draws the input").size.height)
    };
    let value = |workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.scm.model.provider(0).unwrap().input.value.clone());
    assert_eq!(drawn(cx), field_height(1.));

    cx.simulate_input("subject");
    cx.simulate_keystrokes("enter shift-enter");
    cx.simulate_input("body");
    assert_eq!(value(&workbench, cx), "subject\n\nbody");
    assert_eq!(drawn(cx), field_height(3.));

    cx.write_to_clipboard(gpui::ClipboardItem::new_string("\r\nline 4".into()));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.input_text_command("editor.action.clipboardPasteAction", window, cx)));
    assert_eq!(value(&workbench, cx), "subject\n\nbody\nline 4");
    assert_eq!(drawn(cx), field_height(4.));

    let twelve = (1..=12).map(|line| line.to_string()).collect::<Vec<_>>().join("\n");
    workbench.update_in(cx, |workbench, window, cx| workbench.edit_scm_input(|input| input.set_value(twelve), window, cx));
    assert_eq!(drawn(cx), field_height(10.));
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.update_user_setting("scm.inputMaxLineCount", json!(3));
        workbench.edit_scm_input(|input| input.set_value(String::new()), window, cx);
        workbench.update_user_setting("scm.inputMinLineCount", json!(2));
        cx.notify();
    });
    assert_eq!(drawn(cx), field_height(2.));
}

/// scmInput.ts: the editor scrolls independently and yields the wheel at its bounds (`alwaysConsumeMouseWheel: false`).
#[gpui::test]
fn the_scm_input_scrolls_with_the_wheel(cx: &mut TestAppContext) {
    use crate::workbench::input_box_view::InputId;
    use gpui::{ScrollDelta, ScrollEvent, point, px};

    let (workbench, _receiver, cx) = workbench_in("scm-input-wheel", cx);
    cx.simulate_resize(gpui::size(px(1024.), px(768.)));
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.update_user_setting("scm.inputMaxLineCount", json!(3));
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/repo"), window, cx));
        let resources: Vec<_> = (1..=40)
            .map(|handle| json!([handle, { "scheme": "file", "path": format!("/w/repo/{handle}.txt") }, [null, null], "Modified", false, false, "", null, null, null]))
            .collect();
        drop(workbench.handle_scm_request("$registerGroups", &[json!(0), json!([[2, "workingTree", "Changes", {}, false]]), json!([[2, [[0, 0, resources]]]])], window, cx));
        drop(workbench.execute_command("workbench.view.scm", vec![], window, cx));
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
        workbench.focus_scm_input(window, cx);
        workbench.edit_scm_input(|input| input.set_value("one\ntwo\nthree\nfour\nfive\nsix".into()), window, cx);
    });
    let offsets = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
        let field = cx.debug_bounds("scm-input-field-0").unwrap();
        workbench.read_with(cx, |workbench, _| {
            (workbench.input_first_line(InputId::ScmInput).0 - f32::from(field.top()), workbench.scrollable_handle("scm-list").offset().y)
        })
    };
    let wheel = |cx: &mut VisualTestContext, delta| {
        let position = cx.debug_bounds("scm-input-field-0").unwrap().center();
        cx.simulate_event(ScrollEvent { position, delta, ..Default::default() });
    };
    let trackpad = |dy| ScrollDelta::Pixels(point(px(0.), px(dy)));

    let (bottom, list_top) = offsets(cx);
    assert!(bottom < 3., "the caret begins at the end of the message");
    let initial_shapes = workbench.read_with(cx, |workbench, _| (workbench.input_shape_count(InputId::ScmInput), workbench.input_wrap_shape_count(InputId::ScmInput)));
    wheel(cx, ScrollDelta::Lines(point(0., 4.)));
    assert_eq!(offsets(cx), (3., list_top), "the first line comes into view without moving the list");
    assert_eq!(
        workbench.read_with(cx, |workbench, _| (workbench.input_shape_count(InputId::ScmInput), workbench.input_wrap_shape_count(InputId::ScmInput))),
        initial_shapes,
        "wheel scrolling must not re-shape lines"
    );
    cx.simulate_keystrokes("left");
    let (bottom, _) = offsets(cx);
    assert!(bottom < 3., "moving the caret reveals it again");

    wheel(cx, trackpad(200.));
    let (top, _) = offsets(cx);
    wheel(cx, trackpad(-16.));
    assert_eq!(offsets(cx), (top - 20., list_top), "a 16px trackpad delta scrolls the input by 20px without moving the list");
    wheel(cx, trackpad(-200.));
    assert_eq!(offsets(cx).1, list_top, "the box consumes the wheel while it can scroll");
    assert_eq!(
        workbench.read_with(cx, |workbench, _| (workbench.input_shape_count(InputId::ScmInput), workbench.input_wrap_shape_count(InputId::ScmInput))),
        initial_shapes,
        "wheel scrolling and caret reveal must not re-shape lines"
    );

    // A single long wrapped line past `scm.inputMaxLineCount` also scrolls with the wheel without re-shaping.
    workbench.update_in(cx, |workbench, window, cx| workbench.edit_scm_input(|input| input.set_value(format!("{LONG_LINE} {LONG_LINE}")), window, cx));
    let (wrapped_bottom, _) = offsets(cx);
    assert!(wrapped_bottom < 3., "the caret at the end of a long wrapped line scrolls past the top");
    let wrapped_shapes = workbench.read_with(cx, |workbench, _| (workbench.input_shape_count(InputId::ScmInput), workbench.input_wrap_shape_count(InputId::ScmInput)));
    wheel(cx, ScrollDelta::Lines(point(0., 10.)));
    assert_eq!(offsets(cx), (3., list_top), "wheel scrolling brings the first wrapped row back to the top");
    wheel(cx, trackpad(-200.));
    assert_eq!(offsets(cx).1, list_top, "the wrapped box consumes the wheel while it can scroll");
    assert_eq!(
        workbench.read_with(cx, |workbench, _| (workbench.input_shape_count(InputId::ScmInput), workbench.input_wrap_shape_count(InputId::ScmInput))),
        wrapped_shapes,
        "wheel scrolling a wrapped line must not re-shape or re-wrap"
    );

    wheel(cx, trackpad(-40.));
    assert!(offsets(cx).1 < list_top, "the enclosing list scrolls when the box reaches the bottom");
}

/// scmViewPane.ts `InputRenderer` gives each repository its own input editor, so another repository's input takes the
/// wheel too, and yields it to the list at its bounds (`alwaysConsumeMouseWheel: false`), without the focus moving.
#[gpui::test]
fn another_repositorys_scm_input_scrolls_with_the_wheel(cx: &mut TestAppContext) {
    use gpui::{ScrollDelta, ScrollEvent, point, px};

    let (workbench, _receiver, cx) = workbench_in("scm-input-preview-wheel", cx);
    cx.simulate_resize(gpui::size(px(1024.), px(768.)));
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.update_user_setting("scm.inputMaxLineCount", json!(3));
        for args in [register(0, "/w/alpha"), register(1, "/w/beta")] {
            drop(workbench.handle_scm_request("$registerSourceControl", &args, window, cx));
        }
        let resources: Vec<_> = (1..=40)
            .map(|handle| json!([handle, { "scheme": "file", "path": format!("/w/beta/{handle}.txt") }, [null, null], "Modified", false, false, "", null, null, null]))
            .collect();
        drop(workbench.handle_scm_request("$registerGroups", &[json!(1), json!([[2, "workingTree", "Changes", {}, false]]), json!([[2, [[0, 0, resources]]]])], window, cx));
        drop(workbench.handle_scm_request("$setInputBoxValue", &[json!(1), json!("one\ntwo\nthree\nfour\nfive\nsix")], window, cx));
        drop(workbench.execute_command("workbench.view.scm", vec![], window, cx));
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
        workbench.focus_scm_repository(Some(0));
        cx.notify();
    });
    let line_height = workbench.read_with(cx, |workbench, _| workbench.scm_input_line_height());
    let offsets = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
        let field = cx.debug_bounds("scm-input-field-1").unwrap();
        let rows = cx.debug_bounds("scm-input-preview-1").unwrap();
        (f32::from(rows.top() - field.top()), workbench.read_with(cx, |workbench, _| workbench.scrollable_handle("scm-list").offset().y))
    };
    let wheel = |cx: &mut VisualTestContext, lines| {
        let position = cx.debug_bounds("scm-input-field-1").unwrap().center();
        cx.simulate_event(ScrollEvent { position, delta: ScrollDelta::Lines(point(0., lines)), ..Default::default() });
    };

    let (top, list_top) = offsets(cx);
    assert_eq!(top, 3., "the first line starts below the border and the 2px padding");
    wheel(cx, -10.);
    assert_eq!(offsets(cx), (3. - 3. * line_height, list_top), "the last three of the six lines show, the list stays");
    wheel(cx, -1.);
    let (bottom, scrolled) = offsets(cx);
    assert_eq!(bottom, 3. - 3. * line_height);
    assert!(scrolled < list_top, "the list scrolls when the input is at its end");
    wheel(cx, 10.);
    assert_eq!(offsets(cx), (3., scrolled), "the input scrolls back before the list does");
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.scm.focused), Some(0));

    // A shorter message has nothing to scroll.
    wheel(cx, -10.);
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.handle_scm_request("$setInputBoxValue", &[json!(1), json!("one\ntwo")], window, cx));
        cx.notify();
    });
    assert_eq!(offsets(cx).0, 3.);
}

/// scmInput.ts: the input editor draws its first line, caret and placeholder at its 2px top padding however tall
/// `scm.inputMinLineCount` makes it, so Enter adds a line below without moving them, and its glyphs take
/// `scm.inputFontSize` with the line height (review of #763).
#[gpui::test]
fn the_scm_input_keeps_its_first_line_at_the_top_in_its_font_size(cx: &mut TestAppContext) {
    use crate::workbench::input_box_view::InputId;
    let (workbench, _receiver, cx) = workbench_in("scm-input-top", cx);
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.update_user_setting("scm.inputMinLineCount", json!(3));
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/zeta"), window, cx));
        drop(workbench.execute_command("workbench.view.scm", vec![], window, cx));
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
        workbench.focus_scm_input(window, cx);
    });
    // The window y of the first line, less the field's top: the 1px border and the 2px padding.
    let first_line = |workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext| {
        cx.run_until_parked();
        let field = cx.debug_bounds("scm-input-field-0").expect("the view draws the input");
        let (top, font_size) = workbench.read_with(cx, |workbench, _| workbench.input_first_line(InputId::ScmInput));
        (top - f32::from(field.origin.y), font_size, f32::from(field.size.height))
    };
    // The empty input: the placeholder and the caret.
    assert_eq!(first_line(&workbench, cx), (3., 13., 3. * 20. + 4. + 2.));
    cx.simulate_input("fix");
    assert_eq!(first_line(&workbench, cx), (3., 13., 3. * 20. + 4. + 2.));
    cx.simulate_keystrokes("enter");
    assert_eq!(first_line(&workbench, cx), (3., 13., 3. * 20. + 4. + 2.));

    workbench.update_in(cx, |workbench, _, cx| {
        workbench.update_user_setting("scm.inputMinLineCount", json!(1));
        workbench.update_user_setting("scm.inputFontSize", json!(20));
        cx.notify();
    });
    // Two lines of 30px (20 times 1.5).
    assert_eq!(first_line(&workbench, cx), (3., 20., 2. * 30. + 4. + 2.));
}

/// A window with two repositories and the first one's SCM input focused.
fn wrapping_input<'a>(name: &str, cx: &'a mut TestAppContext) -> (gpui::Entity<Workbench>, &'a mut VisualTestContext) {
    let (workbench, _receiver, cx) = workbench_in(name, cx);
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/zeta"), window, cx));
        drop(workbench.handle_scm_request("$registerSourceControl", &register(1, "/w/alpha"), window, cx));
        drop(workbench.execute_command("workbench.view.scm", vec![], window, cx));
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
        workbench.focus_scm_input(window, cx);
    });
    cx.run_until_parked();
    (workbench, cx)
}

fn drawn_rows(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> (Vec<String>, usize) {
    cx.run_until_parked();
    let (rows, row, _) = workbench.read_with(cx, |workbench, _| workbench.input_drawn_rows(crate::workbench::input_box_view::InputId::ScmInput));
    (rows, row)
}

const LONG_LINE: &str = "Wrap the long lines of the commit message input as VS Code does, so that all of a long subject shows while it is typed";

/// scmInput.ts (rscode#1170): `wordWrap: 'on'` shows a long line in several rows between words, the input is as high as
/// its rows, also of a repository it does not edit, and the value keeps its one line; `"[scminput]": {
/// "editor.wordWrap": "off" }` turns it off, `editor.wordWrap` alone does not.
#[gpui::test]
fn the_scm_input_wraps_long_lines_and_grows_with_their_rows(cx: &mut TestAppContext) {
    let (workbench, cx) = wrapping_input("scm-input-wrap", cx);
    let height = |handle: u64, cx: &mut VisualTestContext| {
        cx.run_until_parked();
        let selector = if handle == 0 { "scm-input-field-0" } else { "scm-input-field-1" };
        f32::from(cx.debug_bounds(selector).expect("the view draws the input").size.height)
    };
    let field_height = |rows: usize| rows as f32 * 20. + 4. + 2.;
    cx.simulate_input(LONG_LINE);
    let (rows, caret_row) = drawn_rows(&workbench, cx);
    assert!(rows.len() > 2, "{rows:?}");
    assert_eq!(rows.concat(), LONG_LINE);
    assert!(rows[..rows.len() - 1].iter().all(|row| row.ends_with(' ')), "rows break between words: {rows:?}");
    assert_eq!(caret_row, rows.len() - 1);
    assert_eq!(height(0, cx), field_height(rows.len()));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.scm.model.provider(0).unwrap().input.value.clone()), LONG_LINE);

    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.handle_scm_request("$setInputBoxValue", &[json!(1), json!(LONG_LINE)], window, cx));
        cx.notify();
    });
    assert_eq!(height(1, cx), field_height(rows.len()), "the other repository's input wraps too");

    // No break between words: between characters.
    workbench.update_in(cx, |workbench, window, cx| workbench.edit_scm_input(|input| input.set_value("x".repeat(200)), window, cx));
    let (rows, _) = drawn_rows(&workbench, cx);
    assert!(rows.len() > 2 && rows.concat() == "x".repeat(200), "{rows:?}");

    let set = |key: &str, value: Value, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, _, cx| {
            workbench.update_user_setting(key, value);
            cx.notify();
        })
    };
    set("editor.wordWrap", json!("off"), cx);
    assert_eq!(drawn_rows(&workbench, cx).0, rows);
    set("[scminput]", json!({ "editor.wordWrap": "off" }), cx);
    assert_eq!(drawn_rows(&workbench, cx).0, ["x".repeat(200)]);
    assert_eq!(height(0, cx), field_height(1));
}

/// cursorMoveCommands.ts over wrapped rows: Up and Down go by rows, Home and End to the row's edge and then the line's, and
/// a press past a row's end keeps the caret in that row, without re-shaping cached wrapped rows.
#[gpui::test]
fn the_scm_inputs_caret_moves_by_wrapped_rows(cx: &mut TestAppContext) {
    use crate::workbench::input_box_view::InputId;
    let (workbench, cx) = wrapping_input("scm-input-rows", cx);
    cx.simulate_input(LONG_LINE);
    let (rows, last) = drawn_rows(&workbench, cx);
    let initial_shapes = workbench.read_with(cx, |workbench, _| (workbench.input_shape_count(InputId::ScmInput), workbench.input_wrap_shape_count(InputId::ScmInput)));
    let caret = |cx: &mut VisualTestContext| {
        let row = drawn_rows(&workbench, cx).1;
        (workbench.read_with(cx, |workbench, _| workbench.scm.input.selection), row)
    };
    let start = |row: usize| rows[..row].concat().chars().count();
    let at = |index: usize| (index, index);

    cx.simulate_keystrokes("home");
    assert_eq!(caret(cx), (at(start(last)), last));
    cx.simulate_keystrokes("up");
    assert_eq!(caret(cx), (at(start(last - 1)), last - 1));
    cx.simulate_keystrokes("end");
    assert_eq!(caret(cx), (at(start(last)), last - 1), "the end of the row is the next one's start");
    cx.simulate_keystrokes("down");
    assert_eq!(caret(cx).1, last);
    cx.simulate_keystrokes("up up home home");
    assert_eq!(caret(cx), (at(0), 0));
    cx.simulate_keystrokes("shift-end");
    assert_eq!(caret(cx), ((0, start(1)), 0));
    cx.simulate_keystrokes("end end");
    assert_eq!(caret(cx), (at(LONG_LINE.len()), last), "from the row's end to the line's");

    cx.simulate_keystrokes("home home");
    cx.run_until_parked();
    let row = workbench.read_with(cx, |workbench, _| workbench.input_drawn_rows(InputId::ScmInput).2);
    let field = cx.debug_bounds("scm-input-field-0").unwrap();
    cx.simulate_click(gpui::point(field.right() - gpui::px(9.), row.y), gpui::Modifiers::default());
    assert_eq!(caret(cx), (at(start(1)), 0));
    let after_moves = workbench.read_with(cx, |workbench, _| (workbench.input_shape_count(InputId::ScmInput), workbench.input_wrap_shape_count(InputId::ScmInput)));
    assert_eq!(after_moves, initial_shapes, "caret moves and clicks across wrapped rows must not re-shape");
    cx.simulate_input("!");
    assert_eq!(caret(cx).0, at(start(1) + 1), "typing goes on at the next row's start");
}

/// snippetController2 in scmInput.ts (#966): `editor.action.insertSnippet` with the SCM input focused writes the snippet
/// there, at its selection with `$TM_SELECTED_TEXT` resolved and the first placeholder selected, not into the active
/// editor.
#[gpui::test]
fn insert_snippet_writes_into_the_focused_scm_input(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-input-snippet", cx);
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    let file = std::env::temp_dir().join(format!("code-gpui-scm-input-snippet-{}.txt", std::process::id()));
    std::fs::write(&file, "file text").unwrap();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.open_file(file.clone(), true, window, cx);
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/zeta"), window, cx));
        drop(workbench.execute_command("workbench.view.scm", vec![], window, cx));
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
        workbench.focus_scm_input(window, cx);
    });
    cx.run_until_parked();
    cx.simulate_input("fix");
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.execute_command("editor.action.selectAll", vec![], window, cx));
        drop(workbench.execute_command("editor.action.insertSnippet", vec![json!({ "snippet": "feat($TM_SELECTED_TEXT): ${1:subject}" })], window, cx));
    });
    cx.run_until_parked();
    let (value, selected, file_text) = workbench.read_with(cx, |workbench, _| {
        let input = &workbench.scm.input;
        (workbench.scm.model.provider(0).unwrap().input.value.clone(), input.selected_text(), workbench.editors.active().map(|editor| editor.document().lines.join("\n")))
    });
    std::fs::remove_file(&file).unwrap();
    assert_eq!(value, "feat(fix): subject");
    assert_eq!(selected, "subject", "the first placeholder is selected");
    assert_eq!(file_text.as_deref(), Some("file text"), "the active editor is left as it is");
}

/// insertSnippet.ts in the SCM input: `name` looks in `langId` when given (nothing for an unregistered one), else in
/// `scminput`; snippetSession.ts `adjustWhitespace` indents the following lines as the insert line, and
/// `ModelBasedVariableResolver` reads the line and word variables from the input.
#[gpui::test]
fn insert_snippet_in_the_scm_input_takes_lang_id_indentation_and_line_variables(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-input-snippet-language", cx);
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    let folder = workbench.read_with(cx, |workbench, _| workbench.settings.lock().unwrap().user_home().join("snippets"));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("plaintext.json"), r#"{ "Greet": { "prefix": "greet", "body": "plain" } }"#).unwrap();
    std::fs::write(folder.join("scminput.json"), r#"{ "Greet": { "prefix": "greet", "body": "scm" } }"#).unwrap();
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/zeta"), window, cx));
        drop(workbench.execute_command("workbench.view.scm", vec![], window, cx));
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
        workbench.focus_scm_input(window, cx);
    });
    cx.run_until_parked();
    let insert = |args: Value, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("editor.action.insertSnippet", vec![args], window, cx)));
        cx.run_until_parked();
        workbench.read_with(cx, |workbench, _| (workbench.scm.input.value.clone(), workbench.scm.input.selected_text()))
    };
    assert_eq!(insert(json!({ "name": "Greet", "langId": "plaintext" }), cx).0, "plain");
    assert_eq!(insert(json!({ "name": "Greet", "langId": "no-such-language" }), cx).0, "plain", "an unregistered langId inserts nothing");
    assert_eq!(insert(json!({ "name": "Greet" }), cx).0, "plainscm");
    workbench.update(cx, |workbench, _| workbench.scm.input.set_value("a\n  x".into()));
    let inserted = insert(json!({ "snippet": "$TM_LINE_INDEX$TM_LINE_NUMBER:$TM_CURRENT_WORD:$TM_CURRENT_LINE\n\t${1:item}" }), cx);
    std::fs::remove_dir_all(&folder).unwrap();
    assert_eq!(inserted, ("a\n  x12:x:  x\n    item".to_owned(), "item".to_owned()));
}

/// snippetController2.ts in the SCM input (rscode#1170): Tab and Shift+Tab go through the placeholders of an inserted
/// snippet and Escape leaves it; `TM_FILENAME` and the like name the input's model; without `snippet` or `name` the picker
/// lists the `scminput` snippets and inserts the pick into the input.
#[gpui::test]
fn a_snippet_in_the_scm_input_runs_a_session(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-input-snippet-session", cx);
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    let user = workbench.read_with(cx, |workbench, _| workbench.settings.lock().unwrap().user_home().to_path_buf());
    std::fs::create_dir_all(user.join("snippets")).unwrap();
    std::fs::write(user.join("snippets/plaintext.json"), r#"{ "Plain": { "prefix": "plain", "body": "plain" } }"#).unwrap();
    std::fs::write(user.join("snippets/scminput.json"), r#"{ "Trailer": { "prefix": "trailer", "body": "${1:key}: ${2:value}" } }"#).unwrap();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), user.join("keybindings.json"));
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/zeta"), window, cx));
        drop(workbench.execute_command("workbench.view.scm", vec![], window, cx));
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
        workbench.focus_scm_input(window, cx);
    });
    cx.run_until_parked();
    let insert = |args: Vec<Value>, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("editor.action.insertSnippet", args, window, cx)));
        cx.run_until_parked();
    };
    let input = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        let mode = workbench.update_in(cx, |workbench, window, _| workbench.key_context(window)["inSnippetMode"] == true);
        workbench.read_with(cx, |workbench, _| (workbench.scm.model.provider(0).unwrap().input.value.clone(), workbench.scm.input.selected_text(), mode))
    };
    let state = |value: &str, selected: &str, mode: bool| (value.to_owned(), selected.to_owned(), mode);

    insert(vec![json!({ "snippet": "${1:type}(${2:scope}): ${3:subject}$0" })], cx);
    assert_eq!(input(cx), state("type(scope): subject", "type", true));
    cx.simulate_input("feat");
    cx.simulate_keystrokes("tab");
    assert_eq!(input(cx), state("feat(scope): subject", "scope", true));
    cx.simulate_input("scm");
    cx.simulate_keystrokes("shift-tab");
    assert_eq!(input(cx), state("feat(scm): subject", "feat", true));
    cx.simulate_keystrokes("tab tab");
    assert_eq!(input(cx), state("feat(scm): subject", "subject", true));
    cx.simulate_input("wrap");
    cx.simulate_keystrokes("tab");
    assert_eq!(input(cx), state("feat(scm): wrap", "", false), "the final stop ends the session");

    let clear = |cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, cx| workbench.edit_scm_input(|input| input.set_value(String::new()), window, cx));
    clear(cx);
    insert(vec![json!({ "snippet": "${1:a} ${2:b}" })], cx);
    cx.simulate_keystrokes("escape");
    assert_eq!(input(cx), state("a b", "a", false));

    clear(cx);
    insert(vec![json!({ "snippet": "$TM_FILENAME|$TM_FILENAME_BASE|$TM_DIRECTORY|$TM_FILEPATH" })], cx);
    let (directory, path) = if cfg!(windows) { (r"git\scm0", r"git\scm0\input") } else { ("git/scm0", "git/scm0/input") };
    assert_eq!(input(cx).0, format!("input|input|{directory}|{path}"));

    clear(cx);
    insert(vec![], cx);
    let labels = workbench.read_with(cx, |workbench, _| {
        let picker = workbench.quick_inputs.current().expect("the snippet picker");
        picker.order.iter().map(|row| picker.rows[*row].item.label.clone()).collect::<Vec<_>>()
    });
    assert_eq!(labels, ["trailer"]);
    cx.simulate_keystrokes("enter");
    assert_eq!(input(cx), state("key: value", "key", true));
    cx.simulate_keystrokes("tab");
    assert_eq!(input(cx).1, "value");
    std::fs::remove_dir_all(user.parent().unwrap()).unwrap();
}

/// scmViewService.ts: a click selects one repository, Cmd+click adds one in `multiple` mode, `single` mode keeps the
/// first shown, and `toggleRepositoryVisibility` in `single` mode swaps the shown repository.
#[gpui::test]
fn the_repositories_selection_is_what_changes_shows(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-repositories-selection", cx);
    let shown = |workbench: &Workbench| workbench.visible_scm_providers().iter().map(|provider| provider.handle).collect::<Vec<_>>();
    workbench.update_in(cx, |workbench, window, cx| {
        for (handle, root) in [(0, "/w/zeta"), (1, "/w/alpha"), (2, "/w/beta")] {
            drop(workbench.handle_scm_request("$registerSourceControl", &register(handle, root), window, cx));
        }
        assert_eq!(shown(workbench), [0, 1, 2]);
        workbench.click_scm_tree_row("repo:1", Default::default());
        assert_eq!((shown(workbench), workbench.scm.focused), (vec![1], Some(1)));
        workbench.click_scm_tree_row("repo:2", crate::workbench::explorer_actions::list_multi_select_key());
        assert_eq!((shown(workbench), workbench.scm.focused), (vec![1, 2], Some(2)));
        drop(workbench.execute_command("workbench.scm.action.repositories.setSelectionMode.single", vec![], window, cx));
        assert_eq!((shown(workbench), workbench.scm.focused), (vec![1], Some(1)));
        drop(workbench.execute_command("workbench.scm.action.toggleRepositoryVisibility.scm0", vec![], window, cx));
        assert_eq!((shown(workbench), workbench.scm.focused), (vec![0], Some(0)));
        drop(workbench.execute_command("workbench.scm.action.repositories.setSelectionMode.multiple", vec![], window, cx));
        assert_eq!(shown(workbench), [0, 1, 2]);
    });
}

/// listWidget.ts and listCommands.ts on the Repositories tree: Shift+click selects the range from the anchor and
/// keeps the selection outside the anchor's run; the arrows move the focus, Enter selects, Shift+Up extends the
/// selection and Cmd+A selects every row, each selection the shown repositories.
#[gpui::test]
fn the_repositories_tree_takes_shift_clicks_and_keys(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-repositories-keys", cx);
    let shown = |workbench: &Workbench| workbench.visible_scm_providers().iter().map(|provider| provider.handle).collect::<Vec<_>>();
    let cmd = crate::workbench::explorer_actions::list_multi_select_key();
    let shift = gpui::Modifiers { shift: true, ..Default::default() };
    workbench.update_in(cx, |workbench, window, cx| {
        for (handle, root) in [(0, "/w/zeta"), (1, "/w/alpha"), (2, "/w/beta"), (3, "/w/gamma")] {
            drop(workbench.handle_scm_request("$registerSourceControl", &register(handle, root), window, cx));
        }
        workbench.click_scm_tree_row("repo:0", Default::default());
        workbench.click_scm_tree_row("repo:3", cmd);
        workbench.click_scm_tree_row("repo:1", shift);
        assert_eq!((shown(workbench), workbench.scm.focused), (vec![0, 1, 2, 3], Some(1)));
        workbench.click_scm_tree_row("repo:1", Default::default());
        window.focus(&workbench.scm.repositories.focus.clone(), cx);
        let mut run = |workbench: &mut Workbench, id: &str| assert!(matches!(workbench.execute_command(id, vec![], window, cx), crate::commands::Outcome::Ready(Ok(_))), "{id}");
        run(workbench, "list.focusDown");
        assert_eq!((shown(workbench), workbench.scm.repositories.focused.as_deref()), (vec![1], Some("repo:2")));
        run(workbench, "list.select");
        assert_eq!((shown(workbench), workbench.scm.focused), (vec![2], Some(2)));
        run(workbench, "list.expandSelectionUp");
        assert_eq!((shown(workbench), workbench.scm.focused), (vec![1, 2], Some(1)));
        run(workbench, "list.focusLast");
        run(workbench, "list.selectAll");
        assert_eq!(shown(workbench), [0, 1, 2, 3]);
    });
}

/// listCommands.ts `list.toggleSelection` and `list.clear` (Escape) on the Repositories tree change its selection, not
/// the shown repositories; `updateTreeSelection` selects the shown ones again once they change.
#[gpui::test]
fn escape_and_toggle_selection_leave_the_shown_repositories(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-repositories-clear", cx);
    let shown = |workbench: &Workbench| workbench.visible_scm_providers().iter().map(|provider| provider.handle).collect::<Vec<_>>();
    let drawn = |workbench: &Workbench| ["repo:0", "repo:1", "repo:2"].into_iter().filter(|id| workbench.scm_tree_row_selected(id)).collect::<Vec<_>>();
    workbench.update_in(cx, |workbench, window, cx| {
        for (handle, root) in [(0, "/w/alpha"), (1, "/w/beta"), (2, "/w/gamma")] {
            drop(workbench.handle_scm_request("$registerSourceControl", &register(handle, root), window, cx));
        }
        workbench.click_scm_tree_row("repo:0", Default::default());
        window.focus(&workbench.scm.repositories.focus.clone(), cx);
        let mut run = |workbench: &mut Workbench, id: &str| assert!(matches!(workbench.execute_command(id, vec![], window, cx), crate::commands::Outcome::Ready(Ok(_))), "{id}");
        run(workbench, "list.focusDown");
        run(workbench, "list.toggleSelection");
        assert_eq!((shown(workbench), drawn(workbench)), (vec![0], vec!["repo:0", "repo:1"]));
        run(workbench, "list.clear");
        assert_eq!((shown(workbench), drawn(workbench)), (vec![0], vec![]));
        workbench.click_scm_tree_row("repo:2", Default::default());
        workbench.set_visible_scm_repositories(vec![1]);
        assert_eq!((shown(workbench), drawn(workbench)), (vec![1], vec!["repo:1"]));
    });
}

/// scmRepositoriesViewPane.ts: turning explorer mode on expands a lone repository, so does `didFinishLoadingRepositories`
/// without a stored view state, and `scm.repositoriesViewState` brings back the expanded rows with their children.
#[gpui::test]
fn explorer_mode_expands_a_lone_repository_and_restores_expanded_rows(cx: &mut TestAppContext) {
    let (workbench, receiver, cx) = workbench_in("scm-repositories-view-state", cx);
    let groups = json!([{ "id": "branches", "name": "Branches" }]);
    let set = |workbench: &mut Workbench, key: &str, value: Value, cx: &mut gpui::Context<Workbench>| {
        let before = workbench.model_creation_options();
        let change = workbench.settings.lock().unwrap().update_value(key, Some(&value), config::service::Target::User, None, &[]).unwrap();
        workbench.configuration_changed(&change, before, cx);
    };
    workbench.update_in(cx, |workbench, window, cx| {
        set(workbench, "scm.repositories.selectionMode", json!("single"), cx);
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/repo"), window, cx));
        drop(workbench.handle_scm_request("$updateSourceControl", &[json!(0), json!({ "hasArtifactProvider": true })], window, cx));
        set(workbench, "scm.repositories.explorer", json!(true), cx);
    });
    answer(&receiver, [("$provideArtifactGroups", groups.clone())]);
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, _, cx| {
        assert_eq!(tree_rows(workbench), ["0 repo0 +", "1 Branches +"]);
        workbench.toggle_scm_artifact_row(0, Some("branches".into()), "artifactGroup:0/branches".into(), cx);
    });
    answer(&receiver, [("$provideArtifacts", json!([{ "id": "main", "name": "main" }]))]);
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.store_scm_repositories_view_state();
        drop(workbench.handle_scm_request("$unregisterSourceControl", &[json!(0)], window, cx));
        workbench.scm.repositories = crate::workbench::scm_repositories_view::RepositoriesView::new(cx);
        workbench.restore_scm_repositories_view_state();
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/repo"), window, cx));
        drop(workbench.handle_scm_request("$updateSourceControl", &[json!(0), json!({ "hasArtifactProvider": true })], window, cx));
    });
    answer(&receiver, [("$provideArtifactGroups", groups.clone())]);
    cx.run_until_parked();
    answer(&receiver, [("$provideArtifacts", json!([{ "id": "main", "name": "main" }]))]);
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| assert_eq!(tree_rows(workbench), ["0 repo0 +", "1 Branches +", "2 main"]));
}

/// scmViewService.ts `eventuallyFinishLoading`: 5 s after the last repository came, the autorun expands a lone one.
#[gpui::test]
fn a_lone_repository_expands_once_repositories_finish_loading(cx: &mut TestAppContext) {
    let (workbench, receiver, cx) = workbench_in("scm-repositories-finish-loading", cx);
    let groups = json!([{ "id": "branches", "name": "Branches" }]);
    let set = |workbench: &mut Workbench, key: &str, value: Value, cx: &mut gpui::Context<Workbench>| {
        let before = workbench.model_creation_options();
        let change = workbench.settings.lock().unwrap().update_value(key, Some(&value), config::service::Target::User, None, &[]).unwrap();
        workbench.configuration_changed(&change, before, cx);
    };
    workbench.update_in(cx, |workbench, window, cx| {
        set(workbench, "scm.repositories.selectionMode", json!("single"), cx);
        set(workbench, "scm.repositories.explorer", json!(true), cx);
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/repo"), window, cx));
        drop(workbench.handle_scm_request("$updateSourceControl", &[json!(0), json!({ "hasArtifactProvider": true })], window, cx));
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(4));
    assert!(receiver.try_iter().all(|message| message.method != "$provideArtifactGroups"));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    answer(&receiver, [("$provideArtifactGroups", groups)]);
}

/// scmViewService.ts `scm:view:visibleRepositories`: stored once repositories finish loading, it picks the shown
/// repositories of the next ones until they finish loading again; a repository it lacks shows them all.
#[gpui::test]
fn the_shown_repositories_come_back_with_their_sort_key(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-visible-repositories", cx);
    let shown = |workbench: &Workbench| workbench.visible_scm_providers().iter().map(|provider| provider.handle).collect::<Vec<_>>();
    let roots = [(0, "/w/alpha"), (1, "/w/beta"), (2, "/w/gamma")];
    workbench.update_in(cx, |workbench, window, cx| {
        for (handle, root) in roots {
            drop(workbench.handle_scm_request("$registerSourceControl", &register(handle, root), window, cx));
        }
        workbench.click_scm_tree_row("repo:1", Default::default());
        drop(workbench.execute_command("workbench.scm.action.repositories.setSortKey.name", vec![], window, cx));
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(5));
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.scm_extension_host_stopping();
        let stored: Value = serde_json::from_str(workbench.workspace_storage.lock().unwrap().get("scm:view:visibleRepositories").unwrap()).unwrap();
        assert_eq!(stored, json!({ "all": ["git:Git:file:///w/alpha", "git:Git:file:///w/beta", "git:Git:file:///w/gamma"], "visible": [1], "sortKey": "name" }));
        workbench.scm.model = Default::default();
        workbench.scm.sort_key = None;
        workbench.scm.previous_state = None;
        workbench.restore_scm_view_state();
        assert_eq!(workbench.scm_repository_sort_key(), "name");
        for (handle, root) in roots.map(|(handle, root)| (handle + 10, root)) {
            drop(workbench.handle_scm_request("$registerSourceControl", &register(handle, root), window, cx));
        }
        assert_eq!((shown(workbench), workbench.scm.focused), (vec![11], Some(11)));
        drop(workbench.handle_scm_request("$registerSourceControl", &register(13, "/w/delta"), window, cx));
        assert_eq!(shown(workbench), [10, 11, 13, 12], "by name: alpha, beta, delta, gamma");
    });
}

/// scmViewService.ts `onDidAddRepository` 1.148.0: a repository found after loading finished (a submodule) that the
/// stored state hid stays hidden; one it does not know shows.
#[gpui::test]
fn a_repository_found_after_loading_keeps_its_stored_hidden_state(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-late-repository", cx);
    let shown = |workbench: &Workbench| workbench.visible_scm_providers().iter().map(|provider| provider.handle).collect::<Vec<_>>();
    workbench.update_in(cx, |workbench, window, cx| {
        let stored = json!({ "all": ["git:Git:file:///w/alpha", "git:Git:file:///w/beta", "git:Git:file:///w/alpha/sub"], "visible": [0, 1] });
        workbench.workspace_storage.lock().unwrap().set("scm:view:visibleRepositories", stored.to_string());
        workbench.restore_scm_view_state();
        for (handle, root) in [(0, "/w/alpha"), (1, "/w/beta")] {
            drop(workbench.handle_scm_request("$registerSourceControl", &register(handle, root), window, cx));
        }
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(5));
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.handle_scm_request("$registerSourceControl", &register(2, "/w/alpha/sub"), window, cx));
        assert_eq!(shown(workbench), [0, 1]);
        drop(workbench.handle_scm_request("$registerSourceControl", &register(3, "/w/gamma"), window, cx));
        assert_eq!(shown(workbench), [0, 1, 3]);
    });
}

/// scmRepositoriesViewPane.ts `RepositoryTreeDataSource` in explorer mode: a repository expands into its artifact groups
/// and a group with folders into a `ResourceTree` of its artifacts, single-child folders compressed; MainThreadSCM
/// `$onDidChangeArtifacts` asks the expanded repository and groups again.
#[gpui::test]
fn explorer_mode_lists_artifact_groups_and_refreshes_them(cx: &mut TestAppContext) {
    let (workbench, receiver, cx) = workbench_in("scm-repositories-artifacts", cx);
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.execute_command("workbench.scm.action.repositories.setSelectionMode.single", vec![], window, cx));
        workbench.update_setting("scm.repositories.explorer", json!(true));
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/repo"), window, cx));
        drop(workbench.handle_scm_request("$updateSourceControl", &[json!(0), json!({ "hasArtifactProvider": true })], window, cx));
        assert_eq!(tree_rows(workbench), ["0 repo0 +"]);
        workbench.toggle_scm_artifact_row(0, None, "repo:0".into(), cx);
    });
    let groups = json!([{ "id": "branches", "name": "Branches", "supportsFolders": true }, { "id": "tags", "name": "Tags" }]);
    assert_eq!(answer(&receiver, [("$provideArtifactGroups", groups.clone())]), [[json!(0)]]);
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, _, cx| {
        assert_eq!(tree_rows(workbench), ["0 repo0 +", "1 Branches +", "1 Tags +"]);
        workbench.toggle_scm_artifact_row(0, Some("branches".into()), "artifactGroup:0/branches".into(), cx);
    });
    let artifact = |name: &str, timestamp: i64| json!({ "id": name, "name": name, "timestamp": timestamp });
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let day = 24 * 60 * 60 * 1000;
    let branches = json!([artifact("main", now), artifact("feature/login/ui", now - 3 * day), artifact("feature/login/api", now - 3 * day), artifact("release/v1/rc", now - 3 * day), artifact("feature/login", now)]);
    assert_eq!(answer(&receiver, [("$provideArtifacts", branches)]), [[json!(0), json!("branches")]]);
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.toggle_scm_artifact_row(0, None, "artifactFolder:0/branches/feature".into(), cx);
        assert_eq!(tree_rows(workbench), ["0 repo0 +", "1 Branches +", "2 main", "2 feature/-", "3 login/+", "2 release/v1/+", "1 Tags +"]);
        workbench.toggle_scm_artifact_row(0, None, "artifactFolder:0/branches/feature/login".into(), cx);
        assert_eq!(tree_rows(workbench)[4..7], ["3 login/-", "4 ui", "4 api ="]);
        drop(workbench.handle_scm_request("$onDidChangeArtifacts", &[json!(0), json!(["branches"])], window, cx));
    });
    // resourceTree.test.ts: removing the last children of feature/login leaves its own artifact.
    let asked = answer(&receiver, [("$provideArtifactGroups", groups), ("$provideArtifacts", json!([artifact("feature/login", now)]))]);
    assert_eq!(asked, [vec![json!(0)], vec![json!(0), json!("branches")]]);
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| assert_eq!(tree_rows(workbench), ["0 repo0 +", "1 Branches +", "2 feature/-", "3 login", "1 Tags +"]));
}

/// scm.css hides a duplicate timestamp's border for both the focused row and the selected row.
#[gpui::test]
fn duplicate_timestamp_bar_follows_focus_and_selection(cx: &mut TestAppContext) {
    let (workbench, receiver, cx) = workbench_in("scm-timestamp-bar", cx);
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.execute_command("workbench.scm.action.repositories.setSelectionMode.single", vec![], window, cx));
        workbench.update_setting("scm.repositories.explorer", json!(true));
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/repo"), window, cx));
        drop(workbench.handle_scm_request("$updateSourceControl", &[json!(0), json!({ "hasArtifactProvider": true })], window, cx));
        drop(workbench.execute_command("workbench.view.scm", vec![], window, cx));
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
        drop(workbench.execute_command("workbench.scm.repositories.focus", vec![], window, cx));
        workbench.toggle_scm_artifact_row(0, None, "repo:0".into(), cx);
    });
    answer(&receiver, [("$provideArtifactGroups", json!([{ "id": "tags", "name": "Tags" }]))]);
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, _, cx| workbench.toggle_scm_artifact_row(0, Some("tags".into()), "artifactGroup:0/tags".into(), cx));
    answer(&receiver, [("$provideArtifacts", json!([{ "id": "a", "name": "a", "timestamp": 1000 }, { "id": "b", "name": "b", "timestamp": 1000 }]))]);
    cx.run_until_parked();
    let bar = "scm-duplicate-timestamp-bar";
    assert!(cx.debug_bounds(bar).is_some());
    let a = "artifact:0/tags/a";
    let b = "artifact:0/tags/b";
    for (selected, focused, visible) in [(a, b, false), (b, a, false), (b, b, false), (a, a, true)] {
        workbench.update_in(cx, |workbench, _, cx| {
            workbench.click_scm_tree_row(selected, Default::default());
            assert!(workbench.scm_tree_row_selected(selected));
            workbench.scm.repositories.focused = Some(focused.into());
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds(bar).is_some(), visible, "selected {selected}, focused {focused}");
    }
}

/// activity.test.ts: `scm.countBadge` `all` sums every repository, not only the selected ones (#350088).
#[gpui::test]
fn the_count_badge_all_sums_every_repository(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-count-badge", cx);
    workbench.update_in(cx, |workbench, window, cx| {
        for (handle, root) in [(0, "/w/a"), (1, "/w/b")] {
            drop(workbench.handle_scm_request("$registerSourceControl", &register(handle, root), window, cx));
            drop(workbench.handle_scm_request("$updateSourceControl", &[json!(handle), json!({ "count": handle + 2 })], window, cx));
        }
        workbench.scm.visible = vec![0];
    });
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.scm_badge(), 5));
}

/// scmViewPane.ts `revealActiveEditorResource` (`scm.autoReveal`): the active editor's resource is selected, from the
/// last group that lists it; a staged change's diff matches its `multiDiffEditorModifiedUri` (#349972) and an editor
/// change expands the collapsed group; the view shown again keeps a collapsed group collapsed (#351225).
#[gpui::test]
fn the_active_editor_reveals_its_scm_resource(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-auto-reveal", cx);
    let root = std::env::temp_dir().join(format!("rscode-scm-auto-reveal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    for name in ["a.txt", "b.txt", "staged.txt"] {
        std::fs::write(root.join(name), name).unwrap();
    }
    let uri = |name: &str| json!({ "scheme": "file", "path": root.join(name).to_string_lossy() });
    let raw = |handle: u64, name: &str, modified: Value| json!([handle, uri(name), [null, null], "Modified", false, false, "", null, null, modified]);
    let request = |cx: &mut VisualTestContext, method: &str, args: Vec<Value>| workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_scm_request(method, &args, window, cx)));
    request(cx, "$registerSourceControl", register(0, &root.to_string_lossy()));
    let groups = json!([[1, "index", "Staged Changes", {}, false], [2, "workingTree", "Changes", {}, false]]);
    request(cx, "$registerGroups", vec![json!(0), groups, json!([[1, [[0, 0, [raw(1, "a.txt", uri("staged.txt"))]]]], [2, [[0, 0, [raw(2, "b.txt", Value::Null), raw(3, "a.txt", Value::Null)]]]]])]);
    // The view drawn in one frame reveals in the next.
    let draw = |cx: &mut VisualTestContext| {
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update(|window, cx| drop(window.draw(cx)));
        }
    };
    let run = |cx: &mut VisualTestContext, id: &str, args: Vec<Value>| workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(id, args, window, cx)));
    let state = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| (workbench.scm.selected, workbench.scm.collapsed.contains(&(0, 1))));
    run(cx, "workbench.view.scm", Vec::new());
    draw(cx);

    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(root.join("a.txt"), true, window, cx));
    draw(cx);
    assert_eq!(state(cx), (Some((0, 2, Some(3))), false), "the last group that lists the file");

    workbench.update(cx, |workbench, _| _ = workbench.scm.collapsed.insert((0, 1)));
    run(cx, "_workbench.diff", vec![uri("a.txt"), uri("staged.txt"), json!("a.txt (Index)")]);
    draw(cx);
    assert_eq!(state(cx), (Some((0, 1, Some(1))), false), "the staged diff's resource, its group expanded");

    workbench.update(cx, |workbench, _| {
        workbench.scm.collapsed.insert((0, 1));
        workbench.scm.selected = None;
    });
    run(cx, "workbench.view.explorer", Vec::new());
    draw(cx);
    run(cx, "workbench.view.scm", Vec::new());
    draw(cx);
    assert_eq!(state(cx), (None, true), "shown again, the collapsed group stays collapsed");
    std::fs::remove_dir_all(root).unwrap();
}

/// listView.ts renders only the rows in view: of 600 changes the first screen draws the first rows, a scroll to the
/// end the last ones in their place, and a reveal the selected one.
#[gpui::test]
fn the_changes_draw_only_the_rows_in_view(cx: &mut TestAppContext) {
    use crate::workbench::list_scroll::ListId;

    let (workbench, _receiver, cx) = workbench_in("scm-rows-in-view", cx);
    let resource = |handle: u64| json!([handle, { "scheme": "file", "path": format!("/w/repo/file{handle:03}.txt") }, [null, null], "Modified", false, false, "", null, null, null]);
    let resources: Vec<Value> = (1..=600).map(resource).collect();
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/repo"), window, cx));
        drop(workbench.handle_scm_request("$registerGroups", &[json!(0), json!([[2, "workingTree", "Changes", {}, false]]), json!([[2, [[0, 0, resources]]]])], window, cx));
        drop(workbench.execute_command("workbench.view.scm", Vec::new(), window, cx));
    });
    let draw = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
    };
    draw(cx);
    assert!(cx.debug_bounds("scm-resource-0-2-1").is_some());
    assert!(cx.debug_bounds("scm-resource-0-2-600").is_none(), "a row far below the view is not drawn");

    workbench.update(cx, |workbench, cx| workbench.set_list_scroll(ListId::Scrollable("scm-list"), gpui::point(0., 1e6), cx));
    draw(cx);
    let list = workbench.read_with(cx, |workbench, _| workbench.scrollable_handle("scm-list").bounds());
    let last = cx.debug_bounds("scm-resource-0-2-600").expect("the last row is drawn");
    assert!(cx.debug_bounds("scm-resource-0-2-1").is_none(), "a row scrolled out of view is not drawn");
    assert_eq!(last.bottom(), list.bottom(), "the rows out of view keep their height");

    workbench.update(cx, |workbench, cx| {
        workbench.set_list_scroll(ListId::Scrollable("scm-list"), gpui::point(0., 0.), cx);
        workbench.scm.selected = Some((0, 2, Some(300)));
        workbench.scm.reveal_selected.set(true);
        cx.notify();
    });
    draw(cx);
    draw(cx);
    assert!(cx.debug_bounds("scm-resource-0-2-300").is_some(), "the revealed row is drawn");
}

/// paneCompositePart.css: a compact Activity Bar tab keeps its badge while another view is active.
#[gpui::test]
fn the_horizontal_activity_bar_shows_scm_count_and_progress(cx: &mut TestAppContext) {
    use crate::workbench::layout::Part;
    use gpui::px;
    use std::time::Duration;

    let (workbench, _receiver, cx) = workbench_in("scm-activity-badge", cx);
    let badge = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| drop(window.draw(cx)));
        cx.debug_bounds("badge-workbench.view.scm")
    };
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.update_setting("workbench.activityBar.location", json!("top"));
        workbench.set_part_hidden(Part::SideBar, false, cx);
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/repo"), window, cx));
        drop(workbench.handle_scm_request("$updateSourceControl", &[json!(0), json!({ "count": 24 })], window, cx));
    });
    let count = badge(cx).expect("Source Control shows the count with Explorer active");
    assert!(count.size.width > px(13.), "two digits");
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.execute_command("workbench.view.scm", Vec::new(), window, cx));
        workbench.start_activity_progress(1, &json!(3), None, None, window, cx);
    });
    assert_eq!(badge(cx).unwrap().size, count.size);
    cx.executor().advance_clock(Duration::from_millis(300));
    assert_eq!(badge(cx).unwrap().size, gpui::size(px(13.), px(13.)));
    workbench.update_in(cx, |workbench, window, cx| workbench.end_activity_progress(1, window, cx));
    cx.executor().advance_clock(Duration::from_millis(300));
    assert_eq!(badge(cx).unwrap().size, count.size);
    workbench.update(cx, |workbench, cx| {
        workbench.update_setting("workbench.activityBar.location", json!("bottom"));
        cx.notify();
    });
    let bottom = badge(cx).expect("the bottom bar shows the count too");
    assert!(bottom.origin.y > count.origin.y);
    workbench.update(cx, |workbench, cx| {
        workbench.update_setting("scm.countBadge", json!("off"));
        assert_eq!(workbench.scm_badge(), 0);
        cx.notify();
    });
    assert!(badge(cx).is_none());
}

#[gpui::test]
fn scm_input_keeps_gits_localized_hint_and_substitutes_the_configured_binding(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-hint", cx);
    let _pack = crate::nls::test_pack::set(json!({
        "vs/workbench/contrib/scm/browser/scm.contribution": { "scmChanges": "Zmiany" }
    }));
    workbench.update_in(cx, |workbench, window, cx| {
        let binding = crate::keybindings::Item::new(crate::keybindings::parse_keybinding("f8"), "scm.acceptInput", None, None, false);
        workbench.set_user_keybindings(vec![binding]);
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/Changes"), window, cx));
        drop(workbench.handle_scm_request("$setInputBoxPlaceholder", &[json!(0), json!("Wiadomość na Changes ({0})")], window, cx));
        let input = &workbench.active_scm_provider().unwrap().input;
        assert_eq!(workbench.scm_input_placeholder(&input.placeholder), "Wiadomość na Changes (F8)");
        assert_eq!(workbench.scm_input_placeholder("Changes"), "Changes");
    });
}

#[gpui::test]
fn scm_input_caret_movement_reuses_cached_shaped_lines(cx: &mut TestAppContext) {
    use crate::workbench::input_box_view::InputId;
    let (workbench, _receiver, cx) = workbench_in("scm-input-shape-cache", cx);
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    let message = (0..30).map(|i| format!("line {i:02}: commit message body with café 🚀")).collect::<Vec<_>>().join("\n");
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.update_user_setting("scm.inputMaxLineCount", json!(4));
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/zeta"), window, cx));
        drop(workbench.execute_command("workbench.view.scm", vec![], window, cx));
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
        workbench.focus_scm_input(window, cx);
        workbench.edit_scm_input(|input| input.set_value(message), window, cx);
    });
    cx.run_until_parked();
    let initial_rows = drawn_rows(&workbench, cx).0.len();
    assert!(initial_rows >= 30, "expected at least 30 wrapped rows, got {initial_rows}");
    let initial_shapes = workbench.read_with(cx, |workbench, _| workbench.input_shape_count(InputId::ScmInput));
    let initial_wrap_shapes = workbench.read_with(cx, |workbench, _| workbench.input_wrap_shape_count(InputId::ScmInput));
    assert_eq!(initial_shapes, initial_rows, "initial paint should shape all wrapped rows once");

    // Caret moves, selection changes, and blink/redraw ticks must reuse cached ShapedLines with zero re-shaping.
    for keystroke in ["left", "left", "up", "up", "up", "up", "up", "home", "end", "shift-left", "alt-left", "alt-right", "down", "right"] {
        cx.simulate_keystrokes(keystroke);
        cx.run_until_parked();
    }
    workbench.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let after_moves = workbench.read_with(cx, |workbench, _| workbench.input_shape_count(InputId::ScmInput));
    let after_wrap_moves = workbench.read_with(cx, |workbench, _| workbench.input_wrap_shape_count(InputId::ScmInput));
    assert_eq!(after_moves, initial_shapes, "caret moves and redraws must not re-shape lines");
    assert_eq!(after_wrap_moves, initial_wrap_shapes, "caret moves and redraws must not re-wrap lines");

    // Changing text invalidates the cache.
    cx.simulate_input("!");
    cx.run_until_parked();
    let edited_rows = drawn_rows(&workbench, cx).0.len();
    let after_edit = workbench.read_with(cx, |workbench, _| workbench.input_shape_count(InputId::ScmInput));
    assert_eq!(after_edit, initial_shapes + edited_rows, "text edit must invalidate the shape cache");

    // Changing font size invalidates the cache.
    workbench.update_in(cx, |workbench, _, cx| {
        workbench.update_user_setting("scm.inputFontSize", json!(18));
        cx.notify();
    });
    cx.run_until_parked();
    let larger_rows = drawn_rows(&workbench, cx).0.len();
    let after_font_size = workbench.read_with(cx, |workbench, _| workbench.input_shape_count(InputId::ScmInput));
    assert_eq!(after_font_size, after_edit + larger_rows, "font size change must invalidate the shape cache");
}

/// Issue #396: revealing a selected resource across many nested repositories scrolls directly without disabling
/// virtualization, and offscreen repository inputs and action buttons are not materialized.
#[gpui::test]
fn revealing_an_scm_resource_in_many_repositories_keeps_virtualization(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-many-repos-reveal", cx);
    let action_button = json!({ "command": { "id": "git.commit", "title": "Commit" }, "enabled": true });
    workbench.update_in(cx, |workbench, window, cx| {
        for repo in 0..24u64 {
            let root = format!("/w/nested/repo-{repo:02}");
            drop(workbench.handle_scm_request("$registerSourceControl", &register(repo, &root), window, cx));
            drop(workbench.handle_scm_request("$updateSourceControl", &[json!(repo), json!({ "actionButton": action_button })], window, cx));
            let resources: Vec<Value> = (1..=50u64)
                .map(|handle| json!([handle, { "scheme": "file", "path": format!("{root}/file{handle:03}.txt") }, [null, null], "Modified", false, false, "", null, null, null]))
                .collect();
            drop(workbench.handle_scm_request("$registerGroups", &[json!(repo), json!([[1, "workingTree", "Changes", {}, false]]), json!([[1, [[0, 0, resources]]]])], window, cx));
        }
        drop(workbench.execute_command("workbench.view.scm", Vec::new(), window, cx));
    });
    let draw = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
    };
    draw(cx);
    assert!(cx.debug_bounds("scm-input-field-0").is_some(), "top repository input is drawn");
    assert!(cx.debug_bounds("scm-action-button-0").is_some(), "top repository action button is drawn");
    assert!(cx.debug_bounds("scm-resource-0-1-1").is_some(), "top repository resource is drawn");
    assert!(cx.debug_bounds("scm-input-field-23").is_none(), "offscreen repository input is virtualized");
    assert!(cx.debug_bounds("scm-action-button-23").is_none(), "offscreen repository action button is virtualized");
    assert!(cx.debug_bounds("scm-resource-23-1-50").is_none(), "offscreen repository resource is virtualized");

    workbench.update(cx, |workbench, cx| {
        workbench.scm.selected = Some((12, 1, Some(25)));
        workbench.scm.reveal_selected.set(true);
        cx.notify();
    });
    // Frame 1 computes the scroll offset without disabling virtualization.
    draw(cx);
    assert!(cx.debug_bounds("scm-input-field-23").is_none(), "reveal frame must keep virtualization enabled");
    assert!(cx.debug_bounds("scm-resource-23-1-50").is_none(), "reveal frame must not materialize distant resources");

    // Frame 2 draws the revealed row at the new scroll offset while keeping distant rows virtualized.
    draw(cx);
    assert!(cx.debug_bounds("scm-resource-12-1-25").is_some(), "the revealed row is drawn");
    assert!(cx.debug_bounds("scm-input-field-0").is_none(), "rows above the revealed viewport are virtualized");
    assert!(cx.debug_bounds("scm-action-button-0").is_none(), "action buttons above the revealed viewport are virtualized");
    assert!(cx.debug_bounds("scm-input-field-23").is_none(), "rows below the revealed viewport are virtualized");
    assert!(cx.debug_bounds("scm-action-button-23").is_none(), "action buttons below the revealed viewport are virtualized");
}

/// Offscreen repository inputs and action buttons keep their exact height in the virtualized spacer so scrolling to
/// the bottom lands flush on the last row.
#[gpui::test]
fn offscreen_repository_inputs_and_action_buttons_preserve_scroll_height(cx: &mut TestAppContext) {
    use crate::workbench::list_scroll::ListId;

    let (workbench, _receiver, cx) = workbench_in("scm-many-repos-height", cx);
    let action_button = json!({ "command": { "id": "git.commit", "title": "Commit" }, "enabled": true });
    workbench.update_in(cx, |workbench, window, cx| {
        for repo in 0..24u64 {
            let root = format!("/w/nested/repo-{repo:02}");
            drop(workbench.handle_scm_request("$registerSourceControl", &register(repo, &root), window, cx));
            drop(workbench.handle_scm_request("$updateSourceControl", &[json!(repo), json!({ "actionButton": action_button })], window, cx));
            let resources: Vec<Value> = (1..=10u64)
                .map(|handle| json!([handle, { "scheme": "file", "path": format!("{root}/file{handle:02}.txt") }, [null, null], "Modified", false, false, "", null, null, null]))
                .collect();
            drop(workbench.handle_scm_request("$registerGroups", &[json!(repo), json!([[1, "workingTree", "Changes", {}, false]]), json!([[1, [[0, 0, resources]]]])], window, cx));
        }
        drop(workbench.execute_command("workbench.view.scm", Vec::new(), window, cx));
    });
    let draw = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
    };
    draw(cx);
    workbench.update(cx, |workbench, cx| workbench.set_list_scroll(ListId::Scrollable("scm-list"), gpui::point(0., 1e6), cx));
    draw(cx);
    let list = workbench.read_with(cx, |workbench, _| workbench.scrollable_handle("scm-list").bounds());
    let last = cx.debug_bounds("scm-resource-23-1-10").expect("the last repository's last row is drawn");
    assert_eq!(last.bottom(), list.bottom(), "offscreen inputs and action buttons keep their exact height");
    assert!(cx.debug_bounds("scm-input-field-23").is_some(), "the bottom repository's input is drawn");
    assert!(cx.debug_bounds("scm-action-button-23").is_some(), "the bottom repository's action button is drawn");
    assert!(cx.debug_bounds("scm-input-field-0").is_none(), "the top repository's input is virtualized");
    assert!(cx.debug_bounds("scm-action-button-0").is_none(), "the top repository's action button is virtualized");
}

/// iconlabel.css `.monaco-icon-label-container` & scm.css `.monaco-decoration-badge-content`: a long resource file name
/// truncates with an ellipsis instead of pushing the status badge past the right edge of a narrow SCM pane.
#[gpui::test]
fn scm_resource_row_keeps_status_badge_aligned_for_long_file_names(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-resource-badge-alignment", cx);
    let short_path = "/w/repo/short.rs";
    let long_path = "/w/repo/src/nested/very_long_file_name_that_exceeds_the_narrow_source_control_pane_width_by_far.rs";
    let resources = vec![
        json!([1, { "scheme": "file", "path": short_path }, [null, null], "Untracked", false, false, "", null, null, null]),
        json!([2, { "scheme": "file", "path": long_path }, [null, null], "Untracked", false, false, "", null, null, null]),
    ];
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/repo"), window, cx));
        drop(workbench.handle_scm_request("$registerGroups", &[json!(0), json!([[1, "workingTree", "Changes", {}, false]]), json!([[1, [[0, 0, resources]]]])], window, cx));
        let untracked = crate::decorations::DecorationData::from_reply(&json!([false, "Untracked", "U", { "id": "gitDecoration.untrackedResourceForeground" }]));
        {
            let mut decorations = workbench.decorations.borrow_mut();
            decorations.set(7, &crate::uri::fs_path("file", "", short_path), untracked.clone());
            decorations.set(7, &crate::uri::fs_path("file", "", long_path), untracked);
        }
        drop(workbench.execute_command("workbench.view.scm", Vec::new(), window, cx));
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));

    let list = cx.debug_bounds("scm-list").expect("the SCM list is drawn");
    let short_badge = cx.debug_bounds("scm-resource-badge-0-1-1").expect("short filename row draws its U badge");
    let long_badge = cx.debug_bounds("scm-resource-badge-0-1-2").expect("long filename row draws its U badge");
    assert!(short_badge.right() <= list.right(), "short row badge stays inside pane: badge={short_badge:?} list={list:?}");
    assert!(long_badge.right() <= list.right(), "long row badge stays inside pane: badge={long_badge:?} list={list:?}");
    assert_eq!(short_badge.origin.x, long_badge.origin.x, "both status badges share the same right-aligned x coordinate");
}

/// Issue #1259: stopping the extension host resets per-session SCM focus, selection and input state so
/// repositories re-registering from handle 0 become visible and send `ExtHostSCM.$setSelectedSourceControl`.
#[gpui::test]
fn extension_host_restart_resets_scm_selection_and_focus_for_reregistered_repositories(cx: &mut TestAppContext) {
    let (workbench, receiver, cx) = workbench_in("scm-restart-reset", cx);
    let shown = |workbench: &Workbench| workbench.visible_scm_providers().iter().map(|provider| provider.handle).collect::<Vec<_>>();
    workbench.update_in(cx, |workbench, window, cx| {
        let stored = json!({ "all": ["git:Git:file:///w/alpha", "git:Git:file:///w/beta"], "visible": [0] });
        workbench.workspace_storage.lock().unwrap().set("scm:view:visibleRepositories", stored.to_string());
        workbench.restore_scm_view_state();
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/alpha"), window, cx));
        drop(workbench.handle_scm_request("$registerSourceControl", &register(1, "/w/beta"), window, cx));
        assert!(workbench.scm.did_select_repository);
        assert_eq!(workbench.scm.focused, Some(0));
        assert_eq!(shown(workbench), [0]);
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(5));
    assert_eq!(selections(&receiver), [json!(0)]);

    // Restart with the previously hidden repository registering first at handle 0: `did_select_repository` and
    // `focused` were reset, so `visible_scm_providers()` cannot stay empty and handle 0 notifies the restarted host.
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.scm_extension_host_stopping();
        workbench.scm.model = Default::default();
        assert!(!workbench.scm.did_select_repository);
        assert_eq!(workbench.scm.focused, None);
        assert_eq!(workbench.scm.active, None);
        assert_eq!(workbench.scm.shown_input, None);
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/beta"), window, cx));
        assert_eq!(shown(workbench), [0]);
        assert_eq!(workbench.scm.focused, Some(0));
    });
    assert_eq!(selections(&receiver), [json!(0)]);
}

/// Issue #571: the Repositories pane virtualizes rows outside the viewport and keeps exact scroll height with
/// spacers so 100+ repositories do not build every row on every frame.
#[gpui::test]
fn scm_repositories_pane_virtualizes_offscreen_rows(cx: &mut TestAppContext) {
    use crate::workbench::list_scroll::ListId;

    let (workbench, _receiver, cx) = workbench_in("scm-repositories-virtualized", cx);
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    workbench.update_in(cx, |workbench, window, cx| {
        for repo in 0..60u64 {
            let root = format!("/w/nested/repo-{repo:02}");
            drop(workbench.handle_scm_request("$registerSourceControl", &register(repo, &root), window, cx));
        }
        drop(workbench.execute_command("workbench.view.scm", Vec::new(), window, cx));
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
        drop(workbench.execute_command("workbench.scm.repositories.focus", Vec::new(), window, cx));
    });
    let draw = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
    };
    draw(cx);
    assert!(cx.debug_bounds("scm-repositories-row-0").is_some(), "top repository row is drawn");
    assert!(cx.debug_bounds("scm-repositories-row-59").is_none(), "offscreen bottom repository row is virtualized");

    workbench.update(cx, |workbench, cx| workbench.set_list_scroll(ListId::Scrollable("scm-repositories"), gpui::point(0., 1e6), cx));
    draw(cx);
    let list = workbench.read_with(cx, |workbench, _| workbench.scrollable_handle("scm-repositories").bounds());
    let last = cx.debug_bounds("scm-repositories-row-59").expect("bottom repository row is drawn after scrolling");
    assert_eq!(last.bottom(), list.bottom(), "virtualized spacers preserve exact scroll height");
    assert!(cx.debug_bounds("scm-repositories-row-0").is_none(), "offscreen top repository row is virtualized after scrolling");
}

/// scmViewPane.ts `shouldAlignSCMTreeIconsAndTwisties` and abstractTree.ts `indentSize`:
/// in tree mode with folder icons, file rows keep their 16px twistie space so sibling folder and file icons align
/// and child file icons indent by `workbench.tree.indent` past their parent's icon instead of colliding with indent
/// guides; with a theme without folder icons (Seti), file icons align with folder twisties.
#[gpui::test]
fn scm_tree_indentation_aligns_folder_and_file_icons_and_respects_tree_indent(cx: &mut TestAppContext) {
    let (workbench, _receiver, cx) = workbench_in("scm-tree-indentation", cx);
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let modern = exthost::scan::scan_extension(&app_root.join("extensions/theme-modern-icons"), true).unwrap();
    let seti = exthost::scan::scan_extension(&app_root.join("extensions/theme-seti"), true).unwrap();
    let modern_icons = crate::file_icons::FileIconTheme::load(&[modern], "vscode-modern-icons").unwrap();
    let seti_icons = crate::file_icons::FileIconTheme::load(&[seti], "vs-seti").unwrap();

    let resources = vec![
        json!([1, { "scheme": "file", "path": "/w/repo/src/nested/child.ts" }, [null, null], "Modified", false, false, "", null, null, null]),
        json!([2, { "scheme": "file", "path": "/w/repo/src/sibling.ts" }, [null, null], "Modified", false, false, "", null, null, null]),
    ];
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.file_icons = Some(modern_icons);
        drop(workbench.handle_scm_request("$registerSourceControl", &register(0, "/w/repo"), window, cx));
        drop(workbench.handle_scm_request("$registerSourceControl", &register(1, "/w/other"), window, cx));
        drop(workbench.handle_scm_request("$registerGroups", &[json!(0), json!([[1, "workingTree", "Changes", {}, false]]), json!([[1, [[0, 0, resources]]]])], window, cx));
        drop(workbench.execute_command("workbench.scm.action.setTreeViewMode", Vec::new(), window, cx));
        drop(workbench.execute_command("workbench.view.scm", Vec::new(), window, cx));
    });
    let draw = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
    };
    draw(cx);

    let nested_folder = if cfg!(windows) { "scm-folder-0-1-src\\nested-icon" } else { "scm-folder-0-1-src/nested-icon" };
    let nested_folder_icon = cx.debug_bounds(nested_folder).expect("folder icon drawn");
    let sibling_file_icon = cx.debug_bounds("scm-resource-icon-0-1-2").expect("sibling file icon drawn");
    let child_file_icon = cx.debug_bounds("scm-resource-icon-0-1-1").expect("child file icon drawn");
    assert_eq!(sibling_file_icon.origin.x, nested_folder_icon.origin.x, "sibling file and folder icons align when theme has folder icons");
    assert_eq!(child_file_icon.origin.x - nested_folder_icon.origin.x, gpui::px(8.), "child file icon indents one tree level past its parent folder icon");

    // Changing `workbench.tree.indent` moves both folder and child file icons by the new step.
    workbench.update(cx, |workbench, cx| {
        workbench.settings.lock().unwrap().update_value_derived("workbench.tree.indent", Some(&json!(16))).unwrap();
        cx.notify();
    });
    draw(cx);
    let nested_16 = cx.debug_bounds(nested_folder).unwrap();
    let child_16 = cx.debug_bounds("scm-resource-icon-0-1-1").unwrap();
    assert_eq!(child_16.origin.x - nested_16.origin.x, gpui::px(16.), "tree indentation follows workbench.tree.indent");

    // A theme without folder icons (Seti) aligns file icons with folder twisties (`align-icons-and-twisties`).
    workbench.update(cx, |workbench, cx| {
        workbench.settings.lock().unwrap().update_value_derived("workbench.tree.indent", Some(&json!(8))).unwrap();
        workbench.file_icons = Some(seti_icons);
        cx.notify();
    });
    draw(cx);
    let seti_sibling_icon = cx.debug_bounds("scm-resource-icon-0-1-2").unwrap();
    let seti_child_icon = cx.debug_bounds("scm-resource-icon-0-1-1").unwrap();
    assert_eq!(seti_child_icon.origin.x - seti_sibling_icon.origin.x, gpui::px(8.));
    assert!(seti_sibling_icon.origin.x < sibling_file_icon.origin.x, "Seti aligns file icon into the twistie column");
}
