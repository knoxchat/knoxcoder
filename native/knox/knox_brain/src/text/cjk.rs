// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Chinese, Japanese and Korean text for FTS5, without a tokenizer of our own.
//!
//! `unicode61` takes a run of Han, kana or hangul for one word, so 迁移 never matched 每个迁移都要写. Index and query both
//! add the overlapping pairs of characters. A query must OR those pairs: requiring three of them kills recall.

use anyhow::{Result, ensure};
use std::collections::HashSet;

pub fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{3040}'..='\u{30ff}' | '\u{ac00}'..='\u{d7af}')
}

/// Whether a word has such a character.
pub fn has_cjk(word: &str) -> bool {
    word.contains(is_cjk)
}

/// The overlapping pairs of the CJK runs of `text`, in order, each once.
pub fn bigrams(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut pairs = Vec::new();
    let mut last = None;
    for c in text.chars() {
        let current = Some(c).filter(|c| is_cjk(*c));
        if let (Some(a), Some(b)) = (last, current)
            && seen.insert((a, b))
        {
            pairs.push(String::from_iter([a, b]));
        }
        last = current;
    }
    pairs
}

/// `text` with its pairs behind it, as the triggers index it.
pub fn expand(text: &str) -> String {
    let pairs = bigrams(text);
    if pairs.is_empty() { text.into() } else { format!("{text} {}", pairs.join(" ")) }
}

fn char_sql(column: &str, index: &str) -> String {
    let ch = format!("unicode(substr({column}, {index}, 1))");
    format!("({ch} BETWEEN 12352 AND 12543 OR {ch} BETWEEN 13312 AND 40959 OR {ch} BETWEEN 44032 AND 55215 OR {ch} BETWEEN 63744 AND 64255)")
}

/// SQL that does what [`expand`] does, for triggers. `column` is a column name, bare or after `new.` or `old.`, never text
/// of a user. The word `cjk_seq` marks triggers that have it; its text is stored in the schema of every brain, so it keeps
/// the line breaks of 2.x.
pub fn expand_sql(column: &str) -> Result<String> {
    let name = column.strip_prefix("new.").or_else(|| column.strip_prefix("old.")).unwrap_or(column);
    ensure!(!name.is_empty() && name.bytes().all(|b| b.is_ascii_alphabetic() || b == b'_'), "cjkExpandSql: unsafe column {column}");
    let (first, second) = (char_sql(column, "i"), char_sql(column, "i + 1"));
    Ok(format!(
        "({column} || ' ' || ifnull((
    SELECT group_concat(substr({column}, i, 2), ' ')
    FROM (
      WITH RECURSIVE cjk_seq(i) AS (
        SELECT 1
        UNION ALL
        SELECT i + 1 FROM cjk_seq WHERE i < length({column})
      )
      SELECT i FROM cjk_seq
      WHERE i < length({column})
        AND {first}
        AND {second}
    )
  ), ''))"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_of_cjk_runs() {
        assert_eq!(bigrams("迁移"), ["迁移"]);
        assert_eq!(bigrams("迁移怎么写"), ["迁移", "移怎", "怎么", "么写"]);
        assert_eq!(bigrams("迁 移a迁移 迁移"), ["迁移"]);
        assert!(bigrams("每个迁移都要写 down").contains(&"迁移".to_owned()));
        assert_eq!(expand("hello"), "hello");
        assert_eq!(expand("迁移x"), "迁移x 迁移");
        assert!(has_cjk("迁移") && !has_cjk("readme"));
    }

    #[test]
    fn only_column_names_enter_sql() {
        assert!(expand_sql("new.content").unwrap().contains("cjk_seq"));
        for column in ["content; drop", "", "new.", "other.content", "content1"] {
            assert!(expand_sql(column).unwrap_err().to_string().contains("unsafe"), "{column}");
        }
    }
}
