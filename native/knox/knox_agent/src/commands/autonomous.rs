// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `/autonomous` (IMP-24). The chat starts the loop before it gets here, so this only says how to use it.

use super::{Call, Output, say};
use knox_util::i18n::t;

pub fn run(_call: Call) -> Output {
    say(t("autonomousSlashCommandUsage"))
}
