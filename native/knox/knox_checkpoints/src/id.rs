// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Checkpoint and branch ids: `cp_<uuid>` and `br_<uuid>`. Ids of old versions (`cp_<time>_<random>`) stay readable.

use knox_util::crypto;

pub fn new_checkpoint_id() -> String {
    format!("cp_{}", crypto::uuid())
}

pub fn is_checkpoint_id(value: &str) -> bool {
    value.strip_prefix("cp_").is_some_and(is_uuid)
}

pub fn new_branch_id() -> String {
    format!("br_{}", crypto::uuid())
}

pub fn is_branch_id(value: &str) -> bool {
    value.strip_prefix("br_").is_some_and(is_uuid)
}

/// A UUID of version 1 to 8 in the RFC variant, in any case.
pub fn is_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => byte == b'-',
            14 => (b'1'..=b'8').contains(&byte),
            19 => matches!(byte, b'8' | b'9' | b'a' | b'b' | b'A' | b'B'),
            _ => byte.is_ascii_hexdigit(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn ids_are_unique_uuids_with_a_prefix() {
        let ids: HashSet<String> = (0..50).map(|_| new_checkpoint_id()).collect();
        assert_eq!(ids.len(), 50);
        assert!(ids.iter().all(|id| is_checkpoint_id(id)));
        assert!(is_branch_id(&new_branch_id()));
    }

    #[test]
    fn old_ids_and_garbage_are_not_ids() {
        for value in ["cp_1234567890_abc123def", "not-an-id", "", "cp_", "cp_11111111-1111-9111-8111-111111111111", "br_1"] {
            assert!(!is_checkpoint_id(value) && !is_branch_id(value), "{value}");
        }
    }
}
