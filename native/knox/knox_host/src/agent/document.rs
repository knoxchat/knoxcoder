// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Files that a model rewrites as a whole.

use super::fenced;
use crate::Window;
use anyhow::{Context, Result, bail};
use knox_config::project_path;
use knox_config::text::fence_language;
use knox_types::Ide;
use knox_util::{js, uri};
use std::borrow::Cow;
use std::path::Path;

const MARK: char = '\u{feff}';

/// A file as the user has it: text that is not saved counts.
pub(super) struct Document {
    pub uri: String,
    pub text: String,
    /// The file starts with a byte order mark, which `text` leaves out.
    has_mark: bool,
}

/// `text` with the line ends and the end of the file it replaces, which models do not keep.
fn like<'a>(before: &str, text: &'a str) -> Cow<'a, str> {
    let mut text = Cow::Borrowed(text);
    if before.ends_with('\n') && !text.ends_with('\n') {
        text.to_mut().push('\n');
    }
    if before.contains("\r\n") {
        text = text.replace("\r\n", "\n").replace('\n', "\r\n").into();
    }
    text
}

impl Window {
    /// The URI of a file that a tool or a command names, in the form the editor uses. A relative path is one of the workspace.
    pub(super) async fn uri_of(&self, file: &str) -> Result<String> {
        let file = js::trim(file);
        // One letter is a drive.
        if re!(r"^[a-zA-Z][a-zA-Z0-9+.-]+:").is_match(file) && !file.starts_with("file:") {
            return Ok(file.into());
        }
        let is_whole = file.starts_with("file:") || Path::new(file).is_absolute();
        let file = if is_whole { Cow::Borrowed(file) } else { project_path::to_write(&*self.ide, file).await?.into() };
        Ok(uri::editor_uri(&uri::to_path(&file)))
    }

    pub(super) async fn read_document(&self, uri: &str) -> Result<Document> {
        if uri.ends_with(".ipynb") {
            bail!("A notebook cannot be rewritten as text");
        }
        if let Some(text) = self.editor.document_text(uri).await? {
            return Ok(Document { uri: uri.into(), text, has_mark: false });
        }
        // Not `Ide::read_file`, which cuts a long file off.
        let path = uri::to_path(uri);
        let bytes = tokio::fs::read(&path).await.with_context(|| format!("cannot read {}", path.display()))?;
        let text = String::from_utf8(bytes).ok().with_context(|| format!("{} is not UTF-8 text", path.display()))?;
        let has_mark = text.starts_with(MARK);
        Ok(Document { uri: uri.into(), text: text.strip_prefix(MARK).map(str::to_owned).unwrap_or(text), has_mark })
    }

    /// Writes what a model made of the document. False when the user has changed it meanwhile: 2.x wrote over that.
    pub(super) async fn rewrite(&self, document: &Document, text: &str) -> Result<bool> {
        let now = self.read_document(&document.uri).await?;
        if now.text != document.text {
            return Ok(false);
        }
        let mut text = like(&document.text, text);
        if text != document.text {
            if now.has_mark {
                text.to_mut().insert(0, MARK);
            }
            self.ide.write_file(&document.uri, &text).await?;
        }
        Ok(true)
    }

    /// The language of a file as the editor names it.
    pub(super) async fn language_of(&self, uri: &str) -> String {
        let excerpt = self.editor.excerpt(uri, 0..0, usize::MAX - 1).await;
        excerpt.ok().flatten().map(|excerpt| excerpt.language).filter(|language| !language.is_empty()).unwrap_or_else(|| fence_language(uri).into_owned())
    }
}

/// The file in the answer of a model that was asked for nothing else.
pub(super) fn whole_file(answer: &str) -> &str {
    let answer = js::trim(answer);
    if let Some(code) = fenced(answer) {
        return code.strip_suffix('\n').unwrap_or(code);
    }
    let answer = super::after_fence(answer).unwrap_or(answer);
    answer.strip_suffix("\n```").unwrap_or(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rewritten_file_ends_as_before() {
        for (before, text, expected) in [("a\n", "b", "b\n"), ("a", "b", "b"), ("a\r\nb\r\n", "a\nc", "a\r\nc\r\n"), ("a\r\n", "b\r\n", "b\r\n")] {
            assert_eq!(like(before, text), expected);
        }
    }

    #[test]
    fn the_fence_around_a_file_goes() {
        for (answer, expected) in [
            ("```ts\nconst x = 1;\n```", "const x = 1;"),
            ("```c++\nint x;\n```\n", "int x;"),
            ("```\nx\n\n```", "x\n"),
            ("```ts\nx", "x"),
            ("x\n```", "x"),
            (" x ", "x"),
        ] {
            assert_eq!(whole_file(answer), expected, "{answer}");
        }
    }
}
