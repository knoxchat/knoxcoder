// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the system allows this process.

/// Raises how many files this process may have open to the most that the system allows, as Node does when it starts (`PlatformInit` in
/// `node.cc`), and so 2.x. macOS gives an app 256, which a few agents with their databases and commands use up. The programs that this
/// process starts inherit it.
#[cfg(unix)]
pub fn raise_open_files() {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let limit = getrlimit(Resource::Nofile);
    let Some(mut low) = limit.current else { return };
    let is_allowed = |files| setrlimit(Resource::Nofile, Rlimit { current: Some(files), ..limit }).is_ok();
    let mut high = limit.maximum.unwrap_or(1 << 20);
    if low >= high || is_allowed(high) {
        return;
    }
    // macOS can say that there is no maximum and refuse what is above its own.
    while low + 1 < high {
        let middle = low + (high - low) / 2;
        if is_allowed(middle) { low = middle } else { high = middle }
    }
}

/// Windows has no such limit.
#[cfg(not(unix))]
pub fn raise_open_files() {}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Command;

    /// In a process of its own, which starts with the limit of macOS.
    #[test]
    fn an_app_may_open_more_than_256_files() {
        const NAME: &str = "limits::tests::an_app_may_open_more_than_256_files";
        let current = || rustix::process::getrlimit(rustix::process::Resource::Nofile).current;
        if std::env::var_os("KNOX_TEST_LIMIT").is_some() {
            assert_eq!(current(), Some(256));
            raise_open_files();
            assert!(current().is_none_or(|files| files >= 4096), "{:?}", current());
            let child = Command::new("/bin/sh").args(["-c", "ulimit -Sn"]).output().unwrap();
            assert_ne!(String::from_utf8_lossy(&child.stdout).trim(), "256");
            return;
        }
        let test = std::env::current_exe().unwrap();
        let output = Command::new("/bin/sh")
            .args(["-c", "ulimit -Sn 256 && exec \"$0\" --exact \"$1\""])
            .arg(test)
            .arg(NAME)
            .env("KNOX_TEST_LIMIT", "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && text.contains("1 passed"), "{text}");
    }
}
