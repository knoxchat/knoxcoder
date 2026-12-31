// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@file`: a file, or the names in a folder (MN-01, MN-12, `FileFolderContextProvider.ts`).

use super::{ContextProvider, ProviderContext, describe, with_file};
use anyhow::Result;
use async_trait::async_trait;
use knox_config::walk;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType, ContextSubmenuItem, FileType, Ide};
use knox_util::i18n::t;
use knox_util::log::Logger;
use knox_util::{js, uri};

const LOG: Logger = Logger("@file");

const MAX_LISTED: usize = 500;

pub struct File;

/// `isDirectoryUri`. An editor may answer for a file as for an empty folder, so the folder around it knows better.
async fn is_folder(ide: &dyn Ide, uri: &str) -> Result<bool> {
    if !ide.file_exists(uri).await? {
        return Ok(false);
    }
    let name = uri::basename(uri);
    if let Some(parent) = uri::parent(uri)
        && let Ok(entries) = ide.list_dir(parent).await
        && let Some((_, kind)) = entries.iter().find(|(entry, _)| *entry == name)
    {
        return Ok(*kind == FileType::Directory);
    }
    Ok(ide.list_dir(uri).await.is_ok())
}

async fn listing(ide: &dyn Ide, folder: &str, dirs: &[String]) -> Result<String> {
    let options = walk::Options { with_dirs: true, workspace_dirs: dirs, max_entries: MAX_LISTED + 1, ..Default::default() };
    let mut entries = walk::walk(ide, folder, options).await;
    let note = if entries.len() > MAX_LISTED { format!("\n\n(truncated, showing first {MAX_LISTED} entries)") } else { String::new() };
    entries.truncate(MAX_LISTED);
    let folder = [folder.to_string()];
    let mut names: Vec<String> = entries.iter().map(|uri| Ok(uri::find_in_dirs(uri, &folder)?.relative_path_or_basename)).collect::<Result<_>>()?;
    names.retain(|name| !name.is_empty());
    names.sort_by(|a, b| js::locale_compare(a, b));
    Ok(format!("```\n{}\n```{note}", names.join("\n")))
}

#[async_trait]
impl ContextProvider for File {
    fn description(&self) -> ContextProviderDescription {
        describe("file", "File | Folder", t("typeToSearch"), ContextProviderType::Submenu)
    }

    async fn items(&self, query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let uri = js::trim(query);
        if uri.is_empty() {
            return Ok(Vec::new());
        }
        let dirs = cx.ide.workspace_dirs().await?;
        let uri::Description { found, last_two_parts, basename } = uri::describe(uri, &dirs)?;
        let path = found.relative_path_or_basename;
        let content = if is_folder(&*cx.ide, uri).await? {
            format!("Folder listing of {path}/\n\n{}", listing(&*cx.ide, uri, &dirs).await?)
        } else {
            match cx.ide.read_file(uri).await {
                Ok(text) => format!("```{path}\n{text}\n```"),
                Err(error) => {
                    LOG.warn(format_args!("{uri} cannot be read: {error}"));
                    return Ok(Vec::new());
                }
            }
        };
        Ok(vec![with_file(ContextItem::new(basename, last_two_parts, content), uri)])
    }

    async fn submenu(&self, cx: &ProviderContext) -> Result<Vec<ContextSubmenuItem>> {
        cx.services.mentions.files_and_folders(&*cx.ide).await
    }
}
