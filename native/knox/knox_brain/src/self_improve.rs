// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What Knox learns about its own work: the health of a project, drafts of issues, and thresholds that fit the history.
//!
//! All of it is offline and by hand. A report is a file, a new threshold is a proposal, and the only thing that can leave the
//! machine is a draft of an issue, without secrets and after the user has said yes to that one draft ([`gh::submit`]).

pub mod analysis;
pub mod brain_file;
pub mod gh;
pub mod health;
pub mod issue;
pub mod theorem;
pub mod tuning;

use knox_util::js;
use serde_json::Value;

/// With three decimals, as the reports show it.
fn r3(value: f64) -> f64 {
    js::round(value * 1000.0) / 1000.0
}

/// A finite number, also one in a text.
fn number(value: &Value) -> Option<f64> {
    let number = value.as_f64().or_else(|| js::trim(value.as_str()?).parse().ok());
    number.filter(|number| number.is_finite())
}

/// The first of the fields that is there and not null. Two versions of the benches spelled them in two ways.
fn field<'a>(value: &'a Value, names: &[&str]) -> &'a Value {
    names.iter().map(|name| &value[*name]).find(|value| !value.is_null()).unwrap_or(&Value::Null)
}

#[cfg(test)]
mod tests;
