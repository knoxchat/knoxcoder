// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The stages of a ticket, from the engineer to the queue (ORG-026 to ORG-030, ORG-100). Each runs a seat, and then code decides from the
//! records and the checks. The [driver](crate::drive) picks the next stage from the state of the ticket.

mod engineer;
mod qa;
mod review;
mod security;

pub use engineer::Engineered;
pub use qa::Tested;
pub use review::{Reviewed, WhoReviews};
pub use security::Secured;

use crate::session::Section;
use crate::types::{ChangeRequest, SoulOracle};
use knox_util::js;

/// The patch for a prompt.
fn patch_section(change: &ChangeRequest, patch: &str, max: usize) -> Section {
    let title = format!("Change request {} by {} (diff {})", change.id, change.author, js::truncate(&change.head_diff_hash, 12));
    let body = if js::len(patch) > max { format!("{}\n… [diff cut; read the files]", js::truncate(patch, max)) } else { patch.into() };
    Section::new(title, body)
}

fn command_of(oracle: &SoulOracle) -> String {
    oracle.command.as_deref().filter(|command| !command.is_empty()).map(|command| format!(": {command}")).unwrap_or_default()
}

#[cfg(test)]
mod tests;
