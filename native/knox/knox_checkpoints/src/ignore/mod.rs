// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which files a checkpoint leaves out (`checkpointIgnore.ts`).

mod gitignore;
pub mod presets;

pub use gitignore::Gitignore;
use knox_util::log::Logger;
use knox_util::redact::SECRET_FILES;

const LOG: Logger = Logger("Checkpoints");

/// Files that often hold secrets, besides [`SECRET_FILES`]. A `.knoxignore` can take one back, for example with `!secrets.ts`.
const MAYBE_SECRETS: &[&str] =
    &["*.key", "secrets.*", "*.keystore", "*.jks", "*.ppk", "id_ecdsa_sk", "id_ed25519_sk", ".pypirc", "_netrc", ".git-credentials", ".pgpass"];

/// Dependencies, build output, editor folders and lock files. The secrets come after them.
pub const JUNK: &[&str] = &[
    "node_modules/",
    ".git/",
    "dist/",
    "build/",
    "out/",
    ".knox/",
    ".knox-debug/",
    "__pycache__/",
    ".pytest_cache/",
    ".vscode/",
    ".idea/",
    "target/",
    "coverage/",
    "*.log",
    "*.tmp",
    "*.swp",
    "*.bak",
    ".DS_Store",
    "package-lock.json",
    "yarn.lock",
    "Cargo.lock",
];

/// The rules of a workspace. Without rules everything is ignored, so that a failure cannot save a secret.
#[derive(Default)]
pub struct Filter(Option<Gitignore>);

impl Filter {
    /// The default patterns, then `texts` (ignore files) in this order: later rules win.
    pub fn new<'a>(texts: impl IntoIterator<Item = &'a str>) -> Self {
        let defaults = JUNK.iter().chain(SECRET_FILES).chain(MAYBE_SECRETS).copied();
        Self::only(defaults.chain(texts))
    }

    /// Only the given rules.
    pub fn only<'a>(texts: impl IntoIterator<Item = &'a str>) -> Self {
        match Gitignore::new(texts) {
            Ok(rules) => Self(Some(rules)),
            Err(error) => {
                LOG.error(format!("The ignore rules cannot be used, so nothing is captured: {error}"));
                Self(None)
            }
        }
    }

    /// A filter whose files could not be read: it ignores everything.
    pub fn failed() -> Self {
        Self(None)
    }

    pub fn is_failed(&self) -> bool {
        self.0.is_none()
    }

    /// Whether a workspace-relative path, or a folder above it, is left out.
    pub fn ignores(&self, relative: &str, is_dir: bool) -> bool {
        self.check(relative, is_dir, Gitignore::ignores)
    }

    /// [`Self::ignores`] for a walk, which has already checked the folders above.
    pub fn ignores_entry(&self, relative: &str, is_dir: bool) -> bool {
        self.check(relative, is_dir, Gitignore::excludes)
    }

    fn check(&self, relative: &str, is_dir: bool, check: impl Fn(&Gitignore, &str) -> bool) -> bool {
        let Some(rules) = &self.0 else { return true };
        let mut path = relative.replace('\\', "/");
        // `node_modules/` only matches a path with the slash.
        if is_dir && !path.ends_with('/') {
            path.push('/');
        }
        // Not relative to the workspace, so no rule can speak about it.
        if path.is_empty() || path.starts_with(['/']) || path.starts_with("./") || path.starts_with("../") || path == "." || path == ".." {
            return true;
        }
        check(rules, &path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_and_junk_are_left_out_without_any_ignore_file() {
        let filter = Filter::new([]);
        for path in [
            ".env",
            ".env.local",
            ".env.production",
            "server.pem",
            "id_rsa",
            "id_ed25519",
            "credentials.json",
            "auth.p12",
            "tls.pfx",
            ".npmrc",
            ".pypirc",
            "secrets.json",
            "release.keystore",
            "signing.key",
            "node_modules/left-pad/index.js",
            "package-lock.json",
            ".knox-debug/checkpoints/x.json",
            "deep/in/.ENV",
        ] {
            assert!(filter.ignores(path, false), "{path}");
        }
        for path in ["src/index.ts", "README.md", "environment.ts", "node_modules"] {
            assert!(!filter.ignores(path, false), "{path}");
        }
    }

    /// What a tool may only read with approval is not copied into a checkpoint either.
    #[test]
    fn the_secret_files_of_the_tools_are_left_out() {
        let filter = Filter::new([]);
        for pattern in SECRET_FILES {
            let path = format!("deep/{}", pattern.replace('*', "x"));
            assert!(filter.ignores(&path, false) && knox_util::redact::is_sensitive_secret_file(&path), "{path}");
        }
    }

    #[test]
    fn folder_rules_match_folders() {
        let filter = Filter::new([]);
        for (folder, ignored) in [("node_modules", true), (".git", true), ("src", false), ("a/dist", true)] {
            assert_eq!((filter.ignores(folder, true), filter.ignores_entry(folder, true)), (ignored, ignored), "{folder}");
        }
        assert!(filter.ignores("a\\dist", true));
    }

    #[test]
    fn a_later_file_can_take_a_pattern_back() {
        let filter = Filter::new(["*.gen.ts\n", "!.env\r\n!keep.gen.ts\n"]);
        assert!(!filter.ignores(".env", false) && !filter.ignores("keep.gen.ts", false));
        assert!(filter.ignores("x.gen.ts", false) && filter.ignores(".env.local", false));
    }

    #[test]
    fn a_failed_filter_ignores_everything() {
        assert!(Filter::failed().ignores("src/a.ts", false) && Filter::failed().is_failed());
        for outside in ["", "/etc/passwd", "../x", "./x", ".", ".."] {
            assert!(Filter::new([]).ignores(outside, false), "{outside}");
        }
    }
}
