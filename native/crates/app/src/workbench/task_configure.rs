//! abstractTaskService.ts: `_trust`, Configure Task (`_runConfigureTasks`), Configure Default Build and Test Task, and
//! `customize`, which writes a task's customization into the folder's tasks.json.

use std::path::{Path, PathBuf};

use config::service::Target;
use futures::channel::oneshot;
use gpui::{Context, Window};
use serde_json::{Map, Value, json};

use super::Workbench;
use super::task_quick_pick::{PickAction, TaskPick, TaskPicker, push_entry};
use crate::commands::Outcome;
use crate::editor::{Position, Selection, VerticalReveal};
use crate::main_thread_quick_open::Owner;
use crate::notifications::{Notification, Severity};
use crate::quick_input::{Entry, Item, Kind, QuickInput};
use crate::tasks::configuration::{CUSTOMIZED_TASK_TYPE, Task};
use crate::workbench::editor_options::{INSERT_SPACES, TAB_SIZE};

impl Workbench {
    /// `_trust`: in an untrusted workspace the workspace trust request comes first; `run` only once trusted.
    pub(super) fn with_task_trust(&mut self, window: &mut Window, cx: &mut Context<Self>, run: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) -> Outcome + 'static) -> Outcome {
        if self.workspace_trust.is_trusted() {
            return run(self, window, cx);
        }
        let answer = match self.request_workspace_trust(&json!({ "message": crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/abstractTaskService#TaskService.requestTrust"), "Listing and running tasks requires that some of the files in this workspace be executed as code.") }), window, cx) {
            Outcome::Ready(Ok(Value::Bool(true))) => return run(self, window, cx),
            Outcome::Ready(_) => return Outcome::done(),
            Outcome::Pending(answer) => answer,
        };
        let (reply, receiver) = oneshot::channel();
        cx.spawn_in(window, async move |workbench, cx| {
            if !matches!(answer.await, Ok(Ok(Value::Bool(true)))) {
                let _ = reply.send(Ok(Value::Null));
                return;
            }
            let outcome = workbench.update_in(cx, |workbench, window, cx| run(workbench, window, cx));
            let result = match outcome {
                Ok(Outcome::Ready(result)) => result,
                Ok(Outcome::Pending(pending)) => pending.await.unwrap_or(Ok(Value::Null)),
                Err(_) => Ok(Value::Null),
            };
            let _ = reply.send(result);
        })
        .detach();
        Outcome::Pending(receiver)
    }

    /// `_runConfigureTasks`: every task by label, then Create or Open tasks.json when no task is configured, then
    /// the detection entries of grunt, gulp and jake.
    pub(super) fn run_configure_tasks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fetched = self.fetch_tasks(None, cx);
        cx.spawn_in(window, async move |workbench, cx| {
            let mut tasks = fetched.await.unwrap_or_default();
            tasks.sort_by(|a, b| crate::command_palette::locale_compare(&a.label, &b.label));
            let _ = workbench.update_in(cx, |workbench, window, cx| workbench.show_configure_tasks(tasks, window, cx));
        })
        .detach();
    }

    pub(super) fn show_configure_tasks(&mut self, tasks: Vec<Task>, window: &mut Window, cx: &mut Context<Self>) {
        let mut entries = Vec::new();
        let mut picks = Vec::new();
        let configured = tasks.iter().filter(|task| !is_contributed(task)).count();
        let user = tasks.iter().filter(|task| task.is_user()).count();
        for task in tasks {
            let mut item = self.task_item(&task);
            item.buttons.clear();
            push_entry(&mut entries, &mut picks, item, TaskPick::Task(task));
        }
        let needs_create_or_open = configured == 0;
        // With only user tasks configured, the template entry shows too; without a folder it opens the user tasks.
        if needs_create_or_open || user == configured {
            let folder = self.workspace().and_then(|workspace| workspace.folders.first()).and_then(|folder| folder.local_path()).map(Path::to_path_buf);
            let exists = folder.as_ref().is_some_and(|folder| folder.join(".vscode/tasks.json").exists());
            let label = if exists { crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/abstractTaskService#TaskService.openJsonFile"), "Open tasks.json file") } else { crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/abstractTaskService#TaskService.createJsonFile"), "Create tasks.json file from template") };
            if !entries.is_empty() {
                entries.push(Entry::Separator(None));
            }
            let pick = match folder {
                Some(folder) => TaskPick::OpenConfig(folder),
                None => TaskPick::OpenUserTasks,
            };
            push_entry(&mut entries, &mut picks, Item { label: label.into(), ..Item::default() }, pick);
        }
        // `QUICKOPEN_SKIP_CONFIG`: a single task is configured without the picker.
        if picks.len() == 1 && !needs_create_or_open && self.setting("task.quickOpen.skip") == true {
            let TaskPick::Task(task) = picks.remove(0) else { return };
            return self.configure_task(task, window, cx);
        }
        for task_type in ["grunt", "gulp", "jake"] {
            if self.setting(&format!("{task_type}.autoDetect")) == "off" {
                let mut name = task_type.to_owned();
                name[..1].make_ascii_uppercase();
                let label = format!("$(gear) {}", crate::nls::localize_args("vs/workbench/contrib/tasks/browser/taskQuickPick#TaskQuickPick.changeSettingsOptions", "{0} task detection is turned off. Enable {1} task detection...", &[&name, task_type]));
                push_entry(&mut entries, &mut picks, Item { label, always_show: true, ..Item::default() }, TaskPick::EnableDetection(task_type.into()));
            }
        }
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.placeholder = Some(crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/abstractTaskService#TaskService.pickTask"), "Select a task to configure").into_owned());
        input.match_on_description = true;
        input.set_items(entries);
        let id = self.quick_inputs.add(input, Owner::Tasks(TaskPicker { picks, action: PickAction::Configure, pins: None }));
        self.show_quick_input(id, window, cx);
        self.flush_quick_input_events(window, cx);
    }

    /// `_configureTask`: a contributed task is customized, a tasks.json task opened at its entry.
    pub(super) fn configure_task(&mut self, task: Task, window: &mut Window, cx: &mut Context<Self>) {
        if is_contributed(&task) {
            self.customize_task(&task, Map::new(), true, window, cx);
        } else if !task.configures {
            self.open_task_entry(&task, window, cx);
        }
    }

    /// `_runConfigureDefaultBuildTask` and `_runConfigureDefaultTestTask`: the current default first, marked; the
    /// picked task becomes the group's default and the old one stays in the group.
    pub(super) fn configure_default_task(&mut self, group: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let fetched = self.fetch_tasks(None, cx);
        cx.spawn_in(window, async move |workbench, cx| {
            let tasks = fetched.await.unwrap_or_default();
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                if tasks.is_empty() {
                    return workbench.run_configure_tasks(window, cx);
                }
                workbench.show_default_task_picker(group, tasks, window, cx);
            });
        })
        .detach();
    }

    fn show_default_task_picker(&mut self, group: &'static str, mut tasks: Vec<Task>, window: &mut Window, cx: &mut Context<Self>) {
        let selected = default_task(&tasks, group);
        let mut entries = Vec::new();
        let mut picks = Vec::new();
        if let Some(selected) = &selected {
            let label = match group {
                "build" => crate::nls::localize_args("vs/workbench/contrib/tasks/browser/abstractTaskService#TaskService.defaultBuildTaskExists", "{0} is already marked as the default build task", &[&selected.label]),
                _ => crate::nls::localize_args("vs/workbench/contrib/tasks/browser/abstractTaskService#TaskService.defaultTestTaskExists", "{0} is already marked as the default test task.", &[&selected.label]),
            };
            let item = Item { label, ..self.task_item(selected) };
            push_entry(&mut entries, &mut picks, Item { buttons: Vec::new(), ..item }, TaskPick::Task(selected.clone()));
        }
        // The test picker goes through `_showQuickPick`, which sorts; the build picker keeps the fetch order.
        if group == "test" {
            tasks.sort_by(|a, b| crate::command_palette::locale_compare(&a.label, &b.label));
        }
        for task in tasks.into_iter().filter(|task| Some(&task.id) != selected.as_ref().map(|selected| &selected.id)) {
            let mut item = self.task_item(&task);
            item.buttons.clear();
            push_entry(&mut entries, &mut picks, item, TaskPick::Task(task));
        }
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.placeholder = Some(match group {
            "build" => crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/abstractTaskService#TaskService.pickDefaultBuildTask"), "Select the task to be used as the default build task").into_owned(),
            _ => crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/abstractTaskService#TaskService.pickDefaultTestTask"), "Select the task to be used as the default test task").into_owned(),
        });
        input.match_on_description = true;
        input.set_items(entries);
        let id = self.quick_inputs.add(input, Owner::Tasks(TaskPicker { picks, action: PickAction::ConfigureDefault(group), pins: None }));
        self.show_quick_input(id, window, cx);
        self.flush_quick_input_events(window, cx);
    }

    /// The picked default: `customize(task, { group: { kind, isDefault: true } }, true)`, then the old default
    /// back to `group: kind`.
    pub(super) fn set_default_task(&mut self, group: &'static str, task: Task, all: Vec<Task>, window: &mut Window, cx: &mut Context<Self>) {
        let selected = default_task(&all, group);
        let was_selected = selected.as_ref().is_some_and(|selected| selected.id == task.id);
        if was_selected && !is_contributed(&task) {
            self.open_task_entry(&task, window, cx);
        }
        self.customize_task(&task, Map::from_iter([("group".into(), json!({ "kind": group, "isDefault": true }))]), true, window, cx);
        if let Some(selected) = selected.filter(|_| !was_selected) {
            // The first write changed tasks.json: the old default is read again from it.
            let fresh = self.configured_tasks().into_iter().find(|candidate| candidate.label == selected.label).unwrap_or(selected);
            self.customize_task(&fresh, Map::from_iter([("group".into(), json!(group))]), false, window, cx);
        }
    }

    /// `customize`: the task's tasks.json entry (a new one for a contributed task) with `properties` set, written
    /// back as `tasks.tasks`, or a new tasks.json holding only it.
    pub(super) fn customize_task(&mut self, task: &Task, properties: Map<String, Value>, open_config: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.task_file(task) else { return };
        if file.has_parse_errors {
            self.notify(Notification::new(Severity::Warning, crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/abstractTaskService#customizeParseErrors"), "The current task configuration has errors. Please fix the errors first before customizing a task.")));
            return;
        }
        let (index, mut to_customize) = customizable_task(task, file.config.as_ref());
        to_customize.extend(properties);
        let to_customize = Value::Object(to_customize);
        match file.config {
            None => {
                let content = new_tasks_json(&to_customize, self.setting(INSERT_SPACES.key) == true, self.setting(TAB_SIZE.key).as_u64().unwrap_or(4) as usize);
                let parent = file.path.parent().expect("tasks.json is in a folder");
                if let Err(error) = std::fs::create_dir_all(parent).and_then(|()| std::fs::write(&file.path, content)) {
                    return self.notify_error(crate::nls::localize_args("vs/platform/files/common/fileService#err.write", "Unable to write file '{0}' ({1})", &[&file.path.to_string_lossy(), &error.to_string()]));
                }
                self.reload_task_settings();
            }
            Some(file_config) => {
                let mut tasks = file_config["tasks"].as_array().cloned().unwrap_or_default();
                match index {
                    Some(index) => tasks[index] = to_customize.clone(),
                    None => tasks.push(to_customize.clone()),
                }
                let mut settings = self.settings.lock().unwrap();
                let change = settings.update_value("tasks.tasks", Some(&Value::Array(tasks)), file.target, file.resource.as_deref(), &[]);
                match change {
                    Ok(change) if !change.is_empty() => self.host.send_configuration_change(&settings, &change),
                    Ok(_) => {}
                    Err(error) => {
                        drop(settings);
                        return self.notify_error(error);
                    }
                }
            }
        }
        if open_config {
            self.open_tasks_json_at(file.path, &to_customize, window, cx);
        }
    }

    /// `openConfig`: the task's tasks.json at the task's entry.
    pub(super) fn open_task_entry(&mut self, task: &Task, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.task_file(task) else { return };
        let (Some(index), _) = customizable_task(task, file.config.as_ref()) else { return };
        let element = file.config.expect("an index comes from the file")["tasks"][index].clone();
        self.open_tasks_json_at(file.path, &element, window, cx);
    }

    /// `_getResourceForTask` and the `tasks` configuration of that file: the profile's tasks.json for a user task
    /// (written in ConfigurationTarget.USER), else the folder's.
    fn task_file(&self, task: &Task) -> Option<TasksFile> {
        let settings = self.settings.lock().unwrap();
        if task.is_user() {
            let path = settings.user_files().tasks.clone();
            let config = settings.configuration.inspect("tasks", &Default::default()).user_local.value;
            return Some(TasksFile { has_parse_errors: has_parse_errors(&path), path, config, target: Target::User, resource: None });
        }
        let folder = task.workspace_folder.clone()?;
        let inspected = settings.configuration.inspect("tasks", &config::configuration::Overrides { resource: Some(&folder), override_identifier: None });
        let config = inspected.workspace_folder.value.or(inspected.workspace.value);
        let path = match config {
            Some(_) => config::service::folder_config_dir(&folder).join("tasks.json"),
            None => folder.join(".vscode").join("tasks.json"),
        };
        let multi_root = self.workspace().is_some_and(|workspace| workspace.file.is_some());
        let target = if multi_root { Target::WorkspaceFolder } else { Target::Workspace };
        let has_parse_errors = has_parse_errors(&config::service::folder_config_dir(&folder).join("tasks.json"));
        Some(TasksFile { path, config, has_parse_errors, target, resource: Some(folder) })
    }

    fn reload_task_settings(&mut self) {
        let mut settings = self.settings.lock().unwrap();
        if let Some(change) = settings.reload_changed_files() {
            self.host.send_configuration_change(&settings, &change);
        }
    }

    /// `_openEditorAtTask`: the entry found by its formatted text, its lines selected.
    fn open_tasks_json_at(&mut self, path: PathBuf, element: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let content = std::fs::read_to_string(&path).unwrap_or_default();
        let selection = entry_selection(&content, element, self.setting(TAB_SIZE.key).as_u64().unwrap_or(4) as usize);
        self.open_tasks_file(path, false, window, cx);
        let Some((start, end)) = selection else { return };
        let viewport = self.editors.viewport;
        let Some(editor) = self.editors.active_mut() else { return };
        editor.set_selections(vec![Selection { anchor: start, head: end }]);
        editor.reveal_range(start, end, VerticalReveal::CenterIfOutsideViewport, viewport);
        self.editor_scrolled(cx);
    }
}

/// The tasks.json a task's customization goes to: its path (where a new one is written when `config` is `None`),
/// its `tasks` configuration, and the configuration target and resource of a write.
struct TasksFile {
    path: PathBuf,
    config: Option<Value>,
    has_parse_errors: bool,
    target: Target,
    resource: Option<PathBuf>,
}

fn has_parse_errors(file: &Path) -> bool {
    std::fs::read_to_string(file).is_ok_and(|content| {
        let mut errors = Vec::new();
        config::json::parse(&content, &mut errors, config::json::ParseOptions { allow_trailing_comma: true, allow_empty_content: true, ..Default::default() });
        !errors.is_empty()
    })
}

/// A task an extension provided, not a tasks.json task (`ContributedTask.is`).
pub(super) fn is_contributed(task: &Task) -> bool {
    task.source["label"] != "Workspace" && !task.is_user()
}

/// The group's default: the one default build task (`_getDefaultTasks`), or the first default test task.
fn default_task(tasks: &[Task], group: &str) -> Option<Task> {
    let mut defaults = tasks.iter().filter(|task| task.group.as_ref().is_some_and(|value| value["_id"] == group && value["isDefault"] == true));
    match group {
        "build" => {
            let first = defaults.next()?;
            defaults.next().is_none().then(|| first.clone())
        }
        _ => defaults.next().cloned(),
    }
}

/// `_createCustomizableTask`: the tasks.json entry of a configured task with its index, or a new entry with a
/// contributed task's identifier, matchers and group.
pub(super) fn customizable_task(task: &Task, file_config: Option<&Value>) -> (Option<usize>, Map<String, Value>) {
    let entries = file_config.and_then(|config| config["tasks"].as_array()).cloned().unwrap_or_default();
    let identifier: Map<String, Value> = task.definition.as_object().into_iter().flatten().filter(|(key, _)| *key != "_key").map(|(key, value)| (key.clone(), value.clone())).collect();
    let index = match is_contributed(task) {
        true => None,
        false if task.definition["type"] == CUSTOMIZED_TASK_TYPE => entries.iter().position(|entry| entry["label"].as_str().or(entry["taskName"].as_str()) == Some(task.name.as_str())),
        false => entries.iter().position(|entry| identifier.iter().all(|(key, value)| entry.get(key) == Some(value))),
    };
    let mut element = match index {
        Some(index) => entries[index].as_object().cloned().unwrap_or_default(),
        None => {
            let mut element = identifier;
            if !task.problem_matchers.is_empty() && task.problem_matchers.iter().all(Value::is_string) {
                element.insert("problemMatcher".into(), Value::Array(task.problem_matchers.clone()));
            }
            if let Some(group) = &task.group {
                element.insert("group".into(), group_kind(group));
            }
            element
        }
    };
    if task.problem_matchers.is_empty() && !element.contains_key("problemMatcher") || task.problem_matchers.is_empty() && index.is_none() {
        element.insert("problemMatcher".into(), json!([]));
    }
    element.insert("label".into(), json!(task.label));
    match &task.detail {
        Some(detail) => element.insert("detail".into(), json!(detail)),
        None => element.remove("detail"),
    };
    (index, element)
}

/// `GroupKind.to`: the group's kind, or `{ kind, isDefault }` for the default.
fn group_kind(group: &Value) -> Value {
    match group["isDefault"] {
        Value::Bool(true) => json!({ "kind": group["_id"], "isDefault": true }),
        _ => group["_id"].clone(),
    }
}

/// The content of a new tasks.json holding `task`, tabs turned into spaces with `editor.insertSpaces`.
pub(super) fn new_tasks_json(task: &Value, insert_spaces: bool, tab_size: usize) -> String {
    let value = json!({ "version": "2.0.0", "tasks": [task] });
    let comment = crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/abstractTaskService#tasksJsonComment"), "\t// See https://go.microsoft.com/fwlink/?LinkId=733558 \n\t// for the documentation about the tasks.json format");
    let content = format!("{{\n{comment}{}", &stringify_tabs(&value)[1..]);
    if !insert_spaces {
        return content;
    }
    tabs_to_spaces(&content, tab_size)
}

/// abstractTaskService.ts with `editor.insertSpaces`: each line's leading tabs become `tab_size` spaces.
pub(super) fn tabs_to_spaces(content: &str, tab_size: usize) -> String {
    let indent = regex::Regex::new(r"(\n)(\t+)").unwrap();
    indent.replace_all(content, |captures: &regex::Captures| format!("\n{}", " ".repeat(captures[2].len() * tab_size))).into_owned()
}

/// `JSON.stringify(value, null, '\t')`.
fn stringify_tabs(value: &Value) -> String {
    let mut out = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"\t");
    let mut serializer = serde_json::Serializer::with_formatter(&mut out, formatter);
    serde::Serialize::serialize(value, &mut serializer).expect("JSON values serialize");
    String::from_utf8(out).expect("serde_json writes UTF-8")
}

/// `_formatTaskForJson` and the selection of `_openEditorAtTask`: the entry at three levels of the file's indent,
/// its first line selected from column 4 when it is one line, else its lines from column 3.
pub(super) fn entry_selection(content: &str, element: &Value, tab_size: usize) -> Option<(Position, Position)> {
    let insert_spaces = !content.contains("\n\t");
    let unit = if insert_spaces { " ".repeat(tab_size) } else { "\t".into() };
    let mut stringified = stringify_tabs(element);
    if insert_spaces {
        stringified = regex::Regex::new(r"(\n)(\t+)").unwrap().replace_all(&stringified, |captures: &regex::Captures| format!("\n{}", " ".repeat(captures[2].len() * tab_size))).into_owned();
    }
    let stringified = stringified.replace(&format!("\n{unit}"), &format!("\n{}", unit.repeat(3)));
    let two = unit.repeat(2);
    let (body, last) = stringified.split_at(stringified.len() - 1);
    let string_value = format!("{two}{body}{two}{last}");
    let index = content.find(&string_value)?;
    let start_line = content[..index].matches('\n').count();
    let end_line = start_line + string_value.matches('\n').count();
    if start_line == 0 {
        return None;
    }
    let single = start_line == end_line;
    let start = Position { line: start_line, column: if single { 3 } else { 2 } };
    let end = Position { line: end_line, column: if single { content.lines().nth(end_line).map_or(0, |line| line.chars().count()) } else { 3 } };
    Some((start, end))
}

#[cfg(test)]
mod tests;
