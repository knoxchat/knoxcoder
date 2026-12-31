// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Refactorings for keybindings and extensions (KN-355, `refactoring.ts`): the language server renames, and a model extracts
//! methods and interfaces. The agent has no tool for them, but undoes them like its own changes.

use super::document::{Document, whole_file};
use super::shadow::components;
use super::{LOG, file_argument, json_object};
use crate::commands::edit::whole_lines;
use crate::ide::workspace_symbol;
use crate::{TEXTS, Window};
use anyhow::{Context, Result, bail};
use knox_config::walk::{self, walk};
use knox_types::{CancellationToken, Ide, Position};
use knox_util::{js, uri};
use regex::{Captures, Regex};
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// A language server that hangs does not answer at all; a slow one needs this long in a big project.
const RENAME_TIMEOUT: Duration = Duration::from_secs(60);
/// The files that are looked through for a symbol, and for imports.
const MAX_SYMBOL_FILES: usize = 40;
const MAX_IMPORT_FILES: usize = 200;
const SYMBOL_EXTENSIONS: &[&str] = &["ts", "tsx", "js", "jsx", "py", "go", "java", "cs", "rs"];
const SCRIPT_EXTENSIONS: &[&str] = &["ts", "tsx", "js", "jsx"];

fn failure(key: &str, placeholders: &[(&str, &dyn std::fmt::Display)]) -> anyhow::Error {
    anyhow::anyhow!(TEXTS.t_with(key, placeholders))
}

/// A text of a command's argument that is not blank.
fn text(argument: Option<&Value>, key: &str) -> Option<String> {
    Some(js::trim(argument?[key].as_str()?)).filter(|text| !text.is_empty()).map(str::to_owned)
}

fn path_of(uri: &str) -> String {
    uri::to_path(uri).to_string_lossy().into_owned()
}

/// Where the byte `at` of `text` is.
fn position(text: &str, at: usize) -> Position {
    let line_start = text[..at].rfind('\n').map_or(0, |end| end + 1);
    Position { line: text[..at].matches('\n').count() as u32, character: js::len(&text[line_start..at]) as u32 }
}

/// The byte where a line starts, and the column in it.
fn offset(text: &str, position: Position) -> usize {
    let start = text.split_inclusive('\n').take(position.line as usize).map(str::len).sum::<usize>();
    let line = text[start..].split('\n').next().unwrap_or_default();
    start + js::truncate(line, position.character as usize).len()
}

/// The files an `IWorkspaceEditDto` changes, also those it makes or moves.
fn changed_files(edit: &Value) -> Vec<String> {
    let mut files = Vec::new();
    for edit in edit["edits"].as_array().into_iter().flatten() {
        for file in ["resource", "oldResource", "newResource"].iter().filter_map(|key| crate::ide::uri_text(&edit[*key])) {
            if !files.contains(&file) {
                files.push(file);
            }
        }
    }
    files
}

fn extract_method_prompt(language: &str, accessibility: &str, name: &str, [start, end]: [usize; 2], selected: &str, file: &str) -> String {
    format!(
        "You are performing an extract-method refactor on a {language} file.\n\
         Extract the selected lines into a new {accessibility} method/function named \"{name}\".\n\
         Return ONLY the full updated file contents — no markdown fences, no explanation.\n\n\
         Selected lines ({start}-{end}):\n```\n{selected}\n```\n\n\
         Full file:\n```\n{file}\n```\n"
    )
}

fn extract_interface_prompt(language: &str, class: &str, interface: &str, path: &str, file: &str) -> String {
    format!(
        "You are extracting an interface from a class in a {language} file.\n\
         Class name: {class}\n\
         New interface name: {interface}\n\
         Interface file path: {path}\n\n\
         Return ONLY valid JSON (no markdown) with this shape:\n\
         {{\n  \"updated_source\": \"<full updated source file contents>\",\n  \
         \"interface_file\": \"<full contents for the interface file, or empty string if interface stays in source>\"\n}}\n\n\
         Rules:\n\
         - Prefer a separate interface file when target path differs from source.\n\
         - Update the class to implement the new interface.\n\
         - Keep the rest of the source behavior unchanged.\n\n\
         Source file:\n```\n{file}\n```\n"
    )
}

/// The file with the class, and the one with the interface, which is empty when it stays there.
fn extracted_interface(answer: &str) -> Option<(String, String)> {
    let answer = json_object(answer)?;
    let text = |key: &str| answer.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    Some((text("updated_source"), text("interface_file"))).filter(|(source, _)| !js::trim(source).is_empty())
}

/// `path` without `.` and `..`, and without the extension of a script.
fn module(path: &Path) -> PathBuf {
    let mut module = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => drop(module.pop()),
            part => module.push(part),
        }
    }
    if script_extension(&module.to_string_lossy()).is_some() { module.with_extension("") } else { module }
}

fn script_extension(path: &str) -> Option<&str> {
    path.rsplit_once('.').map(|(_, extension)| extension).filter(|extension| SCRIPT_EXTENSIONS.contains(extension))
}

fn posix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// `path` as an import in a file of `folder` names it.
fn relative(folder: &Path, path: &Path) -> String {
    let common = folder.components().zip(path.components()).take_while(|(a, b)| a == b).count();
    let up = folder.components().skip(common).map(|_| "..".to_owned());
    let down = path.components().skip(common).map(|part| part.as_os_str().to_string_lossy().into_owned());
    let parts: Vec<String> = up.chain(down).collect();
    let relative = parts.join("/");
    if parts.first().is_some_and(|first| first == "..") { relative } else { format!("./{relative}") }
}

/// A script that moves, without its extension.
struct Moved {
    from: PathBuf,
    to: PathBuf,
    /// Both from the workspace folder, when it has both.
    in_folder: Option<(String, String)>,
}

impl Moved {
    fn new(folder: Option<&Path>, from: &Path, to: &Path) -> Self {
        let (from, to) = (module(from), module(to));
        let in_folder = folder.and_then(|folder| Some((posix(from.strip_prefix(folder).ok()?), posix(to.strip_prefix(folder).ok()?))));
        Self { from, to, in_folder }
    }

    /// What `specifier` in a file of `folder` becomes; `None` when it does not name the script.
    fn specifier(&self, folder: &Path, specifier: &str) -> Option<String> {
        let extension = script_extension(specifier).map(|extension| format!(".{extension}")).unwrap_or_default();
        if specifier.starts_with('.') {
            let named = module(&folder.join(specifier));
            let is_index = |path: &Path| path.file_name().is_some_and(|name| name == "index");
            if named == self.from {
                return Some(relative(folder, &self.to) + &extension);
            }
            // `./parts` is `./parts/index`.
            let of_index = is_index(&self.from) && Some(&*named) == self.from.parent();
            return of_index.then(|| relative(folder, if is_index(&self.to) { self.to.parent().unwrap_or(&self.to) } else { &self.to }));
        }
        let (from, to) = self.in_folder.as_ref()?;
        let before = specifier.strip_suffix(&extension)?.strip_suffix(from.as_str())?;
        // Behind an alias such as `@/`. `@scope/old` and a bare `old` are packages.
        let is_script = if before.is_empty() { from.contains('/') } else { before.ends_with('/') && !before.contains(char::is_alphanumeric) };
        is_script.then(|| format!("{before}{to}{extension}"))
    }

    /// `text` of a file in `folder` with the imports of the script changed; `None` when it has none.
    fn rewrite(&self, folder: &Path, text: &str) -> Option<String> {
        let mut found = false;
        let import = |import: &Captures<'_>| match self.specifier(folder, &import[2]) {
            Some(specifier) => {
                found = true;
                format!("{}{specifier}{}", &import[1], &import[3])
            }
            None => import[0].to_owned(),
        };
        let text = re!(r#"(from\s+['"])([^'"]*)(['"])"#).replace_all(text, import).into_owned();
        found.then_some(text)
    }
}

impl Window {
    /// Changes files as one step that the agent's undo takes back, also what was changed before it failed.
    async fn undoable<T>(&self, tool: &str, description: String, args: Value, files: &[String], change: impl Future<Output = Result<T>>) -> Result<T> {
        let Some(checkpoints) = self.checkpoints() else { return change.await };
        let before = checkpoints.capture_files(files.iter().map(|file| path_of(file)).collect()).await?;
        let result = change.await;
        if let Some(before) = before
            && let Err(error) = checkpoints.record_files(&before, Some(description), tool, args.as_object().cloned()).await
        {
            LOG.warn(format!("{tool} cannot be undone: {error:#}"));
        }
        result
    }

    /// Saves open files, so that the undo has the text that is not saved yet. Whether that changed any, as formatting does.
    async fn save_all(&self, files: &[String]) -> Result<bool> {
        let mut changed = false;
        for file in files {
            if let Some(before) = self.editor.document_text(file).await? {
                self.editor.save_document(file).await?;
                changed |= self.editor.document_text(file).await? != Some(before);
            }
        }
        Ok(changed)
    }

    async fn ask_refactoring_model(&self, prompt: String) -> Result<String> {
        let answer = self.complete(prompt, None, None, &CancellationToken::new()).await?;
        if js::trim(&answer).is_empty() {
            bail!(TEXTS.t("refactoring.llmUnavailable"));
        }
        Ok(answer)
    }

    /// Files of the workspace with these extensions, those that git ignores left out.
    async fn files_with(&self, extensions: &[&str], limit: usize) -> Result<Vec<String>> {
        let folders = self.ide.workspace_dirs().await?;
        let mut files = Vec::new();
        for folder in &folders {
            let options = walk::Options { workspace_dirs: &folders, ..Default::default() };
            files.extend(walk(&*self.ide, folder, options).await.into_iter().filter(|file| extensions.contains(&uri::extension(file).as_str())));
        }
        files.truncate(limit);
        Ok(files)
    }

    /// The first place of a symbol: where the language servers have it, else in `files`, or in the first files of the workspace.
    async fn find_symbol(&self, name: &str, files: Vec<String>) -> Result<Option<(String, Position)>> {
        let word = Regex::new(&format!(r"(?-u:\b){}(?-u:\b)", regex::escape(name)))?;
        let symbols = self.editor.workspace_symbols(name).await.unwrap_or_default();
        let exact = symbols.iter().filter_map(workspace_symbol).find(|symbol| symbol.name == name);
        // One in a file that cannot be read, such as of a library, cannot be renamed either.
        if let Some((file, range)) = exact.and_then(|symbol| Some((symbol.filepath?, symbol.range?)))
            && let Ok(Document { text, .. }) = self.read_document(&file).await
        {
            // The symbol may start with `function` or `pub`, where nothing can be renamed.
            let start = offset(&text, range.start);
            let at = word.find_at(&text, start).map_or(range.start, |found| position(&text, found.start()));
            return Ok(Some((file, at)));
        }
        let files = if files.is_empty() { self.files_with(SYMBOL_EXTENSIONS, MAX_SYMBOL_FILES).await? } else { files };
        for file in files {
            let file = self.uri_of(&file).await?;
            // One that cannot be read does not stop the search.
            if let Ok(document) = self.read_document(&file).await
                && let Some(found) = word.find(&document.text)
            {
                return Ok(Some((file, position(&document.text, found.start()))));
            }
        }
        Ok(None)
    }

    /// The `IWorkspaceEditDto` that renames what is at `at`.
    async fn rename_edit(&self, file: &str, at: Position, new_name: &str) -> Result<Value> {
        let edit = async {
            // It opens the document, which the next command needs. That one tells what is wrong with the place.
            if let Err(error) = self.editor.language_command("_executePrepareRename", file, Some(at)).await {
                LOG.debug(format!("The rename was not prepared: {error:#}"));
            }
            let place = json!({ "lineNumber": at.line + 1, "column": at.character + 1 });
            self.editor.run_command("_executeDocumentRenameProvider", vec![components(file), place, json!(new_name)]).await
        };
        let edit = tokio::time::timeout(RENAME_TIMEOUT, edit).await.context("the language server did not answer")??;
        if let Some(reason) = edit["rejectReason"].as_str().filter(|reason| !reason.is_empty()) {
            bail!("{reason}");
        }
        if changed_files(&edit).is_empty() {
            bail!(TEXTS.t("refactoring.renameProviderUnavailable"));
        }
        Ok(edit)
    }

    async fn rename_symbol(&self, old_name: &str, new_name: &str, files: Vec<String>) -> Result<()> {
        let args = json!({ "oldName": old_name, "newName": new_name, "filePaths": files });
        let found = self.find_symbol(old_name, files).await?;
        let (file, at) = found.ok_or_else(|| failure("refactoring.symbolNotFound", &[("name", &old_name)]))?;
        let mut edit = self.rename_edit(&file, at, new_name).await?;
        if self.save_all(&changed_files(&edit)).await? {
            let (file, at) = self.find_symbol(old_name, vec![file.clone()]).await?.unwrap_or((file, at));
            edit = self.rename_edit(&file, at, new_name).await?;
        }
        let files = changed_files(&edit);
        let change = async {
            if !self.editor.apply_workspace_edit(edit).await? {
                bail!(TEXTS.t("refactoring.changedMeanwhile"));
            }
            Ok(())
        };
        self.undoable("rename_symbol", format!("rename_symbol: {old_name} → {new_name}"), args, &files, change).await
    }

    /// `lines` count from 1, with the last one.
    async fn extract_method(&self, file: &str, lines: [usize; 2], name: &str, accessibility: &str) -> Result<()> {
        self.save_all(&[file.to_owned()]).await?;
        let document = self.read_document(file).await?;
        let all: Vec<&str> = document.text.split('\n').collect();
        let selected = all.get(lines[0].saturating_sub(1)..lines[1]).unwrap_or_default().join("\n");
        if js::trim(&selected).is_empty() {
            bail!(TEXTS.t("refactoring.emptySelection"));
        }
        let prompt = extract_method_prompt(&self.language_of(file).await, accessibility, name, lines, &selected, &document.text);
        let answer = self.ask_refactoring_model(prompt).await?;
        let text = whole_file(&answer);
        if js::trim(text).is_empty() {
            bail!(TEXTS.t("refactoring.emptyLlmResult"));
        }
        let args = json!({ "filePath": path_of(file), "startLine": lines[0], "endLine": lines[1], "methodName": name, "accessibility": accessibility });
        let change = async {
            if !self.rewrite(&document, text).await? {
                bail!(TEXTS.t("refactoring.changedMeanwhile"));
            }
            Ok(())
        };
        self.undoable("extract_method", format!("extract_method: {name}"), args, &[file.to_owned()], change).await
    }

    async fn extract_interface(&self, file: &str, class: &str, interface: &str, target: &str) -> Result<()> {
        self.save_all(&[file.to_owned()]).await?;
        let document = self.read_document(file).await?;
        let prompt = extract_interface_prompt(&self.language_of(file).await, class, interface, &path_of(target), &document.text);
        let answer = self.ask_refactoring_model(prompt).await?;
        let (source, interface_file) = extracted_interface(&answer).with_context(|| TEXTS.t("refactoring.emptyLlmResult"))?;
        let has_file = target != file && !js::trim(&interface_file).is_empty();
        // The model has not seen it. 2.x wrote over it.
        if has_file && self.ide.file_exists(target).await? {
            return Err(failure("refactoring.targetExists", &[("path", &path_of(target))]));
        }
        let args = json!({ "filePath": path_of(file), "className": class, "interfaceName": interface, "targetPath": path_of(target) });
        let change = async {
            if !self.rewrite(&document, &source).await? {
                bail!(TEXTS.t("refactoring.changedMeanwhile"));
            }
            if has_file {
                self.ide.write_file(target, &interface_file).await?;
            }
            Ok(())
        };
        let files = [file.to_owned(), target.to_owned()];
        self.undoable("extract_interface", format!("extract_interface: {class} → {interface}"), args, &files, change).await
    }

    async fn move_file(&self, source: &str, target: &str, update_imports: bool) -> Result<()> {
        let (from, to) = (uri::to_path(source), uri::to_path(target));
        if !tokio::fs::metadata(&from).await.is_ok_and(|file| file.is_file()) {
            return Err(failure("refactoring.sourceMissing", &[("path", &from.display())]));
        }
        if tokio::fs::symlink_metadata(&to).await.is_ok() {
            return Err(failure("refactoring.targetExists", &[("path", &to.display())]));
        }
        let folders = self.editor.workspace_folders().await?;
        let moved = Moved::new(folders.iter().find(|folder| to.starts_with(folder)).map(PathBuf::as_path), &from, &to);
        let importers = if update_imports { self.importers(&moved, source).await? } else { Vec::new() };

        let was_open = self.editor.document_text(source).await?.is_some();
        let files: Vec<String> = [source, target].into_iter().map(str::to_owned).chain(importers.iter().cloned()).collect();
        self.save_all(&files).await?;
        let args = json!({ "sourcePath": path_of(source), "targetPath": path_of(target), "updateImports": update_imports });
        let change = async {
            if let Some(folder) = to.parent() {
                tokio::fs::create_dir_all(folder).await?;
            }
            tokio::fs::rename(&from, &to).await?;
            for importer in importers {
                let document = self.read_document(&importer).await?;
                if let Some(text) = moved.rewrite(uri::to_path(&importer).parent().unwrap_or(Path::new("")), &document.text)
                    && !self.rewrite(&document, &text).await?
                {
                    LOG.warn(format!("{importer} was changed meanwhile and imports the old file"));
                }
            }
            Ok(())
        };
        self.undoable("move_file", format!("move_file: {} → {}", from.display(), to.display()), args, &files, change).await?;
        if was_open {
            self.editor.close_document(source).await?;
            self.ide.open_file(target).await?;
        }
        Ok(())
    }

    /// The scripts of the workspace that import the one that moves.
    async fn importers(&self, moved: &Moved, source: &str) -> Result<Vec<String>> {
        let mut importers = Vec::new();
        for file in self.files_with(SCRIPT_EXTENSIONS, MAX_IMPORT_FILES).await? {
            let file = self.uri_of(&file).await?;
            let folder = uri::to_path(&file).parent().map(Path::to_owned).unwrap_or_default();
            if file != source
                && let Ok(document) = self.read_document(&file).await
                && moved.rewrite(&folder, &document.text).is_some()
            {
                importers.push(file);
            }
        }
        Ok(importers)
    }

    /// Whether it was done. The user is told what went wrong.
    async fn refactored(&self, error_key: &str, result: Result<()>) -> Result<Value> {
        if let Err(error) = &result {
            LOG.error(format!("{error_key}: {error:#}"));
            let message = TEXTS.t_with(error_key, &[("message", &format!("{error:#}"))]);
            self.show_error(message).await?;
        }
        Ok(json!(result.is_ok()))
    }
}

/// `knox.renameSymbol`: `{ oldName, newName, filePaths }`.
pub(crate) async fn rename_symbol(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let argument = args.first();
    let (Some(old), Some(new)) = (text(argument, "oldName"), text(argument, "newName")) else { bail!("Rename requires oldName and newName") };
    let files = argument.and_then(|argument| argument["filePaths"].as_array()).into_iter().flatten().filter_map(|file| file.as_str().map(str::to_owned));
    window.refactored("refactoring.errorRename", window.rename_symbol(&old, &new, files.collect()).await).await
}

/// `knox.extractMethod`: `{ methodName, filePath, startLine, endLine, accessibility }`; without a file it is for the active one,
/// and without lines for those that are selected in it.
pub(crate) async fn extract_method(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    const MISSING: &str = "Extract method requires a file, line range, and methodName";
    let argument = args.first();
    let (Some(file), Some(name)) = (window.file_or_active(argument, "filePath").await?, text(argument, "methodName")) else { bail!(MISSING) };
    let selection = window.editor.selection().await?.filter(|selection| selection.uri == file).map(|selection| whole_lines(&selection.range));
    let line = |key: &str| argument.and_then(|argument| argument[key].as_u64()).map(|line| line as usize);
    let start = line("startLine").or_else(|| Some(selection.as_ref()?.start as usize + 1));
    let end = line("endLine").or_else(|| Some(selection.as_ref()?.end as usize));
    let (Some(start), Some(end)) = (start, end) else { bail!(MISSING) };
    let accessibility = text(argument, "accessibility").unwrap_or_else(|| "private".into());
    window.refactored("refactoring.errorExtractMethod", window.extract_method(&file, [start, end], &name, &accessibility).await).await
}

/// `knox.moveFile`: `{ sourcePath, targetPath, updateImports }`.
pub(crate) async fn move_file(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let argument = args.first();
    let (Some(source), Some(target)) = (file_argument(argument, "sourcePath"), file_argument(argument, "targetPath")) else {
        bail!("Move file requires sourcePath and targetPath")
    };
    let update_imports = argument.is_none_or(|argument| argument["updateImports"] != false);
    let moved = async { window.move_file(&window.uri_of(&source).await?, &window.uri_of(&target).await?, update_imports).await };
    window.refactored("refactoring.errorMoveFile", moved.await).await
}

/// `knox.extractInterface`: `{ className, interfaceName, filePath, targetPath }`; the interface goes beside the file by default.
pub(crate) async fn extract_interface(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let argument = args.first();
    let file = window.file_or_active(argument, "filePath").await?;
    let (Some(file), Some(class), Some(interface)) = (file, text(argument, "className"), text(argument, "interfaceName")) else {
        bail!("Extract interface requires filePath, className, and interfaceName")
    };
    let target = match argument.and_then(|argument| file_argument(argument.get("targetPath"), "uri")) {
        Some(target) => window.uri_of(&target).await?,
        None => uri::editor_uri(&uri::to_path(&file).with_file_name(format!("{interface}.ts"))),
    };
    window.refactored("refactoring.errorExtractInterface", window.extract_interface(&file, &class, &interface, &target).await).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_name_what_is_extracted() {
        let method = extract_method_prompt("typescript", "private", "run", [2, 4], "doWork();", "class A { doWork(); }");
        let expected = "You are performing an extract-method refactor on a typescript file.\nExtract the selected lines into a new private method/function named \
             \"run\".\nReturn ONLY the full updated file contents — no markdown fences, no explanation.\n\nSelected lines (2-4):\n```\ndoWork();\n```\n\n\
             Full file:\n```\nclass A { doWork(); }\n```\n";
        assert_eq!(method, expected);
        let interface = extract_interface_prompt("typescript", "Foo", "IFoo", "/tmp/IFoo.ts", "class Foo {}");
        assert!(interface.contains(
            "New interface name: IFoo\nInterface file path: /tmp/IFoo.ts\n\nReturn ONLY valid JSON (no markdown) with this shape:\n{\n  \"updated_source\": \"<"
        ));
        assert!(interface.contains("stays in source>\"\n}\n\nRules:\n- Prefer"), "{interface}");
    }

    #[test]
    fn an_interface_needs_the_source() {
        assert_eq!(extracted_interface("{}"), None);
        let answer = r#"{"updated_source":"class X {}","interface_file":"export interface I {}"}"#;
        assert_eq!(extracted_interface(answer), Some(("class X {}".into(), "export interface I {}".into())));
        assert_eq!(extracted_interface(r#"{"updated_source":"class X {}"}"#), Some(("class X {}".into(), String::new())));
    }

    #[test]
    fn places_count_utf_16_units() {
        let text = "a\n😀 old\r\nend";
        let at = Position { line: 1, character: 3 };
        assert_eq!((position(text, 7), offset(text, at)), (at, 7));
        assert_eq!(offset(text, Position { line: 9, character: 0 }), text.len());
        assert_eq!(offset(text, Position { line: 1, character: 99 }), "a\n😀 old\r".len());
    }

    #[test]
    fn imports_follow_the_file() {
        let moved = |from: &str, to: &str| Moved::new(Some(Path::new("/ws")), Path::new(from), Path::new(to));
        let script = moved("/ws/src/old.ts", "/ws/lib/new.ts");
        let root = moved("/ws/config.ts", "/ws/lib/config.ts");
        let index = moved("/ws/src/parts/index.ts", "/ws/src/pieces/index.ts");
        for (moved, folder, specifier, expected) in [
            (&script, "/ws/src", "./old", Some("../lib/new")),
            (&script, "/ws/src", "./old.js", Some("../lib/new.js")),
            (&script, "/ws/lib", "../src/old", Some("./new")),
            (&script, "/ws", "src/old", Some("lib/new")),
            (&script, "/ws", "~/src/old.ts", Some("~/lib/new.ts")),
            (&script, "/ws/src", "./threshold", None),
            (&script, "/ws/lib", "./old", None),
            (&script, "/ws/src", "old", None),
            (&script, "/ws/src", "my-src/old", None),
            (&script, "/ws/src", "package/src/old", None),
            (&root, "/ws", "@/config", Some("@/lib/config")),
            (&root, "/ws", "./config", Some("./lib/config")),
            (&root, "/ws", "config", None),
            (&root, "/ws", "@scope/config", None),
            (&index, "/ws/src", "./parts", Some("./pieces")),
            (&index, "/ws/src/parts", ".", Some("../pieces")),
            (&index, "/ws/src", "./parts/index.js", Some("./pieces/index.js")),
        ] {
            assert_eq!(moved.specifier(Path::new(folder), specifier).as_deref(), expected, "{specifier} in {folder}");
        }
        let text = "import { x } from \"./old\";\nconst old = 1;\nimport y from \"src/old\";";
        let expected = "import { x } from \"../lib/new\";\nconst old = 1;\nimport y from \"lib/new\";";
        assert_eq!(script.rewrite(Path::new("/ws/src"), text).as_deref(), Some(expected));
        assert_eq!(script.rewrite(Path::new("/ws/lib"), "import a from './old'"), None);
    }
}
