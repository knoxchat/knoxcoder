//! Exercise the real bundle and installer. See extensions/examples/README.md for prerequisites.
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use exthost::extension_management::UserExtensions;
use exthost::rpc::{Arg, Reply};
use exthost::session::{Session, SessionPaths, init_data};
use exthost::{ExtensionHost, HostOptions, Inbox, Runtime};
use serde_json::json;

struct Profile(PathBuf);

impl Drop for Profile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "requires build-exthost, Bun, Node and the compiled TypeScript example"]
fn installed_commands_activate_and_disappear_after_uninstall() -> anyhow::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize()?;
    let profile = Profile(std::env::temp_dir().join(format!("rscode-host-examples-{}", std::process::id())));
    fs::create_dir(&profile.0)?;
    let user = UserExtensions::new(profile.0.join("extensions"), "1.151.0");
    let vsix = profile.0.join("example.vsix");
    for language in ["javascript", "typescript", "rust"] {
        let folder = root.join("extensions/examples").join(language);
        let manifest = fs::read(folder.join("package.json"))?;
        let (name, code) = if language == "rust" {
            ("extension/extension.wasm", fs::read(crate::test_support::rscode_component())?)
        } else {
            ("extension/extension.js", fs::read(folder.join("extension.js"))?)
        };
        let license = fs::read(folder.join("LICENSE"))?;
        let readme = fs::read(folder.join("README.md"))?;
        let bytes = exthost::zip::write_stored(&[("extension/package.json", &manifest), ("extension/LICENSE", &license), ("extension/README.md", &readme), (name, &code)]);
        fs::write(&vsix, bytes)?;
        let installed = user.install_vsix(&vsix)?;
        if language == "rust" {
            assert!(!installed.has_code());
            let mut guest = super::Commands::new(installed.location.join(super::entry(&installed.description).unwrap()));
            assert_eq!(futures::executor::block_on(guest.invoke(0).unwrap())?, Ok(42));
        }
    }
    for installed in [true, false] {
        let extensions = user.scan()?;
        assert_eq!(extensions.len(), if installed { 3 } else { 0 });
        for runtime in [Runtime::Bun, Runtime::Node] {
            let paths = SessionPaths { app_root: &root, user_data: &profile.0, workspace: None };
            let options = HostOptions { runtime, entry: &root.join("out-exthost/bootstrap-exthost.js"), extra_env: vec![], extra_args: vec![], inbox: Inbox::default() };
            let mut session = Session::new(ExtensionHost::start(options, &init_data(&paths, &extensions, "1.151.0"))?);
            session.start(&extensions, None)?;
            for language in ["javascript", "typescript"] {
                let command = format!("example.{language}.answer");
                let timeout = Duration::from_secs(10);
                session.call("ExtHostExtensionService", "$activateByEvent", vec![Arg::Json(json!(format!("onCommand:{command}"))), Arg::Json(json!(0))], timeout)?;
                let answer = session.call("ExtHostCommands", "$executeContributedCommand", vec![Arg::Json(json!(command))], timeout);
                if installed {
                    assert_eq!(answer?, Reply::Json(json!(42)));
                } else {
                    assert!(answer.unwrap_err().to_string().contains("does not exist"));
                }
            }
            drop(session);
        }
        for extension in extensions {
            user.uninstall(&extension.id)?;
        }
    }
    exthost::wait_for_exits();
    Ok(())
}
