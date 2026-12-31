// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Reminders for compile errors that ask for another design and not for one more `clone` (RL-31, RL-38,
//! `rustcRemedies.ts`).

use super::diagnostics::BuildDiagnostic;

pub const BORROWCK_REMEDY_MARKER: &str = "Ownership remedy";
pub const ORPHAN_REMEDY_MARKER: &str = "Trait coherence";

const BORROWCK_CODES: [&str; 19] = [
    "E0106", "E0373", "E0382", "E0495", "E0499", "E0501", "E0502", "E0503", "E0504", "E0505", "E0506", "E0507", "E0508", "E0509", "E0515", "E0594", "E0596",
    "E0597", "E0623",
];
const ORPHAN_CODES: [&str; 2] = ["E0117", "E0119"];

fn is_any(code: &str, codes: &[&str]) -> bool {
    codes.iter().any(|known| known.eq_ignore_ascii_case(code))
}

/// An error of the borrow checker or about lifetimes.
pub fn is_borrowck_code(code: &str) -> bool {
    is_any(code, &BORROWCK_CODES)
}

/// `formatRustcRemedyReminder`; empty when no code calls for one.
pub fn remedy_reminder(diagnostics: &[BuildDiagnostic]) -> String {
    let has = |codes: &[&str]| diagnostics.iter().filter_map(|item| item.code.as_deref()).any(|code| is_any(code, codes));
    let mut parts = Vec::new();
    if has(&BORROWCK_CODES) {
        parts.push(format!(
            "## {BORROWCK_REMEDY_MARKER}\n\
             Restate the ownership graph in prose before the next edit.\n\
             Remedy menu only: split borrows, index-based access, `std::mem::take`, pass `&mut` down, restructure, arena/`slotmap`. Not `.clone()` / `Arc<Mutex<_>>` / `RefCell` without `// share:` or `// owned:`.\n\
             After 2 failed compile attempts, stop mutating types."
        ));
    }
    if has(&ORPHAN_CODES) {
        parts.push(format!(
            "## {ORPHAN_REMEDY_MARKER}\n\
             E0117 / E0119 is a design signal. Use a newtype wrapper; do not keep tweaking impl headers."
        ));
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::diagnostics::{DiagnosticKind, format_build_diagnostics, parse_build_output};

    fn reminder(code: &str) -> String {
        remedy_reminder(&[BuildDiagnostic { code: Some(code.into()), ..BuildDiagnostic::new(DiagnosticKind::Error, "message", "raw") }])
    }

    #[test]
    fn a_borrow_error_brings_the_ownership_menu() {
        let log = "error[E0502]: cannot borrow `x` as mutable because it is also borrowed as immutable\n --> src/borrow.rs:12:9";
        let reminder = remedy_reminder(&parse_build_output(log).diagnostics);
        assert!(reminder.contains(BORROWCK_REMEDY_MARKER) && reminder.contains("mem::take") && !reminder.contains("sprinkle"));
        assert!(format_build_diagnostics(log).contains(BORROWCK_REMEDY_MARKER));
    }

    #[test]
    fn each_code_has_its_reminder() {
        assert!(reminder("E0117").contains(ORPHAN_REMEDY_MARKER) && reminder("E0117").contains("newtype"));
        for code in ["E0106", "E0501", "e0499"] {
            assert!(reminder(code).contains(BORROWCK_REMEDY_MARKER), "{code}");
        }
        assert_eq!(reminder("E0425"), "");
        assert_eq!(remedy_reminder(&[]), "");
        assert!(is_borrowck_code("e0382") && !is_borrowck_code("E0117"));
    }
}
