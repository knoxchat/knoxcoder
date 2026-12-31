// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A map of the repository for the model: how many files each folder has, then the files that matter most with their
//! declarations, then the rest, up to half of the model's context (`core/util/generateRepoMap.ts`).

mod cache;
mod rank;
mod signatures;

pub(crate) use signatures::looks_like_cpp;

use crate::ast::{self, Grammars, Symbol};
use anyhow::Result;
use knox_config::walk;
use knox_llm::messages::tokens::prune_lines_from_top;
use knox_types::{Ide, Llm};
use knox_util::{js, log::Logger, paths, uri};
use rank::Signals;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::task::spawn_blocking;

const LOG: Logger = Logger("RepoMap");

const MAX_SIGNATURES_PER_FILE: usize = 40;
/// Only the most important files are parsed, so that a kernel tree does not take minutes.
const MAX_SIGNATURE_FILES: usize = 80;
const PINNED_FILES: usize = 24;
const PART_OF_CONTEXT: f64 = 0.5;
const FILES_PER_STATS_CALL: usize = 400;

const PREAMBLE_WITH_SIGNATURES: &str = "Below is a repository map.\n\
    Directory counts are listed first so subsystem structure survives the token budget. \
    Signatures follow for the highest-ranked files (MAINTAINERS, Makefile, Kconfig, recently touched, query matches).\n\
    Pass path (e.g. mm/) on builtin_view_repo_map to zoom in.\n\n";
const PREAMBLE_PATHS_ONLY: &str = "Below is a repository map listing subsystems and files in the codebase.\n\n";

#[derive(Clone, Debug, Default)]
pub struct RepoMapOptions {
    pub include_signatures: bool,
    /// Instead of the folders of the workspace.
    pub dir_uris: Option<Vec<String>>,
    pub relative_paths: bool,
    /// A folder in the workspace, such as `mm/`, to map only that.
    pub path: Option<String>,
    /// Files whose path contains it come first.
    pub query: Option<String>,
    pub skip_cache: bool,
}

/// Generates the map, or takes it from the cache when the files are the same. The latest map is also in `repo_map.txt`.
pub async fn generate_repo_map(llm: &dyn Llm, ide: &dyn Ide, grammars: &Arc<Grammars>, options: &RepoMapOptions) -> Result<String> {
    let workspace_dirs = ide.workspace_dirs().await?;
    let dirs = mapped_dirs(&workspace_dirs, options)?;
    let mut uris = Vec::new();
    for dir in &dirs {
        uris.extend(walk::walk(ide, dir, walk::Options { workspace_dirs: &workspace_dirs, ..Default::default() }).await);
    }
    let names: Vec<String> = if options.relative_paths {
        uris.iter().map(|uri| Ok(uri::find_in_dirs(uri, &dirs)?.relative_path_or_basename)).collect::<Result<_>>()?
    } else {
        uris.clone()
    };

    let modified = modification_times(ide, &uris).await;
    let newest = modified.values().copied().max().unwrap_or_default().max(0);
    let fingerprint = cache::fingerprint(&uris, newest);
    let (path, query) = (options.path.as_deref().unwrap_or_default(), options.query.as_deref().unwrap_or_default());
    let cache_file = if options.skip_cache { None } else { Some(cache::file(&dirs, path, options.include_signatures, query)?) };
    if let Some(file) = &cache_file {
        match cache::read(file, &fingerprint) {
            Ok(Some(content)) => {
                save_latest(&content);
                return Ok(content);
            }
            Ok(None) => {}
            Err(error) => LOG.debug(format_args!("Cannot read the cached map: {error:#}")),
        }
    }

    let mut signals = Signals { query: options.query.clone(), ..Default::default() };
    signals.modified = names.iter().zip(&uris).filter_map(|(name, uri)| Some((name.clone(), *modified.get(uri)?))).collect();
    for dir in &dirs {
        signals.git_touched.extend(recently_committed(ide, dir).await);
    }

    let uri_of: HashMap<String, String> = names.iter().cloned().zip(uris).collect();
    let top_length = if options.include_signatures { MAX_SIGNATURE_FILES } else { PINNED_FILES };
    let (names, top, directories) = spawn_blocking(move || {
        let top: Vec<String> = rank::rank(&names, &signals).into_iter().take(top_length).map(str::to_owned).collect();
        let directories = rank::directory_map(&names);
        (names, top, directories)
    })
    .await?;
    let listed: HashSet<&String> = top.iter().collect();
    let rest: Vec<&str> = names.iter().filter(|name| !listed.contains(name)).map(String::as_str).collect();

    let mut map = Map { llm, budget: llm.context_length() as f64 * PART_OF_CONTEXT, tokens: 0, text: String::new(), is_full: false };
    map.push(if options.include_signatures { PREAMBLE_WITH_SIGNATURES } else { PREAMBLE_PATHS_ONLY });
    map.push(&directories);
    if options.include_signatures {
        for name in &top {
            if map.is_full {
                break;
            }
            let Some(uri) = uri_of.get(name) else { continue };
            map.push(&format!("{}\n", file_entry(name, &signatures_of(ide, grammars, uri).await?)));
        }
        if map.is_full {
            let hint = match path {
                "" => " Pass path (e.g. \"mm/\") on builtin_view_repo_map to zoom in.".into(),
                path => format!(" Already scoped to {path}."),
            };
            // One line over the budget, so that the model knows that there is more.
            map.text += &format!("\n[truncated: omitted {} files.{hint}]\n", rest.len());
        } else if !rest.is_empty() {
            map.push(&format!("\n# Other files ({}; omitted signatures)\n{}\n", rest.len(), rest.join("\n")));
        }
    } else {
        map.push(&format!("## Pinned\n{}\n\n", top.join("\n")));
        if !rest.is_empty() {
            map.push(&format!("{}\n", rest.join("\n")));
        }
    }

    if map.is_full {
        LOG.debug("The repo map does not fit the context of the model");
    }
    save_latest(&map.text);
    if let Some(file) = cache_file
        && let Err(error) = cache::write(&file, fingerprint, map.text.clone())
    {
        LOG.debug(format_args!("Cannot write the cached map: {error:#}"));
    }
    Ok(map.text)
}

/// The text of a map up to its token budget.
struct Map<'a> {
    llm: &'a dyn Llm,
    budget: f64,
    tokens: usize,
    text: String,
    is_full: bool,
}

impl Map<'_> {
    /// Of a text that does not fit, the last lines that do are added, and nothing after it.
    fn push(&mut self, text: &str) {
        if self.is_full {
            return;
        }
        let mut text = text;
        self.is_full = (self.tokens + self.llm.count_tokens(text)) as f64 > self.budget;
        if self.is_full {
            text = prune_lines_from_top(text, self.budget as usize - self.tokens);
        }
        self.tokens += self.llm.count_tokens(text);
        self.text += text;
    }
}

fn save_latest(map: &str) {
    if let Err(error) = std::fs::write(paths::repo_map(), map) {
        LOG.debug(format_args!("Cannot write the map: {error}"));
    }
}

fn mapped_dirs(workspace_dirs: &[String], options: &RepoMapOptions) -> Result<Vec<String>> {
    let path = options.path.as_deref().map(|path| js::trim(path).replace('\\', "/")).unwrap_or_default();
    if !matches!(path.as_str(), "" | ".")
        && let Some(workspace) = workspace_dirs.first()
    {
        return Ok(vec![uri::join(workspace, &[path.strip_prefix("./").unwrap_or(&path)])?]);
    }
    Ok(options.dir_uris.clone().unwrap_or_else(|| workspace_dirs.to_vec()))
}

/// The files of the last 80 commits, relative to the repository.
async fn recently_committed(ide: &dyn Ide, dir: &str) -> Vec<String> {
    let folder = if dir.starts_with("file://") { uri::to_path(dir).to_string_lossy().into_owned() } else { dir.to_owned() };
    match ide.subprocess("git log -n 80 --name-only --pretty=format:", Some(&folder)).await {
        Ok((output, _)) => {
            output.lines().map(|line| js::trim(line).replace('\\', "/")).filter(|line| !line.is_empty() && !line.starts_with("commit ")).collect()
        }
        Err(error) => {
            LOG.debug(format_args!("No Git log of {dir}: {error:#}"));
            Vec::new()
        }
    }
}

/// Times by URI. The map is also possible without them.
async fn modification_times(ide: &dyn Ide, uris: &[String]) -> HashMap<String, i64> {
    let mut times = HashMap::new();
    for uris in uris.chunks(FILES_PER_STATS_CALL) {
        match ide.file_stats(uris).await {
            Ok(stats) => times.extend(stats.into_iter().map(|(uri, stats)| (uri, stats.last_modified)).filter(|(_, time)| *time != 0)),
            Err(error) => LOG.debug(format_args!("No modification times: {error:#}")),
        }
    }
    times
}

/// The declarations of a file; none when it cannot be read or its language is unknown.
async fn signatures_of(ide: &dyn Ide, grammars: &Arc<Grammars>, uri: &str) -> Result<Vec<String>> {
    let contents = match ide.read_file(uri).await {
        Ok(contents) => contents,
        Err(error) => {
            LOG.debug(format_args!("Cannot read {uri}: {error:#}"));
            return Ok(Vec::new());
        }
    };
    let (grammars, uri) = (grammars.clone(), uri.to_owned());
    let signatures = spawn_blocking(move || {
        let signatures = signatures::system_signatures(&uri, &contents);
        if !signatures.is_empty() {
            return signatures;
        }
        let symbols = ast::symbols(&grammars, &uri, &contents).unwrap_or_default();
        symbols.iter().take(MAX_SIGNATURES_PER_FILE).map(symbol_signature).collect()
    });
    Ok(signatures.await?)
}

/// The first line of a declaration.
fn symbol_signature(symbol: &Symbol) -> String {
    match js::trim(symbol.content.split('\n').next().unwrap_or_default()) {
        "" => format!("{} {}", symbol.kind, symbol.name),
        line if js::len(line) > 160 => format!("{}…", js::truncate(line, 157)),
        line => line.to_owned(),
    }
}

fn file_entry(name: &str, signatures: &[String]) -> String {
    if signatures.is_empty() {
        return format!("{name}\n");
    }
    format!("{name}:\n{}\n", signatures.iter().map(|signature| format!("\t{signature}")).collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests;
