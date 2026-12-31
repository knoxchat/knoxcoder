//! The fixture extensions of `port/fixtures/zed-extension`, built once per test process by
//! `port/tools/build/build-zed-fixtures`, and a host that records what the extension asked of it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::Value;

use crate::{Configuration, Host, InstallationStatus};

/// The built package of the fixture `name` (a folder of `port/fixtures/zed-extension`, `api-0.7`): `extension.toml`
/// and `extension.wasm`.
pub fn fixture(name: &str) -> PathBuf {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    let packages = BUILT.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let status = std::process::Command::new("bash")
            .arg(root.join("port/tools/build/build-zed-fixtures"))
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("RUSTFLAGS")
            // Windows looks in System32, whose bash is WSL's, before the parent's PATH, but after a PATH set here.
            .envs(std::env::var_os("PATH").map(|path| ("PATH", path)))
            .stdout(std::process::Stdio::null())
            .status()
            .expect("running port/tools/build/build-zed-fixtures");
        assert!(status.success(), "port/tools/build/build-zed-fixtures failed");
        root.join("native/target/zed-fixtures")
    });
    packages.join(name)
}

/// Settings by key (with `[language]` prefixed for a language's value) and the installation statuses reported.
#[derive(Default)]
pub struct TestHost {
    pub settings: HashMap<String, Value>,
    pub statuses: Mutex<Vec<(String, String, InstallationStatus)>>,
}

impl Configuration for TestHost {
    fn configuration(&self, key: &str, language: Option<&str>, _resource: Option<&Path>) -> Option<Value> {
        language.and_then(|language| self.settings.get(&format!("[{language}]{key}"))).or_else(|| self.settings.get(key)).cloned()
    }
}

impl Host for TestHost {
    fn installation_status(&self, extension_id: &str, server: &str, status: InstallationStatus) {
        self.statuses.lock().unwrap().push((extension_id.to_owned(), server.to_owned(), status));
    }
}

/// Build the same import-free component authors package in the VSIX.
pub fn rscode_component() -> PathBuf {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT
        .get_or_init(|| {
            let native = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let target = native.join("target/rscode-fixtures");
            let mut cargo = std::process::Command::new("cargo");
            let gc = format!("cargo-gc{}", std::env::consts::EXE_SUFFIX);
            let has_gc = std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(&gc).is_file()));
            if std::env::var_os("CI").is_none() && has_gc {
                cargo.arg("gc");
            }
            let status = cargo
                .current_dir(&native)
                .env_remove("RUSTFLAGS")
                .args([
                    "build",
                    "--release",
                    "--locked",
                    "--quiet",
                    "--target",
                    "wasm32-wasip2",
                    "--features",
                    "test-budget",
                    "--manifest-path",
                    "../extensions/examples/rust/Cargo.toml",
                    "--target-dir",
                ])
                .arg(&target)
                .status()
                .unwrap();
            assert!(status.success(), "building the Rust example");
            target.join("wasm32-wasip2/release/example_rust.wasm")
        })
        .clone()
}
