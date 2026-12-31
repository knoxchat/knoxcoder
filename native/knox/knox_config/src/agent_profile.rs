// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The profile of the agent loop (HL-12, RL-01, RL-02): defaults for apps, kernel and QEMU trees, and Cargo crates.
//!
//! `systems` and `rust` set when repeated calls count as a loop and what checks the code after an edit. The number of tool rounds is
//! unlimited in every profile; people stop with Cancel. `auto` takes the profile from the workspace.

use knox_types::{AgentProfile, ExperimentalConfig, Ide, IdeSettings, JevConfig, VerifyMode};
use knox_util::js;
use knox_util::log::Logger;

const LOG: Logger = Logger("AgentProfile");

/// Tool rounds of one turn, whatever the settings say.
pub const ABSOLUTE_MAX_STEPS: u32 = 1000;
pub const RUST_VERIFY_COMMAND: &str = "cargo check --workspace --all-targets";
pub const SYSTEMS_VERIFY_COMMAND: &str = "make";

struct Defaults {
    doom_loop_threshold: u32,
    /// Empty = the diagnostics of the editor.
    verify_command: &'static str,
    /// Tool rounds when nobody watches: background runs and `/autonomous` (K-061).
    unattended_max_steps: u32,
}

fn defaults(profile: AgentProfile) -> Defaults {
    match profile {
        AgentProfile::Default | AgentProfile::Auto => Defaults { doom_loop_threshold: 3, verify_command: "", unattended_max_steps: 40 },
        AgentProfile::Rust => Defaults { doom_loop_threshold: 4, verify_command: RUST_VERIFY_COMMAND, unattended_max_steps: 60 },
        AgentProfile::Systems => Defaults { doom_loop_threshold: 5, verify_command: SYSTEMS_VERIFY_COMMAND, unattended_max_steps: 80 },
    }
}

/// What a workspace holds. The first that fits wins, in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceKind {
    Kernel,
    Qemu,
    Cargo,
    /// This editor or another fork of VS Code.
    Editor,
    Node,
    Python,
    Go,
    Cmake,
}

impl WorkspaceKind {
    /// The name in stored data.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kernel => "kernel",
            Self::Qemu => "qemu",
            Self::Cargo => "cargo",
            Self::Editor => "editor",
            Self::Node => "node",
            Self::Python => "python",
            Self::Go => "go",
            Self::Cmake => "cmake",
        }
    }

    /// From the names in the root folder. A kernel or QEMU tree with a `Cargo.toml` stays one, so rust-for-linux is not taken for a
    /// crate, and a `Makefile` alone says nothing, because many apps have one.
    pub fn detect(entries: &[impl AsRef<str>]) -> Option<Self> {
        let names: Vec<&str> = entries.iter().map(|name| name.as_ref().trim_end_matches('/')).collect();
        let has = |name: &str| names.contains(&name);
        let any = |options: &[&str]| options.iter().any(|name| has(name));
        let has_kconfig = names.iter().any(|name| *name == "Kconfig" || name.starts_with("Kconfig."));
        if has_kconfig && any(&["arch", "Makefile", "Kbuild"]) {
            Some(Self::Kernel)
        } else if has("meson.build") && any(&["target", "accel", "hw"]) {
            Some(Self::Qemu)
        } else if has("Cargo.toml") {
            Some(Self::Cargo)
        } else if has("src") && has("extensions") && any(&["product.json", "scripts", "gulpfile.js", "gulpfile.mjs"]) {
            Some(Self::Editor)
        } else if has("package.json") {
            Some(Self::Node)
        } else if any(&["pyproject.toml", "pytest.ini", "requirements.txt", "setup.py", "setup.cfg"]) {
            Some(Self::Python)
        } else if has("go.mod") {
            Some(Self::Go)
        } else {
            has("CMakeLists.txt").then_some(Self::Cmake)
        }
    }

    /// The kind of the first workspace folder.
    pub async fn of_workspace(ide: &dyn Ide) -> Option<Self> {
        Self::detect(&root_entries(ide).await?.1)
    }

    /// A kernel or QEMU tree.
    pub fn is_systems(self) -> bool {
        matches!(self, Self::Kernel | Self::Qemu)
    }
}

/// The first workspace folder and the names in it.
pub(crate) async fn root_entries(ide: &dyn Ide) -> Option<(String, Vec<String>)> {
    let list = async {
        let Some(root) = ide.workspace_dirs().await?.into_iter().next() else { return anyhow::Ok(None) };
        let entries = ide.list_dir(&root).await?;
        Ok(Some((root, entries.into_iter().map(|(name, _)| name).collect())))
    };
    list.await.unwrap_or_else(|error| {
        LOG.debug(format_args!("The workspace cannot be listed: {error}"));
        None
    })
}

/// What the workspace says about the profile, for `auto`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceHints {
    pub systems: bool,
    pub cargo: bool,
}

impl WorkspaceHints {
    /// A kernel or QEMU tree with a `Cargo.toml`.
    pub fn disagree(self) -> bool {
        self.systems && self.cargo
    }
}

impl From<Option<WorkspaceKind>> for WorkspaceHints {
    fn from(kind: Option<WorkspaceKind>) -> Self {
        Self { systems: kind.is_some_and(WorkspaceKind::is_systems), cargo: kind == Some(WorkspaceKind::Cargo) }
    }
}

/// The profile to use: never `Auto`.
pub fn resolve(profile: Option<AgentProfile>, workspace: WorkspaceHints) -> AgentProfile {
    match profile {
        Some(AgentProfile::Auto) if workspace.systems => AgentProfile::Systems,
        Some(AgentProfile::Auto) if workspace.cargo => AgentProfile::Rust,
        Some(profile @ (AgentProfile::Systems | AgentProfile::Rust)) => profile,
        _ => AgentProfile::Default,
    }
}

/// The profile of a turn. `confirmed` is what Jev decided for `auto`; it never changes a profile that a person chose.
pub fn overlay_auto(experimental: Option<&ExperimentalConfig>, workspace: WorkspaceHints, confirmed: Option<AgentProfile>) -> AgentProfile {
    match confirmed {
        Some(confirmed) if experimental.and_then(|settings| settings.agent_profile_setting) == Some(AgentProfile::Auto) => confirmed,
        _ => resolve(experimental.and_then(|settings| settings.agent_profile), workspace),
    }
}

/// The `knoxchat.*` settings of the editor in the shape of the config. What `config.yaml` sets wins over them.
pub fn from_ide_settings(settings: &IdeSettings) -> ExperimentalConfig {
    let jev = JevConfig {
        enabled: settings.jev_enabled.filter(|enabled| *enabled),
        model: settings.jev_model.as_deref().map(js::trim).filter(|model| !model.is_empty()).map(str::to_string),
        ..JevConfig::default()
    };
    ExperimentalConfig {
        agent_profile: settings.agent_profile,
        agent_max_steps: settings.agent_max_steps,
        agent_doom_loop_threshold: settings.agent_doom_loop_threshold,
        agent_verify_command: settings.agent_verify_command.clone(),
        agent_verify_mode: settings.agent_verify_mode,
        agent_verify_max_iterations: settings.agent_verify_max_iterations,
        permission_default: settings.permission_default.clone().filter(|mode| matches!(mode.as_str(), "auto" | "edits")),
        jev: Some(jev).filter(|jev| *jev != JevConfig::default()),
        ..ExperimentalConfig::default()
    }
}

/// Tool rounds of a turn. None = unlimited.
pub fn max_steps(setting: Option<u32>) -> Option<u32> {
    setting.filter(|steps| *steps > 0).map(|steps| steps.min(ABSOLUTE_MAX_STEPS))
}

/// Tool rounds when nobody watches (K-061): the profile sets a limit, unless the user set one or 0 for none.
pub fn unattended_max_steps(setting: Option<u32>, profile: AgentProfile) -> Option<u32> {
    if setting.is_some() { max_steps(setting) } else { Some(defaults(profile).unattended_max_steps) }
}

/// Identical calls that count as a loop. None = never.
pub fn doom_loop_threshold(setting: Option<u32>, profile: AgentProfile) -> Option<u32> {
    match setting {
        Some(0) => None,
        Some(count @ 2..) => Some(count.min(20)),
        _ => Some(defaults(profile).doom_loop_threshold),
    }
}

/// How the agent loop runs one turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopSettings {
    pub profile: AgentProfile,
    /// None = unlimited.
    pub max_steps: Option<u32>,
    /// None = off.
    pub doom_loop_threshold: Option<u32>,
    pub verify_mode: VerifyMode,
    pub verify_command: String,
}

/// The settings of a turn. What the config sets wins over the defaults of the profile.
pub fn loop_settings(experimental: Option<&ExperimentalConfig>, workspace: WorkspaceHints, confirmed: Option<AgentProfile>) -> LoopSettings {
    let profile = overlay_auto(experimental, workspace, confirmed);
    let own_command = experimental.and_then(|settings| settings.agent_verify_command.as_deref()).map(js::trim).filter(|command| !command.is_empty());
    let verify_command = own_command.unwrap_or(defaults(profile).verify_command).to_string();
    let verify_mode = match experimental.and_then(|settings| settings.agent_verify_mode) {
        Some(mode @ (VerifyMode::Off | VerifyMode::Command)) => mode,
        _ if verify_command.is_empty() => VerifyMode::Diagnostics,
        _ => VerifyMode::Command,
    };
    LoopSettings {
        profile,
        max_steps: max_steps(experimental.and_then(|settings| settings.agent_max_steps)),
        doom_loop_threshold: doom_loop_threshold(experimental.and_then(|settings| settings.agent_doom_loop_threshold), profile),
        verify_mode,
        verify_command,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::fs_ide::FileSystemIde;
    use knox_util::testing::TempDir;
    use knox_util::uri;

    const SYSTEMS: WorkspaceHints = WorkspaceHints { systems: true, cargo: false };
    const CARGO: WorkspaceHints = WorkspaceHints { systems: false, cargo: true };
    const BOTH: WorkspaceHints = WorkspaceHints { systems: true, cargo: true };
    const NONE: WorkspaceHints = WorkspaceHints { systems: false, cargo: false };

    #[test]
    fn workspaces_are_recognized() {
        use WorkspaceKind::*;
        let cases: &[(&[&str], Option<WorkspaceKind>)] = &[
            (&["Kconfig", "arch"], Some(Kernel)),
            (&["Kconfig", "Makefile", "arch", "mm"], Some(Kernel)),
            (&["Kconfig", "Makefile", "arch", "rust", "mm"], Some(Kernel)),
            (&["Kconfig", "Makefile", "arch", "Cargo.toml", "rust"], Some(Kernel)),
            (&["Kconfig.mk", "Kbuild"], Some(Kernel)),
            (&["meson.build", "target", "accel"], Some(Qemu)),
            (&["meson.build", "target", "accel", "Cargo.toml"], Some(Qemu)),
            (&["Cargo.toml", "src", "Cargo.lock"], Some(Cargo)),
            (&["Cargo.toml", "crates", "target"], Some(Cargo)),
            (&["Cargo.toml", "src", "Makefile"], Some(Cargo)),
            (&["Cargo.toml/", "src/"], Some(Cargo)),
            (&["package.json", "src", "extensions", "product.json", "scripts"], Some(Editor)),
            (&["package.json", "Makefile", "src"], Some(Node)),
            (&["pyproject.toml", "src"], Some(Python)),
            (&["go.mod", "go.sum", "cmd"], Some(Go)),
            (&["CMakeLists.txt", "src"], Some(Cmake)),
            (&["Makefile", "src"], None),
        ];
        for (entries, kind) in cases {
            assert_eq!(WorkspaceKind::detect(entries), *kind, "{entries:?}");
        }
        assert!(Kernel.is_systems() && Qemu.is_systems() && !Cargo.is_systems());
    }

    #[tokio::test]
    async fn the_first_workspace_folder_decides() {
        let dir = TempDir::new("workspace-kind");
        std::fs::write(dir.path().join("Cargo.toml"), "").unwrap();
        assert_eq!(WorkspaceKind::of_workspace(&FileSystemIde::new(uri::from_path(dir.path()))).await, Some(WorkspaceKind::Cargo));
        assert_eq!(WorkspaceKind::of_workspace(&FileSystemIde::new("file:///knox-does-not-exist")).await, None);
    }

    #[test]
    fn only_auto_looks_at_the_workspace() {
        use AgentProfile::*;
        let cases = [
            (None, SYSTEMS, Default),
            (Some(Auto), NONE, Default),
            (Some(Auto), SYSTEMS, Systems),
            (Some(Auto), CARGO, Rust),
            (Some(Auto), BOTH, Systems),
            (Some(Systems), NONE, Systems),
            (Some(Rust), NONE, Rust),
            (Some(Default), CARGO, Default),
        ];
        for (profile, hints, expected) in cases {
            assert_eq!(resolve(profile, hints), expected, "{profile:?} {hints:?}");
        }
        assert!(BOTH.disagree() && !SYSTEMS.disagree());
        assert_eq!(WorkspaceHints::from(Some(WorkspaceKind::Qemu)), SYSTEMS);
    }

    #[test]
    fn a_confirmed_profile_only_replaces_auto() {
        let settings =
            |setting| ExperimentalConfig { agent_profile: Some(AgentProfile::Systems), agent_profile_setting: Some(setting), ..ExperimentalConfig::default() };
        assert_eq!(overlay_auto(Some(&settings(AgentProfile::Auto)), BOTH, Some(AgentProfile::Rust)), AgentProfile::Rust);
        assert_eq!(overlay_auto(Some(&settings(AgentProfile::Systems)), NONE, Some(AgentProfile::Rust)), AgentProfile::Systems);
    }

    fn settings(profile: AgentProfile) -> ExperimentalConfig {
        ExperimentalConfig { agent_profile: Some(profile), ..ExperimentalConfig::default() }
    }

    #[test]
    fn profiles_have_their_own_defaults() {
        let of = |profile, hints| {
            let found = loop_settings(Some(&settings(profile)), hints, None);
            assert_eq!(found.max_steps, None);
            (found.profile, found.doom_loop_threshold, found.verify_mode, found.verify_command)
        };
        let systems = (AgentProfile::Systems, Some(5), VerifyMode::Command, "make".to_string());
        let rust = (AgentProfile::Rust, Some(4), VerifyMode::Command, RUST_VERIFY_COMMAND.to_string());
        assert_eq!(of(AgentProfile::Default, CARGO), (AgentProfile::Default, Some(3), VerifyMode::Diagnostics, String::new()));
        assert_eq!(of(AgentProfile::Systems, NONE), systems);
        assert_eq!(of(AgentProfile::Rust, NONE), rust);
        assert_eq!(of(AgentProfile::Auto, CARGO), rust);
        assert_eq!(of(AgentProfile::Auto, SYSTEMS), systems);
        assert_eq!(of(AgentProfile::Auto, BOTH), systems);
        assert_eq!(loop_settings(None, NONE, None).profile, AgentProfile::Default);

        let auto = ExperimentalConfig { agent_profile_setting: Some(AgentProfile::Auto), ..settings(AgentProfile::Systems) };
        assert_eq!(loop_settings(Some(&auto), BOTH, Some(AgentProfile::Rust)).verify_command, RUST_VERIFY_COMMAND);
    }

    #[test]
    fn the_config_wins_over_the_profile() {
        let config = ExperimentalConfig {
            agent_max_steps: Some(80),
            agent_doom_loop_threshold: Some(4),
            agent_verify_command: Some(" ninja ".into()),
            ..settings(AgentProfile::Systems)
        };
        let expected = LoopSettings {
            profile: AgentProfile::Systems,
            max_steps: Some(80),
            doom_loop_threshold: Some(4),
            verify_mode: VerifyMode::Command,
            verify_command: "ninja".into(),
        };
        assert_eq!(loop_settings(Some(&config), NONE, None), expected);
        let with_mode = |mode, command: &str| {
            let config = ExperimentalConfig { agent_verify_mode: Some(mode), agent_verify_command: Some(command.into()), ..ExperimentalConfig::default() };
            loop_settings(Some(&config), NONE, None).verify_mode
        };
        assert_eq!(with_mode(VerifyMode::Diagnostics, ""), VerifyMode::Diagnostics);
        assert_eq!(with_mode(VerifyMode::Diagnostics, "make"), VerifyMode::Command);
        assert_eq!(with_mode(VerifyMode::Off, "make"), VerifyMode::Off);
    }

    #[test]
    fn limits() {
        let default = AgentProfile::Default;
        assert_eq!((max_steps(Some(0)), max_steps(Some(5000)), max_steps(None)), (None, Some(1000), None));
        assert_eq!(doom_loop_threshold(Some(0), AgentProfile::Systems), None);
        assert_eq!((doom_loop_threshold(Some(1), default), doom_loop_threshold(Some(99), default)), (Some(3), Some(20)));
        let unattended = [default, AgentProfile::Rust, AgentProfile::Systems].map(|profile| unattended_max_steps(None, profile));
        assert_eq!(unattended, [Some(40), Some(60), Some(80)]);
        assert_eq!((unattended_max_steps(Some(0), AgentProfile::Systems), unattended_max_steps(Some(12), default)), (None, Some(12)));
    }

    #[test]
    fn editor_settings_become_config() {
        let settings = IdeSettings { jev_enabled: Some(false), jev_model: Some(" jev ".into()), permission_default: Some("x".into()), ..Default::default() };
        let jev = JevConfig { model: Some("jev".into()), ..JevConfig::default() };
        assert_eq!(from_ide_settings(&settings), ExperimentalConfig { jev: Some(jev), ..ExperimentalConfig::default() });
        assert_eq!(from_ide_settings(&IdeSettings::default()), ExperimentalConfig::default());
    }
}
