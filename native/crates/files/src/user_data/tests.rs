//! fileUserDataProvider.test.ts over the disk: the on-disk side is checked with `std::fs`, as the suite checks it
//! through the `file` provider.

use std::path::{Path, PathBuf};

use super::*;
use crate::watcher::ChangeType;
use crate::{DIRECTORY, create_file, delete, exists, read_dir, read_file, stat, write_file};

struct Setup {
    root: PathBuf,
    user_home: PathBuf,
    backup_workspace_home: PathBuf,
    fs: FileUserDataProvider,
}

fn setup(name: &str) -> Setup {
    let root = std::env::temp_dir().join(format!("files-user-data-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let user_home = root.join("User");
    let backup_workspace_home = root.join("Backups/workspaceId");
    std::fs::create_dir_all(&user_home).unwrap();
    std::fs::create_dir_all(&backup_workspace_home).unwrap();
    let fs = FileUserDataProvider::new(&user_home);
    Setup { root, user_home, backup_workspace_home, fs }
}

fn user_data(path: &Path) -> Resource {
    to_user_data_resource(&Resource::from_fs_path(path))
}

impl Setup {
    fn settings_resource(&self) -> Resource {
        user_data(&self.user_home.join("settings.json"))
    }

    fn snippets_home(&self) -> Resource {
        user_data(&self.user_home.join("snippets"))
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.user_home.join(path)).unwrap()
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn create_file_and_write_file_create_the_file() {
    let mut test = setup("create");
    let resource = test.settings_resource();
    create_file(&mut test.fs, &resource, b"{}", false).unwrap();
    assert_eq!(test.read("settings.json"), "{}");
    std::fs::remove_file(test.user_home.join("settings.json")).unwrap();
    write_file(&mut test.fs, &resource, b"{}").unwrap();
    assert_eq!(test.read("settings.json"), "{}");
}

#[test]
fn delete_file() {
    let mut test = setup("delete");
    std::fs::write(test.user_home.join("settings.json"), "").unwrap();
    let resource = test.settings_resource();
    delete(&mut test.fs, &resource, false, false).unwrap();
    assert!(!test.user_home.join("settings.json").exists());
}

#[test]
fn exists_follows_the_folder_on_disk() {
    let mut test = setup("exists-folder");
    let snippets = test.snippets_home();
    assert!(!exists(&mut test.fs, &snippets).unwrap());
    std::fs::create_dir(test.user_home.join("snippets")).unwrap();
    assert!(exists(&mut test.fs, &snippets).unwrap());
}

#[test]
fn create_file_under_folder_that_exists_or_not() {
    let mut test = setup("create-under");
    let snippets = test.snippets_home();
    create_file(&mut test.fs, &snippets.join("settings.json"), b"{}", false).unwrap();
    assert_eq!(test.read("snippets/settings.json"), "{}");
    create_file(&mut test.fs, &snippets.join("java/settings.json"), b"{}", false).unwrap();
    assert_eq!(test.read("snippets/java/settings.json"), "{}");
}

#[test]
fn resolve_folder() {
    let mut test = setup("resolve-folder");
    std::fs::create_dir(test.user_home.join("snippets")).unwrap();
    std::fs::write(test.user_home.join("snippets/settings.json"), "{}").unwrap();
    let snippets = test.snippets_home();
    assert_eq!(stat(&mut test.fs, &snippets).unwrap().file_type, DIRECTORY);
    assert_eq!(read_dir(&mut test.fs, &snippets).unwrap(), vec![("settings.json".to_owned(), crate::FILE)]);
}

#[test]
fn backup_files_read_write_and_resolve() {
    let mut test = setup("backup");
    let backup = user_data(&test.backup_workspace_home.join("backup.json"));
    std::fs::write(test.backup_workspace_home.join("backup.json"), "{}").unwrap();
    assert_eq!(read_file(&mut test.fs, &backup).unwrap(), b"{}");
    write_file(&mut test.fs, &backup, b"{a:1}").unwrap();
    assert_eq!(std::fs::read_to_string(test.backup_workspace_home.join("backup.json")).unwrap(), "{a:1}");
    assert_eq!(read_dir(&mut test.fs, &backup.dirname()).unwrap(), vec![("backup.json".to_owned(), crate::FILE)]);
    std::fs::remove_file(test.backup_workspace_home.join("backup.json")).unwrap();
    create_file(&mut test.fs, &backup, b"{}", false).unwrap();
    assert_eq!(std::fs::read_to_string(test.backup_workspace_home.join("backup.json")).unwrap(), "{}");
}

/// What `doWriteFileAtomic` leaves: a `.vsctmp` file renamed over the target replaces the file, so a hard link to it
/// keeps the old content; a plain write would change both.
#[test]
fn writes_the_profile_files_atomically() {
    let mut test = setup("atomic");
    let profile = test.user_home.join("profiles/1a2b");
    std::fs::create_dir_all(&profile).unwrap();
    for file in [test.user_home.join("settings.json"), test.user_home.join("tasks.json"), profile.join("extensions.json")] {
        std::fs::write(&file, "old").unwrap();
        let link = file.with_extension("link");
        std::fs::hard_link(&file, &link).unwrap();
        write_file(&mut test.fs, &user_data(&file), b"new").unwrap();
        assert_eq!((std::fs::read_to_string(&file).unwrap(), std::fs::read_to_string(&link).unwrap()), ("new".into(), "old".into()), "{}", file.display());
    }
    for file in [test.user_home.join("extensions.json"), test.user_home.join("snippets/settings.json")] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "old").unwrap();
        let link = file.with_extension("link");
        std::fs::hard_link(&file, &link).unwrap();
        write_file(&mut test.fs, &user_data(&file), b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "new", "{}", file.display());
    }
}

fn watching() -> (FileUserDataProvider, PathBuf, Resource) {
    let root_file = PathBuf::from("/root/User");
    let root_user_data = user_data(&root_file);
    (FileUserDataProvider::new(&root_file), root_file, root_user_data)
}

#[test]
fn file_and_file_under_folder_change_events() {
    let (mut provider, root_file, root_user_data) = watching();
    provider.watch(&root_user_data);
    for name in ["settings.json", "snippets/settings.json"] {
        for kind in [ChangeType::Added, ChangeType::Updated, ChangeType::Deleted] {
            let change = Change { path: root_file.join(name), kind };
            assert_eq!(provider.handle_file_changes(std::slice::from_ref(&change)), vec![change.clone()]);
        }
    }
    provider.unwatch(&root_user_data);
    assert_eq!(provider.handle_file_changes(&[Change { path: root_file.join("settings.json"), kind: ChangeType::Updated }]), vec![]);
}

#[test]
fn event_is_not_triggered_if_not_watched() {
    let (mut provider, root_file, root_user_data) = watching();
    let change = Change { path: root_file.join("settings.json"), kind: ChangeType::Deleted };
    assert_eq!(provider.handle_file_changes(std::slice::from_ref(&change)), vec![]);
    provider.watch(&root_user_data);
    let outside = Change { path: root_file.parent().unwrap().join("settings.json"), kind: ChangeType::Deleted };
    assert_eq!(provider.handle_file_changes(&[outside]), vec![]);
}
