//! `DiskFileSystemProvider` (platform/files/node/diskFileSystemProvider.ts) with the Trash of
//! `DiskFileSystemProviderClient` / Electron's `shell.trashItem`.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[cfg(unix)]
use crate::EXECUTABLE;
use crate::{DIRECTORY, FILE, FileSystem, LOCKED, Resource, Result, SYMBOLIC_LINK, Stat};
use crate::{FILE_EXISTS, FILE_IS_A_DIRECTORY, FILE_NOT_A_DIRECTORY, FILE_NOT_FOUND, NO_PERMISSIONS, UNAVAILABLE, UNKNOWN, provider_error};

/// diskFileSystemProviderClient.ts on macOS: FileReadWrite, FileOpenReadWriteClose, FileReadStream, FileFolderCopy,
/// FileWriteUnlock, FileAtomicRead/Write/Delete, FileClone, FileRealpath, FileAppend, Trash. CASE_SENSITIVITY folds in
/// PathCaseSensitive on Linux so every reader of this constant, not just Disk, advertises it (#631).
pub const CAPABILITIES: u32 = 2 | 4 | 16 | 8 | (1 << 13) | (1 << 14) | (1 << 15) | (1 << 16) | (1 << 17) | (1 << 18) | (1 << 19) | (1 << 12) | CASE_SENSITIVITY;

/// diskFileSystemProvider.ts adds PathCaseSensitive on Linux, whose file system is case sensitive. Without it a
/// rename that only changes a name's case is taken for the same path and silently replaces the existing target (#631).
/// Folded into CAPABILITIES above so Providers and FileUserDataProvider, which the explorer's edits go through, report
/// it too; macOS and Windows keep the base set.
#[cfg(target_os = "linux")]
const CASE_SENSITIVITY: u32 = crate::PATH_CASE_SENSITIVE;
#[cfg(not(target_os = "linux"))]
const CASE_SENSITIVITY: u32 = 0;

/// The `file` scheme only.
pub struct Disk;

/// `toFileSystemProviderError` of an errno exception, with Node's message (`ENOENT: no such file or directory, stat '/a'`).
pub(crate) fn io_error(err: std::io::Error, syscall: &str, path: &Path) -> crate::FileError {
    let errno = if cfg!(windows) { windows_errno(&err) } else { err.raw_os_error() };
    let (code, name, text) = match errno {
        Some(2) => ("ENOENT", FILE_NOT_FOUND, "no such file or directory"),
        Some(21) => ("EISDIR", FILE_IS_A_DIRECTORY, "illegal operation on a directory"),
        Some(20) => ("ENOTDIR", FILE_NOT_A_DIRECTORY, "not a directory"),
        Some(17) => ("EEXIST", FILE_EXISTS, "file already exists"),
        Some(1) => ("EPERM", NO_PERMISSIONS, "operation not permitted"),
        Some(13) => ("EACCES", NO_PERMISSIONS, "permission denied"),
        Some(66) => ("ENOTEMPTY", UNKNOWN, "directory not empty"),
        _ => return provider_error(UNKNOWN, format!("{err}, {syscall} '{}'", path.display())),
    };
    provider_error(name, format!("{code}: {text}, {syscall} '{}'", path.display()))
}

/// The errno libuv's `uv_translate_sys_error` gives a Win32 error, as the numbers `io_error` matches: a missing
/// parent (`ERROR_PATH_NOT_FOUND`) is ENOENT too, access denied is EPERM.
fn windows_errno(err: &std::io::Error) -> Option<i32> {
    Some(match err.kind() {
        ErrorKind::NotFound => 2,
        ErrorKind::IsADirectory => 21,
        ErrorKind::NotADirectory => 20,
        ErrorKind::AlreadyExists => 17,
        ErrorKind::PermissionDenied => 1,
        ErrorKind::DirectoryNotEmpty => 66,
        _ => return None,
    })
}

/// The resource's path, refused as diskFileSystemProvider.ts `toFileSystemProviderError` reports Node's
/// `ERR_UNC_HOST_NOT_ALLOWED` when its UNC host is not allowed. On Windows its `fsPath`: an extension's `URI.file`
/// is `/c:/a` or has an authority, the port's own resources hold the path as opened, and `fsPath` reads both.
fn path(resource: &Resource) -> Result<PathBuf> {
    let path = fs_path(resource);
    crate::unc::check_unc_access(&path).map_err(|err| provider_error(UNKNOWN, crate::unc::provider_message(&err)))?;
    Ok(path)
}

/// `SymlinkSupport.stat`: follows a link and marks it; `ctime` is the birth time.
pub fn stat_path(path: &Path) -> Result<Stat> {
    let link = std::fs::symlink_metadata(path).map_err(|err| io_error(err, "lstat", path))?;
    let is_link = link.file_type().is_symlink();
    let (metadata, dangling) = match is_link {
        true => match std::fs::metadata(path) {
            Ok(target) => (target, false),
            Err(err) if err.kind() == ErrorKind::NotFound => (link, true),
            Err(err) => return Err(io_error(err, "stat", path)),
        },
        false => (link, false),
    };
    let mut file_type = match (dangling, metadata.is_dir(), metadata.is_file()) {
        (true, _, _) => 0,
        (false, true, _) => DIRECTORY,
        (false, false, true) => FILE,
        _ => 0,
    };
    if is_link {
        file_type |= SYMBOLIC_LINK;
    }
    let permissions = permissions(&metadata);
    let millis = |time: std::io::Result<SystemTime>| time.ok().and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok()).map_or(0, |since| since.as_millis() as u64);
    Ok(Stat { file_type, ctime: millis(metadata.created()), mtime: millis(metadata.modified()), size: metadata.len(), permissions })
}

#[cfg(unix)]
fn permissions(metadata: &std::fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    let mode = metadata.permissions().mode();
    let mut permissions = None;
    if write_locked(metadata) {
        permissions = Some(LOCKED);
    }
    if mode & 0o111 != 0 {
        permissions = Some(permissions.unwrap_or(0) | EXECUTABLE);
    }
    permissions
}

/// libuv maps only the read-only attribute into `mode`, and Node's `S_IX*` are undefined on win32: never Executable.
#[cfg(windows)]
fn permissions(metadata: &std::fs::Metadata) -> Option<u32> {
    write_locked(metadata).then_some(LOCKED)
}

/// diskFileSystemProvider.ts `stat`'s Locked: no owner write bit, on Windows the read-only attribute.
pub fn write_locked(metadata: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    return std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o200 == 0;
    #[cfg(windows)]
    return metadata.permissions().readonly();
}

/// `writeFile`'s checks of the `create` and `overwrite` options.
/// A `file` resource's path on disk (`path` without the UNC check).
pub fn fs_path(resource: &Resource) -> PathBuf {
    match cfg!(windows) {
        true => PathBuf::from(config::uri::fs_path(&resource.scheme, &resource.authority, &resource.path)),
        false => PathBuf::from(&resource.path),
    }
}

pub(crate) fn validate_write(file: &Path, create: bool, overwrite: bool) -> Result<()> {
    match (file.exists(), overwrite, create) {
        (true, false, _) => Err(provider_error(FILE_EXISTS, "File already exists")),
        (false, _, false) => Err(provider_error(FILE_NOT_FOUND, "File does not exist")),
        _ => Ok(()),
    }
}

/// `validateMoveCopy`: the source must exist; an existing target needs `overwrite` and is deleted first unless both are files.
fn validate_move_copy(from: &Path, to: &Path, copy: bool, overwrite: bool) -> Result<Stat> {
    let Ok(from_stat) = stat_path(from) else { return Err(provider_error(FILE_NOT_FOUND, "File to move/copy does not exist")) };
    if from.to_string_lossy().to_lowercase() == to.to_string_lossy().to_lowercase() {
        if copy {
            return Err(provider_error(FILE_EXISTS, "File cannot be copied to same path with different path case"));
        }
        return Ok(from_stat);
    }
    let Ok(to_stat) = stat_path(to) else { return Ok(from_stat) };
    if !overwrite {
        return Err(provider_error(FILE_EXISTS, "File at target already exists and thus will not be moved/copied to unless overwrite is specified"));
    }
    if from_stat.file_type & FILE == 0 || to_stat.file_type & FILE == 0 {
        Disk.delete(&Resource::file(to.to_string_lossy()), true, false)?;
    }
    Ok(from_stat)
}

/// pfs.ts `copy` with `preserveSymlinks`: links are recreated, not followed.
fn copy_entry(source: &Path, target: &Path) -> Result<()> {
    let metadata = std::fs::symlink_metadata(source).map_err(|err| io_error(err, "lstat", source))?;
    if metadata.file_type().is_symlink() {
        let link = std::fs::read_link(source).map_err(|err| io_error(err, "readlink", source))?;
        return symlink(&link, source, target).map_err(|err| io_error(err, "symlink", target));
    }
    if !metadata.is_dir() {
        return std::fs::copy(source, target).map(|_| ()).map_err(|err| io_error(err, "copyfile", source));
    }
    match std::fs::create_dir(target) {
        Err(err) if err.kind() != ErrorKind::AlreadyExists => return Err(io_error(err, "mkdir", target)),
        _ => {}
    }
    std::fs::set_permissions(target, metadata.permissions()).map_err(|err| io_error(err, "chmod", target))?;
    for entry in std::fs::read_dir(source).map_err(|err| io_error(err, "scandir", source))?.flatten() {
        copy_entry(&entry.path(), &target.join(entry.file_name()))?;
    }
    Ok(())
}

#[cfg(unix)]
fn symlink(link: &Path, _source: &Path, target: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(link, target)
}

#[cfg(unix)]
const O_NONBLOCK: i32 = if cfg!(target_os = "linux") { 0o4000 } else { 0x4 };

/// diskFileSystemProvider.ts `openFileForRead` and `NamedPipe.readAll`: opened non-blocking, so a pipe without a writer
/// does not block the open; a read with the writer open but no data yet is waited on (10ms, doubling to 100ms) until
/// `cancelled`. The end of the pipe before any data fails, as a pipe that never had a writer cannot be told apart.
#[cfg(unix)]
fn read_named_pipe(file: &Path, cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let mut pipe = std::fs::OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open(file).map_err(|err| io_error(err, "open", file))?;
    let mut content = Vec::new();
    let mut chunk = vec![0; 64 * 1024];
    let mut retry_delay = 10;
    loop {
        if cancelled() {
            return Err(crate::plain_error("Canceled"));
        }
        match pipe.read(&mut chunk) {
            Ok(0) if content.is_empty() => return Err(provider_error(UNAVAILABLE, "Named pipe has no data and no writer")),
            Ok(0) => return Ok(content),
            Ok(count) => {
                content.extend_from_slice(&chunk[..count]);
                retry_delay = 10;
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(retry_delay));
                retry_delay = (retry_delay * 2).min(100);
            }
            Err(err) => return Err(io_error(err, "read", file)),
        }
    }
}

/// diskFileSystemProvider.ts `openFileForWrite` and `NamedPipe.write`: opening a named pipe waits for a reader, so it
/// opens non-blocking and fails at once without one; a full pipe is waited on (10ms, doubling to 100ms), never retried
/// from the start, as data that reached the pipe cannot be taken back.
#[cfg(unix)]
fn write_named_pipe(file: &Path, content: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    const ENXIO: i32 = 6;
    let opened = std::fs::OpenOptions::new().write(true).custom_flags(O_NONBLOCK).open(file);
    let mut pipe = match opened {
        Ok(pipe) => pipe,
        Err(err) if err.raw_os_error() == Some(ENXIO) => return Err(provider_error(UNAVAILABLE, "Named pipe has no reader")),
        Err(err) => return Err(io_error(err, "open", file)),
    };
    let mut written = 0;
    let mut retry_delay = 10;
    while written < content.len() {
        match pipe.write(&content[written..]) {
            Ok(count) => {
                written += count;
                retry_delay = 10;
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(retry_delay));
                retry_delay = (retry_delay * 2).min(100);
            }
            Err(err) => return Err(io_error(err, "write", file)),
        }
    }
    Ok(())
}

/// Node's `fs.symlink` without a type on Windows: a directory link when the target is a directory.
#[cfg(windows)]
fn symlink(link: &Path, source: &Path, target: &Path) -> std::io::Result<()> {
    match std::fs::metadata(source).is_ok_and(|metadata| metadata.is_dir()) {
        true => std::os::windows::fs::symlink_dir(link, target),
        false => std::os::windows::fs::symlink_file(link, target),
    }
}

impl FileSystem for Disk {
    fn capabilities(&mut self, scheme: &str) -> Option<u32> {
        (scheme == "file").then_some(CAPABILITIES)
    }

    fn stat(&mut self, resource: &Resource) -> Result<Stat> {
        stat_path(&path(resource)?)
    }

    /// Links report their target's type; entries that fail to stat are left out.
    fn read_dir(&mut self, resource: &Resource) -> Result<Vec<(String, u32)>> {
        let folder = &path(resource)?;
        let entries = std::fs::read_dir(folder).map_err(|err| io_error(err, "scandir", folder))?;
        let mut children = Vec::new();
        for entry in entries.flatten() {
            let Ok(child) = stat_path(&entry.path()) else { continue };
            children.push((entry.file_name().to_string_lossy().into_owned(), child.file_type));
        }
        Ok(children)
    }

    /// `openFileForRead`: a folder or anything but a regular file or a named pipe is refused.
    fn read_file(&mut self, resource: &Resource, cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>> {
        let file = &path(resource)?;
        let metadata = std::fs::metadata(file).map_err(|err| io_error(err, "open", file))?;
        if metadata.is_dir() {
            return Err(provider_error(FILE_IS_A_DIRECTORY, "File is a directory"));
        }
        #[cfg(unix)]
        if std::os::unix::fs::FileTypeExt::is_fifo(&metadata.file_type()) {
            return read_named_pipe(file, cancelled);
        }
        #[cfg(not(unix))]
        let _ = cancelled;
        if !metadata.is_file() {
            return Err(provider_error(UNAVAILABLE, "File is not a regular file"));
        }
        std::fs::read(file).map_err(|err| io_error(err, "read", file))
    }

    fn write_file(&mut self, resource: &Resource, content: &[u8], create: bool, overwrite: bool) -> Result<()> {
        let file = &path(resource)?;
        validate_write(file, create, overwrite)?;
        #[cfg(unix)]
        if std::fs::metadata(file).is_ok_and(|metadata| std::os::unix::fs::FileTypeExt::is_fifo(&metadata.file_type())) {
            return write_named_pipe(file, content);
        }
        std::fs::write(file, content).map_err(|err| io_error(err, "open", file))
    }

    fn mkdir(&mut self, resource: &Resource) -> Result<()> {
        let folder = &path(resource)?;
        std::fs::create_dir(folder).map_err(|err| io_error(err, "mkdir", folder))
    }

    /// `use_trash` moves the item to the Trash as Electron's `shell.trashItem` (NSFileManager `trashItemAtURL`;
    /// on Linux the freedesktop.org trash, as GIO's `g_file_trash` that Electron calls there).
    fn delete(&mut self, resource: &Resource, recursive: bool, use_trash: bool) -> Result<()> {
        let target = &path(resource)?;
        if use_trash {
            #[cfg_attr(not(target_os = "macos"), allow(unused_mut, reason = "only macOS sets a delete method"))]
            let mut context = trash::TrashContext::default();
            #[cfg(target_os = "macos")]
            trash::macos::TrashContextExtMacos::set_delete_method(&mut context, trash::macos::DeleteMethod::NsFileManager);
            return context.delete(target).map_err(|err| provider_error(UNKNOWN, err.to_string()));
        }
        let is_dir = std::fs::symlink_metadata(target).is_ok_and(|metadata| metadata.is_dir());
        let removed = match (is_dir, recursive) {
            (true, true) => std::fs::remove_dir_all(target),
            (true, false) => std::fs::remove_dir(target),
            (false, _) => std::fs::remove_file(target),
        };
        removed.map_err(|err| io_error(err, if is_dir { "rmdir" } else { "unlink" }, target))
    }

    fn rename(&mut self, from: &Resource, to: &Resource, overwrite: bool) -> Result<()> {
        let (from, to) = (&path(from)?, &path(to)?);
        if from == to {
            return Ok(());
        }
        validate_move_copy(from, to, false, overwrite)?;
        std::fs::rename(from, to).map_err(|err| io_error(err, "rename", from))
    }

    fn copy(&mut self, from: &Resource, to: &Resource, overwrite: bool) -> Result<()> {
        let (from, to) = (&path(from)?, &path(to)?);
        if from == to {
            return Ok(());
        }
        validate_move_copy(from, to, true, overwrite)?;
        copy_entry(from, to)
    }
}

/// The working copy file service with no participants and the setting defaults, for operations that run
/// without an extension host.
impl crate::operations::WorkingCopyFiles for Disk {
    fn participate(&mut self, _: crate::operations::FileOperation, _: &[crate::operations::SourceTarget], _: crate::operations::UndoInfo) {}

    fn did_run(&mut self, _: crate::operations::FileOperation, _: &[crate::operations::SourceTarget]) {}

    fn enable_trash(&mut self) -> bool {
        true
    }

    fn empty_file(&mut self, _: &Resource) -> Vec<u8> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_reader_of_the_constant_gets_case_sensitivity_on_linux() {
        // Providers (the explorer's edits in a normal window) and FileUserDataProvider both report
        // CAPABILITIES, so the bit has to live in the constant, not only in Disk::capabilities (#631).
        let in_constant = CAPABILITIES & crate::PATH_CASE_SENSITIVE != 0;
        assert_eq!(in_constant, cfg!(target_os = "linux"));
    }
}
