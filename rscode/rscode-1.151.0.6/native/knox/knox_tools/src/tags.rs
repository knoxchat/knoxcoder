// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Symbols from a ctags file or a cscope database of the workspace, for when no language server answers (HL-26, `tools/tagsQuery.ts`).
//! Knox does not make them: `make tags` does.

use anyhow::Result;
use knox_types::Ide;
use knox_util::log::Logger;
use knox_util::{js, uri};
use tokio::task::spawn_blocking;

const LOG: Logger = Logger("Tags");

const MAX_HITS: usize = 50;

/// A line of a ctags file.
#[derive(Debug, PartialEq, Eq)]
struct Tag<'a> {
    name: &'a str,
    file: &'a str,
    address: &'a str,
    kind: Option<&'a str>,
}

impl<'a> Tag<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.starts_with("!_") {
            return None;
        }
        let mut fields = line.split('\t');
        let (name, file) = (fields.next()?, fields.next()?);
        let address = fields.next().unwrap_or_default();
        let address = address.trim_end_matches(js::is_space).strip_suffix(";\"").unwrap_or(address);
        let kind = fields.find(|field| re!(r"^[a-zA-Z]$").is_match(field) || field.starts_with("kind:"));
        let kind = kind.map(|kind| kind.strip_prefix("kind:").unwrap_or(kind));
        (!name.is_empty() && !file.is_empty()).then_some(Self { name, file, address, kind })
    }
}

/// The tags with this name, then those whose name begins with it.
fn matching<'a>(tags: &'a str, query: &str) -> Vec<Tag<'a>> {
    let query = js::trim(query);
    if query.is_empty() {
        return Vec::new();
    }
    let start = query.to_lowercase();
    let (mut exact, mut others) = (Vec::new(), Vec::new());
    for tag in tags.split('\n').filter_map(Tag::parse) {
        if tag.name == query {
            exact.push(tag);
        } else if tag.name.to_lowercase().starts_with(&start) {
            others.push(tag);
        }
        if exact.len() + others.len() >= MAX_HITS {
            break;
        }
    }
    exact.append(&mut others);
    exact
}

/// `None`: no tag matches.
fn describe(tags: &str, query: &str) -> Option<String> {
    let found = matching(tags, query);
    if found.is_empty() {
        return None;
    }
    let mut text = format!("Resolved via tags (LSP unavailable or empty). {} hit(s) for \"{query}\".\n", found.len());
    text.push_str("Regenerate with `make tags` if this is stale.");
    for Tag { name, file, address, kind } in found {
        let kind = kind.filter(|kind| !kind.is_empty()).map(|kind| format!(" [{kind}]")).unwrap_or_default();
        text.push_str(&format!("\n{name}{kind}\t{file}\t{address}"));
    }
    Some(text)
}

/// The first of these files that a workspace folder has, with its folder.
async fn first_file(ide: &dyn Ide, names: &[&str]) -> Result<Option<(String, String)>> {
    for dir in ide.workspace_dirs().await? {
        for name in names {
            let file = uri::join(&dir, &[name])?;
            if ide.file_exists(&file).await.unwrap_or(false) {
                return Ok(Some((dir, file)));
            }
        }
    }
    Ok(None)
}

async fn from_tags(ide: &dyn Ide, query: &str) -> Result<Option<String>> {
    let Some((_, file)) = first_file(ide, &["tags", "TAGS"]).await? else { return Ok(None) };
    let tags = match ide.read_file(&file).await {
        Ok(tags) => tags,
        Err(error) => {
            LOG.warn(format_args!("Cannot read {file}: {error}"));
            return Ok(None);
        }
    };
    let query = query.to_string();
    Ok(spawn_blocking(move || describe(&tags, &query)).await?)
}

async fn from_cscope(ide: &dyn Ide, query: &str) -> Result<Option<String>> {
    // The query becomes a part of a shell command, and this tool runs without asking.
    if !re!(r"^[\w.*:~][\w.*:~-]*$").is_match(query) {
        return Ok(None);
    }
    let Some((folder, _)) = first_file(ide, &["cscope.out"]).await? else { return Ok(None) };
    let (output, errors) = match ide.subprocess(&format!("cscope -d -L1 \"{query}\""), Some(&folder)).await {
        Ok(output) => output,
        Err(error) => {
            LOG.debug(format_args!("cscope: {error}"));
            return Ok(None);
        }
    };
    let (output, errors) = (js::trim(&output), js::trim(&errors));
    if output.is_empty() {
        return Ok(None);
    }
    let errors = if errors.is_empty() { String::new() } else { format!("\nstderr:\n{errors}") };
    Ok(Some(format!("Resolved via cscope.out (LSP unavailable or empty).\n{output}{errors}")))
}

/// `queryWorkspaceTagsOrCscope`.
pub async fn find(ide: &dyn Ide, query: &str) -> Result<Option<String>> {
    match from_tags(ide, query).await? {
        None => from_cscope(ide, js::trim(query)).await,
        found => Ok(found),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::MemoryIde;
    use knox_util::fs_ide::FileSystemIde;
    use std::sync::{Arc, Mutex};

    const TAGS: &str = "!_TAG_FILE_FORMAT\t2\t/extended format/
copy_process\tkernel/fork.c\t/^pid_t copy_process(/;\"\tf
copy_to_user\tlib/usercopy.c\t/^copy_to_user(/;\"\tline:3\tkind:function
schedule\tkernel/sched/core.c\t/^void schedule(/;\"\r
broken
";

    #[test]
    fn a_name_is_found_or_its_beginning() {
        let names = |query: &str| matching(TAGS, query).into_iter().map(|tag| tag.name).collect::<Vec<_>>();
        assert_eq!(names(" copy_process "), ["copy_process"]);
        assert_eq!(names("COPY_"), ["copy_process", "copy_to_user"]);
        assert_eq!(names(""), [""; 0]);
        assert_eq!(matching(TAGS, "schedule"), [Tag { name: "schedule", file: "kernel/sched/core.c", address: "/^void schedule(/", kind: None }]);
        let many = "x\ta.c\t1\n".repeat(80);
        assert_eq!(matching(&many, "x").len(), MAX_HITS);
    }

    #[test]
    fn hits_have_their_place() {
        let expected = "Resolved via tags (LSP unavailable or empty). 2 hit(s) for \"copy_\".
Regenerate with `make tags` if this is stale.
copy_process [f]\tkernel/fork.c\t/^pid_t copy_process(/
copy_to_user [function]\tlib/usercopy.c\t/^copy_to_user(/";
        assert_eq!(describe(TAGS, "copy_").as_deref(), Some(expected));
        assert_eq!(describe(TAGS, "nothing"), None);
    }

    #[tokio::test]
    async fn cscope_gets_only_names() {
        let commands = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&commands);
        let rest = FileSystemIde::new("file:///ws").with_command_output(move |command| {
            seen.lock().unwrap().push(command.to_string());
            "kernel/fork.c copy_process 12 pid_t copy_process(\n".into()
        });
        let ide = MemoryIde::over(Arc::new(rest), [("file:///ws/cscope.out", ""), ("file:///ws/tags", TAGS)]);
        let found = find(&*ide, "fork_idle").await.unwrap().unwrap();
        assert_eq!(found, "Resolved via cscope.out (LSP unavailable or empty).\nkernel/fork.c copy_process 12 pid_t copy_process(");
        for query in ["$(touch x)", "a`b`", "a\" ; b", "-f/etc/passwd", "a b"] {
            assert_eq!(find(&*ide, query).await.unwrap(), None, "{query}");
        }
        assert_eq!(*commands.lock().unwrap(), ["cscope -d -L1 \"fork_idle\""]);
    }
}
