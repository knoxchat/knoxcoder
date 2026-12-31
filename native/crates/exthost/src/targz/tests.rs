use super::*;
use crate::stores::test_support::{TarEntry, tar_gz, zed_package};

fn temp(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("targz-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    folder
}

fn refusal(entries: &[TarEntry]) -> String {
    format!("{:#}", Package::open(&tar_gz(entries)).unwrap_err())
}

#[test]
fn extracts_a_zed_package() {
    let package = Package::open(&zed_package("toml", "1.1.0")).unwrap();
    assert!(String::from_utf8_lossy(package.file("extension.toml").unwrap()).contains("id = \"toml\""));
    let folder = temp("extract");
    package.extract(&folder).unwrap();
    assert!(folder.join("extension.toml").is_file());
    assert_eq!(std::fs::read(folder.join("grammars/grammar.wasm")).unwrap(), b"\0asm");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(folder.join("bin/run.sh")).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(std::fs::metadata(folder.join("extension.toml")).unwrap().permissions().mode() & 0o777, 0o644);
    }
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn refuses_a_path_that_leaves_the_package() {
    assert_eq!(refusal(&[TarEntry::File("../escape", b"x", 0o644)]), "The package entry ../escape leaves the package.");
    assert_eq!(refusal(&[TarEntry::File("./a/../../escape", b"x", 0o644)]), "The package entry ./a/../../escape leaves the package.");
    assert_eq!(refusal(&[TarEntry::File("/etc/escape", b"x", 0o644)]), "The package entry /etc/escape leaves the package.");
}

#[test]
fn refuses_links_that_leave_the_package() {
    assert_eq!(refusal(&[TarEntry::Symlink("./up", "../outside")]), "The symbolic link up points outside the package.");
    assert_eq!(refusal(&[TarEntry::Symlink("./root", "/etc")]), "The symbolic link root points outside the package.");
    assert_eq!(refusal(&[TarEntry::Symlink("./a", "sub"), TarEntry::Symlink("./b", "a/../..")]), "The symbolic link b points outside the package.");
    assert_eq!(refusal(&[TarEntry::Symlink("./link", "."), TarEntry::File("./link/file", b"x", 0o644)]), format!("The package entry {} lies beneath a symbolic link.", Path::new("link").join("file").display()));
    assert_eq!(refusal(&[TarEntry::HardLink("./hard", "/etc/passwd")]), "The package entry ./hard is a Link, which a package may not hold.");
}

#[test]
fn keeps_a_link_inside_the_package() {
    let package = Package::open(&tar_gz(&[TarEntry::File("./languages/toml/config.toml", b"name = \"TOML\"", 0o644), TarEntry::Symlink("./languages/alias", "toml/../toml")])).unwrap();
    assert!(package.check_extension().is_err());
    let folder = temp("link");
    package.extract(&folder).unwrap();
    #[cfg(unix)]
    assert_eq!(std::fs::read_to_string(folder.join("languages/alias/config.toml")).unwrap(), "name = \"TOML\"");
    std::fs::remove_dir_all(&folder).unwrap();
}

#[cfg(unix)]
#[test]
fn writes_nothing_through_a_link_on_the_disk_that_leads_out() {
    let folder = temp("disk-link");
    let outside = temp("disk-link-outside");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, folder.join("lib")).unwrap();
    let package = Package::open(&tar_gz(&[TarEntry::File("./lib/escape", b"x", 0o644)])).unwrap();
    let error = format!("{:#}", package.extract(&folder).unwrap_err());
    assert!(error.ends_with(&format!("lib leads outside {}.", folder.canonicalize().unwrap().display())), "{error}");
    assert!(!outside.join("escape").exists());
    let linked = Package::open(&tar_gz(&[TarEntry::Directory("./sub"), TarEntry::Symlink("./link", "sub")])).unwrap();
    let inner = folder.join("inner");
    linked.extract(&inner).unwrap();
    let file = Package::open(&tar_gz(&[TarEntry::File("./link/file", b"through the link", 0o644)])).unwrap();
    file.extract(&inner).unwrap();
    assert_eq!(std::fs::read_to_string(inner.join("sub/file")).unwrap(), "through the link");
    std::fs::remove_dir_all(&folder).unwrap();
    std::fs::remove_dir_all(&outside).unwrap();
}

#[test]
fn the_unpacked_limit_counts_all_files() {
    let bytes = tar_gz(&[TarEntry::File("first", b"123", 0o644), TarEntry::File("second", b"456", 0o644)]);
    assert!(Package::open_with_limit(&bytes, 6).is_ok());
    assert_eq!(Package::open_with_limit(&bytes, 5).unwrap_err().to_string(), "The unpacked archive exceeds the size limit.");
}
