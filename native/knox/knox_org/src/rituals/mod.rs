// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What happens around the tickets of an epic: the request becomes an epic with tickets, risky ones get a design first, and at the end the
//! product manager accepts, the CEO gets a report, and what went wrong is written down.
//!
//! In each of them a seat proposes and code decides (contract I-2): it offers the ids that may be cited, and drops what cites nothing.

mod acceptance;
pub mod design_review;
pub mod intake;
pub mod librarian;
pub mod planning;
pub mod postmortem;
pub mod retro;
pub mod spec;
pub mod status_report;

pub use acceptance::Accepted;

use crate::types::Finding;
use indexmap::IndexSet;

/// `- [major] src/a.ts:3 message`
pub(crate) fn finding_line(finding: &Finding) -> String {
    let line = finding.line.map(|line| format!(":{line}")).unwrap_or_default();
    format!("- [{}] {}{line} {}", finding.severity, finding.file, finding.message)
}

/// The citations that were offered.
fn known_cites(cites: &[String], offered: &IndexSet<String>) -> Vec<String> {
    cites.iter().filter(|cite| offered.contains(*cite)).cloned().collect()
}

/// Something that a seat proposed and code did not take, with the reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dropped {
    pub what: String,
    pub reason: String,
}

impl Dropped {
    fn new(what: impl Into<String>, reason: impl Into<String>) -> Self {
        Self { what: what.into(), reason: reason.into() }
    }
}

#[cfg(test)]
mod tests;
