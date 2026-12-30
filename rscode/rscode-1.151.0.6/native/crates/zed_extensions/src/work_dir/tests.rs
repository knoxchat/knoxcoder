use std::io::Write;

use super::{FileKind, confined_path, unpack};
use crate::tests::TempDir;

#[test]
fn a_path_stays_inside_its_root_lexically_and_through_links() {
    let root = TempDir::new("confined");
    let outside = TempDir::new("outside");
    let work = &root.0;
    assert_eq!(confined_path(work, "server/bin").unwrap(), work.join("server/bin"));
    assert_eq!(confined_path(work, "./a/../b").unwrap(), work.join("b"));
    assert_eq!(confined_path(work, &work.join("c").to_string_lossy()).unwrap(), work.join("c"));
    for escape in ["../x", "a/../../x", "/etc/passwd"] {
        assert!(confined_path(work, escape).is_err(), "{escape}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside.0, work.join("link")).unwrap();
        assert!(confined_path(work, "link/file").is_err());
        std::os::unix::fs::symlink(work.join("b"), work.join("inner")).unwrap();
        std::fs::create_dir(work.join("b")).unwrap();
        assert_eq!(confined_path(work, "inner/file").unwrap(), work.join("inner/file"));
    }
}

#[test]
fn every_download_kind_unpacks_into_its_target() {
    let folder = TempDir::new("unpack");
    let file = folder.0.join("plain/file");
    unpack(b"plain", FileKind::Uncompressed, &file).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"plain");

    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzip.write_all(b"unzipped").unwrap();
    let gzip = gzip.finish().unwrap();
    unpack(&gzip, FileKind::Gzip, &folder.0.join("gz/file")).unwrap();
    assert_eq!(std::fs::read(folder.0.join("gz/file")).unwrap(), b"unzipped");

    let mut tar = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(3);
    header.set_mode(0o755);
    header.set_cksum();
    tar.append_data(&mut header, "bin/tool", &b"abc"[..]).unwrap();
    let mut tar_gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    tar_gz.write_all(&tar.into_inner().unwrap()).unwrap();
    unpack(&tar_gz.finish().unwrap(), FileKind::GzipTar, &folder.0.join("tar")).unwrap();
    assert_eq!(std::fs::read(folder.0.join("tar/bin/tool")).unwrap(), b"abc");

    let zip = exthost::zip::write_stored(&[("dir/", &b""[..]), ("dir/inside.txt", &b"zipped"[..])]);
    unpack(&zip, FileKind::Zip, &folder.0.join("zip")).unwrap();
    assert_eq!(std::fs::read(folder.0.join("zip/dir/inside.txt")).unwrap(), b"zipped");

    assert_eq!(unpack(b"", FileKind::Bzip2, &folder.0.join("bz")), Err("bzip2 downloads are not supported".to_owned()));
}

#[test]
fn an_archive_entry_leaving_the_target_fails_the_download() {
    let folder = TempDir::new("escape");
    let zip = exthost::zip::write_stored(&[("../escaped.txt", &b"x"[..])]);
    assert!(unpack(&zip, FileKind::Zip, &folder.0.join("zip")).is_err());
    assert!(!folder.0.join("escaped.txt").exists());
}
