// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@tree`: the names of all files (`FileTreeContextProvider.ts`).

use super::{ContextProvider, ProviderContext, describe_hidden};
use anyhow::Result;
use async_trait::async_trait;
use indexmap::IndexMap;
use knox_config::walk;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType};
use knox_util::i18n::t;
use knox_util::uri;

pub struct Tree;

#[derive(Default)]
struct Folder {
    files: Vec<String>,
    folders: IndexMap<String, Folder>,
}

impl Folder {
    fn add(&mut self, path: &str) {
        match path.split_once('/') {
            Some((folder, rest)) => self.folders.entry(folder.into()).or_default().add(rest),
            None => self.files.push(path.into()),
        }
    }

    fn write(&self, indent: usize, text: &mut String) {
        for file in &self.files {
            *text += &format!("{:indent$}{file}\n", "");
        }
        for (name, folder) in &self.folders {
            *text += &format!("{:indent$}{name}/\n", "");
            folder.write(indent + 2, text);
        }
    }
}

#[async_trait]
impl ContextProvider for Tree {
    fn description(&self) -> ContextProviderDescription {
        describe_hidden("tree", "File Tree", t("attachFileTreeListing"), ContextProviderType::Normal)
    }

    async fn items(&self, _query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let mut trees = Vec::new();
        for dir in cx.ide.workspace_dirs().await? {
            let files = walk::walk(&*cx.ide, &dir, walk::Options::default()).await;
            let (dir, mut root, mut text) = ([dir], Folder::default(), String::new());
            for file in files {
                root.add(&uri::find_in_dirs(&file, &dir)?.relative_path_or_basename);
            }
            root.write(0, &mut text);
            trees.push(text);
        }
        let content = format!("{}\n\n{}", t("fileTreeOfWorkspace"), trees.join("\n\n"));
        Ok(vec![ContextItem::new(t("fileTree"), t("fileTree"), content)])
    }
}
