// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The organisations that ship with Knox. They are code and not files, so that a missing file can never change one.

use super::{OrgPreset, SeatSpec, TeamSpec};
use crate::types::Holder;

/// Paths that make a change L3 in every preset; `org.yaml` can add more.
pub const DEFAULT_RISKY_PATHS: &[&str] = &[
    ".github/**",
    ".gitlab-ci.yml",
    "**/auth/**",
    "**/*auth*.*",
    "**/migrations/**",
    "**/sandbox/**",
    "**/*permission*.*",
    "**/*secret*.*",
    "package.json",
    "**/package.json",
    "**/package-lock.json",
    "**/Cargo.toml",
    "**/Cargo.lock",
    "**/go.mod",
    "**/requirements*.txt",
    "**/pyproject.toml",
];

pub(crate) struct Preset {
    pub teams: Vec<TeamSpec>,
    pub seats: Vec<SeatSpec>,
    pub risky_paths: Vec<&'static str>,
}

fn seat(charter: &str) -> SeatSpec {
    SeatSpec {
        id: Some(charter.into()),
        charter: charter.into(),
        team: None,
        tier: None,
        model: None,
        holder: Holder::Agent,
        sla_hours: None,
        budget_tokens: None,
        on_demand: false,
        background: false,
        count: None,
    }
}

fn on_core(charter: &str) -> SeatSpec {
    SeatSpec { team: Some("core".into()), ..seat(charter) }
}

fn on_demand(charter: &str) -> SeatSpec {
    SeatSpec { on_demand: true, ..seat(charter) }
}

fn standard() -> Vec<SeatSpec> {
    vec![
        seat("head-of-engineering"),
        seat("product-manager"),
        seat("architect"),
        on_core("engineering-manager"),
        on_core("tech-lead"),
        SeatSpec { count: Some(2), ..on_core("engineer") },
        on_core("qa"),
        on_demand("security"),
        seat("release"),
        on_demand("sre"),
        on_demand("writer"),
        SeatSpec { background: true, ..seat("librarian") },
        SeatSpec { count: Some(2), ..seat("scout") },
    ]
}

impl OrgPreset {
    pub(crate) fn spec(self) -> Preset {
        let mut seats = standard();
        let mut risky_paths = DEFAULT_RISKY_PATHS.to_vec();
        let mut lead = "tech-lead";
        match self {
            Self::Solo => seats = vec![seat("head-of-engineering"), on_core("engineer"), on_core("tech-lead"), seat("release")],
            Self::Standard => {}
            Self::Systems => {
                seats.extend([on_core("bring-up-engineer"), on_demand("bisect-specialist")]);
                risky_paths.extend(["**/Kconfig", "**/Kconfig.*", "**/defconfig", "**/*_defconfig", "**/Makefile", "**/*.lds", "**/*.ld"]);
            }
            Self::Rust => {
                seats.retain(|seat| seat.charter != "tech-lead" && seat.charter != "architect");
                seats.extend([seat("api-steward"), on_core("rust-reviewer"), on_demand("borrowck-specialist")]);
                risky_paths.extend(["**/build.rs", "**/lib.rs"]);
                lead = "rust-reviewer";
            }
        }
        let core = TeamSpec { id: "core".into(), name: "Core".into(), lead: Some(lead.into()), owns: vec!["**".into()] };
        Preset { teams: vec![core], seats, risky_paths }
    }
}
