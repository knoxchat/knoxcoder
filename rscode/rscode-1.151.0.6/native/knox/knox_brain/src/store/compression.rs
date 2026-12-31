// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Memories that an old version stored compressed. Nothing writes them any more (MEM-05): a cold memory keeps its text and
//! gets a pointer from the summary tree.

use super::{Db, list, tree};
use crate::types::{MemoryKind, MemoryRef, MemoryTier};
use anyhow::Result;
use base64::Engine as _;
use base64::alphabet::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use indexmap::IndexMap;
use knox_util::js;
use std::io::Read as _;

/// `COMPRESS_PREFIX`: base64 of gzip follows.
pub const PREFIX: &str = "z:";
const BASE64: GeneralPurpose =
    GeneralPurpose::new(&STANDARD, GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent).with_decode_allow_trailing_bits(true));

/// The text that `content` stands for. A text that only looks compressed is itself.
pub fn decompress(content: String) -> String {
    let Some(packed) = content.strip_prefix(PREFIX) else { return content };
    let Ok(packed) = BASE64.decode(packed.trim_end()) else { return content };
    let mut text = Vec::new();
    match flate2::read::GzDecoder::new(packed.as_slice()).read_to_end(&mut text) {
        Ok(_) => String::from_utf8_lossy(&text).into_owned(),
        Err(_) => content,
    }
}

/// Gives the long memories of these tiers a pointer in the summary tree, one node per session; how many
/// (`writeCompressionPointers`).
pub fn point_at(db: &Db, tiers: &[MemoryTier]) -> Result<usize> {
    point_at_most(db, tiers, -1)
}

/// The same for the oldest `limit` facts and turns of them.
pub fn point_at_most(db: &Db, tiers: &[MemoryTier], limit: i64) -> Result<usize> {
    let mut linked = 0;
    for kind in [MemoryKind::Semantic, MemoryKind::Episodic] {
        let session = if kind == MemoryKind::Semantic { "source_session_id" } else { "session_id" };
        let rows: Vec<(i64, String, String)> = db.rows(
            &format!(
                "SELECT id, content, COALESCE({session}, '') FROM {} WHERE tier IN (SELECT value FROM json_each(?)) AND length(content) > 200
                  AND CAST(id AS TEXT) NOT IN (SELECT leaf_id FROM brain_summary_tree WHERE kind = 'leaf' AND leaf_type = ? AND leaf_id IS NOT NULL)
                  ORDER BY id LIMIT ?",
                kind.table()
            ),
            (list(tiers), kind, limit),
        )?;
        let mut sessions: IndexMap<String, Vec<(MemoryRef, String)>> = IndexMap::new();
        for (id, content, session) in rows {
            sessions.entry(session).or_default().push((MemoryRef { kind, id }, decompress(content)));
        }
        for sources in sessions.into_values() {
            let digest: Vec<&str> = sources.iter().map(|(_, text)| js::truncate(text, 200)).collect();
            let text = format!("Pointer summary ({kind}, {} leaves)\n{}", sources.len(), digest.join("\n"));
            linked += tree::add_summary(db, js::truncate(&text, 2000), sources)?.map_or(0, |(_, linked)| linked);
        }
    }
    Ok(linked)
}

/// Writes the plain text of the compressed memories that are in use again; how many.
pub fn expand_live(db: &Db) -> Result<usize> {
    let mut expanded = 0;
    for kind in [MemoryKind::Semantic, MemoryKind::Episodic] {
        let rows: Vec<(i64, String)> =
            db.rows(&format!("SELECT id, content FROM {} WHERE tier IN ('active', 'hot') AND content LIKE 'z:%' AND tombstoned_at IS NULL", kind.table()), [])?;
        for (id, content) in rows {
            let text = decompress(content.clone());
            if text != content {
                db.run(&format!("UPDATE {} SET content = ? WHERE id = ?", kind.table()), (text, id))?;
                expanded += 1;
            }
        }
    }
    Ok(expanded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_2x_compressed() {
        // compressContent("迁移 KNOX pool ".repeat(20)) of 2.x.
        let packed = "z:H4sIAAAAAAAAA3uxv/H58t0K3n7+EQoF+fk5Ci9GBSgVAABGZdqHVAEAAA==";
        assert_eq!(decompress(packed.into()), "迁移 KNOX pool ".repeat(20));
        assert_eq!(decompress("z:not base64!".into()), "z:not base64!");
        assert_eq!(decompress("z:aGVsbG8=".into()), "z:aGVsbG8=");
        assert_eq!(decompress("plain".into()), "plain");
    }
}
