use super::*;

/// An element of undoRedoService.test.ts: `split` gives its parts, running it logs `"{verb} {name}"`.
#[derive(Clone, Debug, PartialEq)]
struct TestElement {
    name: &'static str,
    parts: Vec<(&'static str, &'static str)>,
}

impl Split for TestElement {
    fn split(&self) -> Vec<((String, String), Self)> {
        self.parts.iter().map(|(resource, name)| ((resource.to_string(), resource.to_string()), element(name))).collect()
    }
}

fn element(name: &'static str) -> TestElement {
    TestElement { name, parts: Vec::new() }
}

fn resources(names: &[&str]) -> Vec<(String, String)> {
    names.iter().map(|name| (name.to_string(), name.to_string())).collect()
}

/// The dialogs' answers: `confirm` for "Would you like to undo", `workspace` for the button of "across all files".
struct Answers {
    confirm: bool,
    workspace: usize,
}

const YES_ALL: Answers = Answers { confirm: true, workspace: 0 };

/// Runs the steps the service asks for until it is done, as the workbench does, and logs each element run.
fn drive(service: &mut UndoRedoService<TestElement>, mut next: Next<TestElement>, answers: &Answers) -> Vec<String> {
    let mut log = Vec::new();
    loop {
        next = match next {
            Next::Done => return log,
            Next::Confirm(prompt) => {
                log.push(format!("confirm {}", prompt.label));
                if !answers.confirm {
                    return log;
                }
                service.confirm_undo(prompt)
            }
            Next::Prepare(preparing) => {
                log.push(format!("prepare {}", preparing.missing.len()));
                service.prepared(preparing)
            }
            Next::ConfirmWorkspace(prompt) => {
                log.push(format!("confirm {} in {} files", prompt.label, prompt.files));
                match answers.workspace {
                    0 => service.undo_in_all_files(prompt),
                    1 => service.undo_this_file(prompt),
                    _ => return log,
                }
            }
            Next::Run(running) => {
                log.push(format!("{} {}", verb(running.direction), running.work.name));
                service.finish(running)
            }
        };
    }
}

fn undo(service: &mut UndoRedoService<TestElement>, key: &str) -> Vec<String> {
    let next = service.undo(key);
    drive(service, next, &YES_ALL)
}

fn redo(service: &mut UndoRedoService<TestElement>, key: &str) -> Vec<String> {
    let next = service.redo(key);
    drive(service, next, &YES_ALL)
}

fn last(service: &UndoRedoService<TestElement>, key: &str) -> Option<&'static str> {
    service.last_element(key).map(|element| element.name)
}

#[test]
fn simple_single_resource_elements() {
    let mut service = UndoRedoService::default();
    let state = |service: &UndoRedoService<TestElement>| (service.can_undo("test.txt"), service.can_redo("test.txt"), service.has_elements("test.txt"), last(service, "test.txt"));
    assert_eq!(state(&service), (false, false, false, None));

    service.push("typing 1".into(), resources(&["test.txt"]), 0, 0, false, element("1"));
    assert_eq!(state(&service), (true, false, true, Some("1")));
    assert_eq!(undo(&mut service, "test.txt"), ["undo 1"]);
    assert_eq!(state(&service), (false, true, true, None));
    assert_eq!(redo(&mut service, "test.txt"), ["redo 1"]);
    assert_eq!(state(&service), (true, false, true, Some("1")));

    service.push("typing 2".into(), resources(&["test.txt"]), 0, 0, false, element("2"));
    assert_eq!(state(&service), (true, false, true, Some("2")));
    assert_eq!(undo(&mut service, "test.txt"), ["undo 2"]);
    assert_eq!(state(&service), (true, true, true, None));

    service.push("typing 2".into(), resources(&["test.txt"]), 0, 0, false, element("3"));
    assert_eq!(state(&service), (true, false, true, Some("3")), "a push drops the future");
    assert_eq!(undo(&mut service, "test.txt"), ["undo 3"]);
    assert_eq!(state(&service), (true, true, true, None));
}

#[test]
fn multi_resource_elements() {
    let mut service = UndoRedoService::default();
    let split = TestElement { name: "1", parts: vec![("test1.txt", "1.1"), ("test2.txt", "1.2")] };
    service.push("typing 1".into(), resources(&["test1.txt", "test2.txt"]), 0, 0, false, split);
    let state = |service: &UndoRedoService<TestElement>, key| (service.can_undo(key), service.can_redo(key), service.has_elements(key), last(service, key));
    for key in ["test1.txt", "test2.txt"] {
        assert_eq!(state(&service, key), (true, false, true, Some("1")));
    }

    assert_eq!(undo(&mut service, "test1.txt"), ["confirm typing 1 in 2 files", "undo 1"]);
    for key in ["test1.txt", "test2.txt"] {
        assert_eq!(state(&service, key), (false, true, true, None));
    }
    assert_eq!(redo(&mut service, "test2.txt"), ["redo 1"], "redo does not ask and does not split");
    for key in ["test1.txt", "test2.txt"] {
        assert_eq!(state(&service, key), (true, false, true, Some("1")));
    }
}

/// `UndoRedoGroup.None uses id 0`: elements pushed without a group do not run together.
#[test]
fn group_zero_is_no_group() {
    let mut service = UndoRedoService::default();
    service.push("a".into(), resources(&["a"]), 0, 0, false, element("a"));
    service.push("b".into(), resources(&["b"]), 0, 0, false, element("b"));
    assert!(service.closest_in_group(0, Direction::Undo).is_none());
    assert_eq!(undo(&mut service, "b"), ["undo b"]);
    assert!(service.can_undo("a"));
}

#[test]
fn restore_snapshot_preserves_elements_that_match_the_snapshot() {
    let mut service = UndoRedoService::default();
    for name in ["1", "2", "3"] {
        service.push(format!("typing {name}"), resources(&["test.txt"]), 0, 0, false, element(name));
    }
    let snapshot = service.create_snapshot("test.txt");
    for name in ["4", "5"] {
        service.push(format!("typing {name}"), resources(&["test.txt"]), 0, 0, false, element(name));
    }
    assert_eq!(service.elements("test.txt").0.len(), 5);

    service.restore_snapshot(&snapshot);
    let (past, future) = service.elements("test.txt");
    assert_eq!(past.iter().map(|element| element.name).collect::<Vec<_>>(), ["1", "2", "3"]);
    assert!(future.is_empty());
}

#[test]
fn restoring_a_snapshot_that_matches_nothing_drops_the_stack() {
    let mut service = UndoRedoService::default();
    let snapshot = service.create_snapshot("test.txt");
    service.push("typing".into(), resources(&["test.txt"]), 0, 0, false, element("1"));
    service.restore_snapshot(&snapshot);
    assert!(!service.has_elements("test.txt"));
}

/// `_undo` and `_continueUndoInGroup`: undo in any resource starts at the group's element pushed last and runs the
/// rest of the group; redo starts at the one pushed first.
#[test]
fn a_group_undoes_last_first_and_redoes_first_first() {
    let mut service = UndoRedoService::default();
    service.push("create a".into(), resources(&["a"]), 7, 0, false, element("a"));
    service.push("edit b".into(), resources(&["b"]), 7, 0, false, element("b"));
    service.push("edit c".into(), resources(&["c"]), 8, 0, false, element("c"));
    assert_eq!(undo(&mut service, "a"), ["undo b", "undo a"]);
    assert!(service.can_undo("c"), "another group stays");
    assert_eq!(redo(&mut service, "b"), ["redo a", "redo b"]);
}

/// `_isPartOfUndoGroup`: a workspace element with others of its group ready runs without the split prompt.
#[test]
fn a_splittable_element_in_a_group_does_not_ask() {
    let mut service = UndoRedoService::default();
    service.push("create".into(), resources(&["c"]), 7, 0, false, element("create"));
    let split = TestElement { name: "edit", parts: vec![("a", "edit a"), ("b", "edit b")] };
    service.push("edit".into(), resources(&["a", "b"]), 7, 0, false, split);
    assert_eq!(undo(&mut service, "a"), ["undo edit", "undo create"]);
}

/// `_confirmAndContinueUndo`: an element of another source, or one pushed with `confirmBeforeUndo`, asks first;
/// No leaves it on the stack.
#[test]
fn another_source_or_confirm_before_undo_asks_first() {
    let mut service = UndoRedoService::default();
    service.push("create a".into(), resources(&["a"]), 0, 1, false, element("a"));
    let next = service.undo("a");
    assert_eq!(drive(&mut service, next, &Answers { confirm: false, workspace: 0 }), ["confirm create a"]);
    assert!(service.can_undo("a"));
    let next = service.undo_source(1);
    assert_eq!(drive(&mut service, next, &YES_ALL), ["undo a"], "its own source does not ask");

    service.push("delete b".into(), resources(&["b"]), 0, 1, true, element("b"));
    let next = service.undo_source(1);
    assert_eq!(drive(&mut service, next, &YES_ALL), ["confirm delete b", "undo b"]);
}

/// `_findClosestUndoElementWithSource` takes the source's element pushed last, `_findClosestRedoElementWithSource`
/// the one pushed first.
#[test]
fn a_source_undoes_its_last_element_and_redoes_its_first() {
    let mut service = UndoRedoService::default();
    service.push("a".into(), resources(&["a"]), 0, 1, false, element("a"));
    service.push("b".into(), resources(&["b"]), 0, 1, false, element("b"));
    service.push("c".into(), resources(&["c"]), 0, 2, false, element("c"));
    assert!(service.can_undo_source(1) && !service.can_redo_source(1));
    for expected in ["undo b", "undo a"] {
        let next = service.undo_source(1);
        assert_eq!(drive(&mut service, next, &YES_ALL), [expected]);
    }
    let next = service.redo_source(1);
    assert_eq!(drive(&mut service, next, &YES_ALL), ["redo a"]);
    assert!(service.can_undo("c"), "another source stays");
}

/// "Undo this File": the element splits, only this resource's part runs, the other part stays on its stack.
#[test]
fn undo_this_file_splits_the_element() {
    let mut service = UndoRedoService::default();
    let split = TestElement { name: "edit", parts: vec![("a", "edit a"), ("b", "edit b")] };
    service.push("edit".into(), resources(&["a", "b"]), 0, 0, false, split);
    let next = service.undo("a");
    assert_eq!(drive(&mut service, next, &Answers { confirm: true, workspace: 1 }), ["confirm edit in 2 files", "undo edit a"]);
    assert_eq!((service.can_undo("a"), last(&service, "b")), (false, Some("edit b")));
    assert_eq!(undo(&mut service, "b"), ["undo edit b"]);
}

/// `_tryToSplitAndUndo`: a later change to one resource splits the element with a warning, and this resource's
/// part runs; an element that cannot split flushes every stack it is on.
#[test]
fn a_later_change_splits_the_element_or_flushes_its_stacks() {
    let mut service = UndoRedoService::default();
    let split = TestElement { name: "edit", parts: vec![("a", "edit a"), ("b", "edit b")] };
    service.push("edit".into(), resources(&["a", "b"]), 0, 0, false, split);
    service.push("typing".into(), resources(&["b"]), 0, 0, false, element("typing"));
    assert_eq!(undo(&mut service, "a"), ["undo edit a"]);
    assert_eq!(std::mem::take(&mut service.warnings), ["Could not undo 'edit' across all files because changes were made to b"]);
    assert_eq!(undo(&mut service, "b"), ["undo typing"]);
    assert_eq!(undo(&mut service, "b"), ["undo edit b"]);

    let mut service = UndoRedoService::default();
    service.push("rename a to b".into(), resources(&["b", "a"]), 0, 0, false, element("rename"));
    service.push("create b/c".into(), resources(&["b"]), 0, 0, false, element("create"));
    assert!(undo(&mut service, "a").is_empty());
    assert_eq!(service.warnings, ["Could not undo 'rename a to b' across all files because changes were made to b"]);
    assert!(!service.has_elements("a") && !service.has_elements("b"), "the flushed stacks drop every element on them");
}

/// `pushElement` drops a resource's future (`NoParallelUniverses`) and `removeElements` its whole stack
/// (`ExternalRemoval`): a workspace element still on another stack cannot redo there.
#[test]
fn a_dropped_resource_stops_the_workspace_element() {
    let mut service = UndoRedoService::default();
    service.push("delete".into(), resources(&["a", "b", "c"]), 0, 0, false, element("delete"));
    assert_eq!(undo(&mut service, "a"), ["undo delete"]);
    service.push("create a".into(), resources(&["a"]), 0, 0, false, element("create"));
    service.remove_elements("b");
    assert!(redo(&mut service, "c").is_empty());
    assert_eq!(
        service.warnings,
        ["Could not redo 'delete' across all files. The following files have been closed and modified on disk: b.\nThe following files have been modified in an incompatible way: a."]
    );
    assert!(!service.has_elements("c"));
}

/// `setElementsValidFlag`: an invalid resource element flushes its stack on undo; an invalidated resource of a
/// workspace element stops it after the prepare check.
#[test]
fn an_invalid_element_flushes_its_stack() {
    let mut service = UndoRedoService::default();
    service.push("1".into(), resources(&["a"]), 0, 0, false, element("1"));
    service.push("2".into(), resources(&["a"]), 0, 0, false, element("2"));
    service.set_elements_valid_flag("a", false, |element| element.name == "2");
    assert!(undo(&mut service, "a").is_empty());
    assert!(!service.can_undo("a"));

    service.push("edit".into(), resources(&["a", "b"]), 7, 0, false, element("edit"));
    service.push("typing".into(), resources(&["c"]), 7, 0, false, element("typing"));
    service.set_elements_valid_flag("b", false, |_| true);
    service.set_elements_valid_flag("b", true, |_| true);
    assert_eq!(undo(&mut service, "a"), ["undo typing", "undo edit"], "valid again");
    service.push("edit".into(), resources(&["a", "b"]), 0, 0, false, element("edit"));
    service.set_elements_valid_flag("b", false, |_| true);
    assert_eq!(undo(&mut service, "a"), ["prepare 1"], "b's model could not load again");
    assert_eq!(std::mem::take(&mut service.warnings), ["Could not undo 'edit' across all files. The following files have been closed and modified on disk: b."]);
}

/// The locks of `_safeInvokeWithLocks`: while an element runs, its resources' stacks refuse another undo.
#[test]
fn a_running_element_locks_its_stacks() {
    let mut service = UndoRedoService::default();
    service.push("1".into(), resources(&["a"]), 0, 0, false, element("1"));
    service.push("2".into(), resources(&["a"]), 0, 0, false, element("2"));
    let Next::Run(running) = service.undo("a") else { panic!("runs") };
    assert!(matches!(service.undo("a"), Next::Done));
    assert_eq!(std::mem::take(&mut service.warnings), ["Could not undo '1' because there is already an undo or redo operation running."]);
    assert!(service.last_element("a").is_none() && service.can_redo("a"), "moved before it runs");
    assert!(matches!(service.finish(running), Next::Done));
    assert_eq!(undo(&mut service, "a"), ["undo 1"]);
}

/// `_checkWorkspaceRedo` on a locked stack: a redo reaching a workspace element whose undo still runs splits it, as
/// upstream's element keeps its `split` while it runs; each part redoes on its own once the undo finished.
#[test]
fn a_redo_splits_a_running_workspace_element() {
    let mut service = UndoRedoService::default();
    let split = TestElement { name: "edit", parts: vec![("a", "edit a"), ("b", "edit b")] };
    service.push("edit".into(), resources(&["a", "b"]), 0, 0, false, split);
    let Next::ConfirmWorkspace(prompt) = service.undo("a") else { panic!("asks") };
    let Next::Run(running) = service.undo_in_all_files(prompt) else { panic!("runs") };
    assert!(matches!(service.redo("b"), Next::Done));
    assert_eq!(
        std::mem::take(&mut service.warnings),
        ["Could not redo 'edit' across all files because there is already an undo or redo operation running on a, b", "Could not redo 'edit' because there is already an undo or redo operation running."]
    );
    assert!(matches!(service.finish(running), Next::Done));
    assert_eq!(redo(&mut service, "b"), ["redo edit b"]);
    assert_eq!(redo(&mut service, "a"), ["redo edit a"]);
}

/// `_onError`: an element that failed drops the stacks of all its resources.
#[test]
fn a_failed_element_drops_its_stacks() {
    let mut service = UndoRedoService::default();
    service.push("paste".into(), resources(&["a", "b"]), 0, 0, false, element("paste"));
    let Next::Run(running) = service.undo("b") else { panic!("runs") };
    service.fail(running);
    assert!(!service.has_elements("a") && !service.has_elements("b"));
    assert!(service.elements.is_empty());
}

#[test]
fn localized_undo_warning_preserves_file_names_and_operation_labels() {
    let _pack = crate::nls::test_pack::set(serde_json::json!({ "vs/platform/undoRedo/common/undoRedoService": {
        "cannotWorkspaceUndoDueToChanges": "Zmieniono {1}. Nie można cofnąć operacji {0}.",
        "externalRemoval": "Zamknięto {0}.",
    }}));
    let mut service = UndoRedoService::default();
    service.push("edit {1}".into(), resources(&["a", "b{0}"]), 0, 0, false, element("edit"));
    service.push("typing".into(), resources(&["b{0}"]), 0, 0, false, element("typing"));
    let _ = undo(&mut service, "a");
    assert_eq!(service.warnings, ["Zmieniono b{0}. Nie można cofnąć operacji edit {1}."]);
    assert_eq!(removed_message(&[("a".into(), "x{0}".into(), RemovedResourceReason::ExternalRemoval)]), "Zamknięto x{0}.");
}
