//! Reads a gzip tar archive, the package of a Zed extension (zed: crates/extension_host `install_extension`, which
//! unpacks it with async-tar). Every entry is checked before anything is written: a path that leaves the package, a
//! path beneath a symbolic link, a link whose target leaves the package, a hard link and a device refuse the archive.
//! Limit the total inflated data retained before extraction, including multi-file packages.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, bail};

#[derive(Debug)]
enum Kind {
    Directory,
    File { data: Vec<u8>, executable: bool },
    Symlink(PathBuf),
}

#[derive(Debug)]
struct Entry {
    path: PathBuf,
    kind: Kind,
}

/// The entries of an archive, checked.
#[derive(Debug)]
pub struct Package {
    entries: Vec<Entry>,
}

impl Package {
    pub fn open(bytes: &[u8]) -> anyhow::Result<Package> {
        Self::open_with_limit(bytes, 512 << 20)
    }

    fn open_with_limit(bytes: &[u8], mut remaining: u64) -> anyhow::Result<Package> {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
        let mut entries = Vec::new();
        for entry in archive.entries().context("reading the package")? {
            let mut entry = entry.context("reading the package")?;
            let raw_path = entry.path()?.into_owned();
            let path = normalize(&raw_path)?;
            let kind = match entry.header().entry_type() {
                tar::EntryType::Directory => Kind::Directory,
                tar::EntryType::Regular | tar::EntryType::Continuous => {
                    remaining = remaining.checked_sub(entry.size()).context("The unpacked archive exceeds the size limit.")?;
                    let mut data = Vec::new();
                    entry.read_to_end(&mut data).with_context(|| format!("reading {}", raw_path.display()))?;
                    Kind::File { data, executable: entry.header().mode().is_ok_and(|mode| mode & 0o111 != 0) }
                }
                tar::EntryType::Symlink => Kind::Symlink(entry.link_name()?.context("a symbolic link without a target")?.into_owned()),
                tar::EntryType::XGlobalHeader => continue,
                other => bail!("The package entry {} is a {other:?}, which a package may not hold.", raw_path.display()),
            };
            if path.as_os_str().is_empty() {
                continue;
            }
            entries.push(Entry { path, kind });
        }
        check_links(&entries)?;
        Ok(Package { entries })
    }

    /// The contents of the file at `path`, relative to the package's root.
    pub fn file(&self, path: &str) -> Option<&[u8]> {
        self.entries.iter().find_map(|entry| match &entry.kind {
            Kind::File { data, .. } if entry.path == Path::new(path) => Some(data.as_slice()),
            _ => None,
        })
    }

    /// Every file with its contents. A symbolic link to a file of the package has the contents of that file.
    pub fn files(&self) -> impl Iterator<Item = (&Path, &[u8])> {
        self.entries.iter().filter_map(move |entry| match &entry.kind {
            Kind::File { data, .. } => Some((entry.path.as_path(), data.as_slice())),
            Kind::Symlink(link) => Some((entry.path.as_path(), self.file(entry.path.parent()?.join(link).to_str()?)?)),
            Kind::Directory => None,
        })
    }

    /// Installed extensions contain regular files and directories only. Downloaded tools can also
    /// contain internal links, so this check belongs to the extension installer.
    pub(crate) fn check_extension(&self) -> anyhow::Result<()> {
        for entry in &self.entries {
            if matches!(entry.kind, Kind::Symlink(_)) {
                bail!("A Zed extension cannot contain a symbolic link.");
            }
        }
        Ok(())
    }

    /// Writes the package into `folder`: directories and files first, then the symbolic links. Nothing is written
    /// through a symbolic link that leads out of `folder` (`inside`).
    pub fn extract(&self, folder: &Path) -> anyhow::Result<()> {
        std::fs::create_dir_all(folder)?;
        let folder = &folder.canonicalize()?;
        for entry in &self.entries {
            match &entry.kind {
                Kind::Directory => {
                    crate::inside::folder(folder, &entry.path)?;
                }
                Kind::File { data, executable } => {
                    let target = crate::inside::file(folder, &entry.path)?;
                    std::fs::write(&target, data)?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(if *executable { 0o755 } else { 0o644 }))?;
                    }
                    #[cfg(not(unix))]
                    let _ = executable;
                }
                Kind::Symlink(_) => {}
            }
        }
        for entry in &self.entries {
            let Kind::Symlink(link) = &entry.kind else { continue };
            let target = crate::inside::file(folder, &entry.path)?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(link, &target)?;
            #[cfg(windows)]
            match target.parent().unwrap_or(folder).join(link).is_dir() {
                true => std::os::windows::fs::symlink_dir(link, &target)?,
                false => std::os::windows::fs::symlink_file(link, &target)?,
            }
        }
        Ok(())
    }
}

/// The entry's path relative to the package's root, without `.` components; one that is absolute or climbs out is
/// refused.
fn normalize(path: &Path) -> anyhow::Result<PathBuf> {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => normal.push(part),
            Component::ParentDir | Component::Prefix(_) | Component::RootDir => bail!("The package entry {} leaves the package.", path.display()),
        }
    }
    Ok(normal)
}

/// No entry lies beneath a symbolic link, and every link stays inside the package without passing through
/// another link on its way up.
fn check_links(entries: &[Entry]) -> anyhow::Result<()> {
    let links: HashSet<&Path> = entries.iter().filter(|entry| matches!(entry.kind, Kind::Symlink(_))).map(|entry| entry.path.as_path()).collect();
    for entry in entries {
        if entry.path.ancestors().skip(1).any(|ancestor| links.contains(ancestor)) {
            bail!("The package entry {} lies beneath a symbolic link.", entry.path.display());
        }
        let Kind::Symlink(link) = &entry.kind else { continue };
        let escapes = || anyhow::anyhow!("The symbolic link {} points outside the package.", entry.path.display());
        let mut resolved = entry.path.parent().map(Path::to_path_buf).unwrap_or_default();
        for component in link.components() {
            match component {
                Component::CurDir => {}
                Component::Normal(part) => resolved.push(part),
                Component::ParentDir => {
                    if links.contains(resolved.as_path()) || !resolved.pop() {
                        return Err(escapes());
                    }
                }
                Component::Prefix(_) | Component::RootDir => return Err(escapes()),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
