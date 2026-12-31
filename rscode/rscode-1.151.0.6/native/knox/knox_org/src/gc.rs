// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the Department can throw away without losing evidence (`gc.ts`, ORG-123): the checkouts of finished tickets, rounds and patches
//! that nothing needs, and free pages of the store. The current head of every change request stays, and so does every event.

use crate::department::Department;
use crate::rounds::{LANDED_ROUNDS_KEPT, trim};
use crate::store::OrgStore;
use crate::types::*;
use anyhow::Result;
use knox_util::js;
use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use tokio::task::spawn_blocking;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Collected {
    pub worktrees: Vec<String>,
    /// The names of the patch files.
    pub patches: Vec<String>,
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub free_pages: i64,
}

/// The size of the store with its log.
pub fn store_bytes(store: &OrgStore) -> u64 {
    let size = |file: &Path| fs::metadata(file).map_or(0, |file| file.len());
    let mut log = store.info.path.clone().into_os_string();
    log.push("-wal");
    size(&store.info.path) + size(Path::new(&log))
}

/// Deletes the patches that no change request points at any more: each new head writes one.
fn collect_patches(store: &OrgStore) -> Result<Vec<String>> {
    let needed: HashSet<PathBuf> = store.all::<ChangeRequest>()?.into_iter().filter_map(|change| Some(std::path::absolute(change.patch_path?).ok()?)).collect();
    let entries = match fs::read_dir(store.dir().join("patches")) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut patches = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if re!(r"^CR-\d+-[0-9a-f]{12}\.patch$").is_match(&name) && !needed.contains(&std::path::absolute(entry.path())?) {
            fs::remove_file(entry.path())?;
            patches.push(name);
        }
    }
    patches.sort_by(|a, b| js::compare(a, b));
    Ok(patches)
}

/// Drops the rounds that nothing needs, and gives the size of the store before.
fn collect_rounds(store: &OrgStore) -> Result<u64> {
    let bytes = store_bytes(store);
    let landed: HashSet<String> = store.in_states::<ChangeRequest>(&["landed"])?.into_iter().map(|change| change.ticket_id).collect();
    for ticket in store.in_states::<Ticket>(&["landed", "accepted", "done", "cancelled"])? {
        let keep = match ticket.state {
            _ if landed.contains(&ticket.id) => LANDED_ROUNDS_KEPT,
            TicketState::Cancelled => 0,
            _ => continue,
        };
        trim(&store.dir().join("trees"), &ticket.id, keep)?;
    }
    Ok(bytes)
}

pub async fn collect(department: &Department) -> Result<Collected> {
    let store = department.store.clone();
    // Before the checkouts, so that contents which only old rounds named go with them (ORG-193).
    let bytes_before = spawn_blocking(move || collect_rounds(&store)).await??;
    let mut worktrees = Vec::new();
    for site in department.sites() {
        worktrees.extend(site.ports.trees.collect(&site.store).await?);
    }
    let store = department.store.clone();
    let rest = move || {
        let patches = collect_patches(&store)?;
        let (_, free_pages) = store.compact()?;
        Ok(Collected { worktrees, patches, bytes_before, bytes_after: store_bytes(&store), free_pages })
    };
    spawn_blocking(rest).await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::patch_path;
    use crate::store::By;
    use crate::testing::{TestDepartment, put_reviewed, strings};
    use crate::trees::TicketTrees;

    #[tokio::test]
    async fn only_what_nothing_needs_goes() {
        let department = TestDepartment::new();
        let store = department.store.clone();
        let change = put_reviewed(&department, 1, TicketState::Done, &["src/a.ts"]);
        put_reviewed(&department, 2, TicketState::Cancelled, &["src/a.ts"]);
        department.trees.open(&department.ticket("KX-2").unwrap()).await.unwrap();
        let (head, old) = (patch_path(&store, "CR-1", &change.head_diff_hash), patch_path(&store, "CR-1", &"0".repeat(64)));
        fs::create_dir_all(head.parent().unwrap()).unwrap();
        fs::create_dir_all(store.dir().join("trees/lanes")).unwrap();
        for file in [&head, &old, &head.with_file_name("notes.patch"), &store.dir().join("trees/lanes/KX-2.json")] {
            fs::write(file, "{}").unwrap();
        }
        let path = Some(head.to_string_lossy().into_owned());
        store.put(&ChangeRequest { patch_path: path, state: ChangeRequestState::Landed, ..change }, By::new("release")).unwrap();
        let lane = r#"{"version":1,"ticketId":"KX-2","last":1,"rounds":[]}"#;
        fs::write(store.dir().join("trees/lanes/KX-2.json"), lane).unwrap();
        let collected = collect(&department).await.unwrap();
        assert!(!store.dir().join("trees/lanes/KX-2.json").exists());
        assert_eq!((collected.worktrees, collected.patches), (strings(&["KX-2"]), strings(&["CR-1-000000000000.patch"])));
        assert!(head.exists() && head.with_file_name("notes.patch").exists() && !old.exists());
        assert_eq!(collected.free_pages, 0);
        assert!(collected.bytes_before > 0 && collected.bytes_after > 0);
    }
}
