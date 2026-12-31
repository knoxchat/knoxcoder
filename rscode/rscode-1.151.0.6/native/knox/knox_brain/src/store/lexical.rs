// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Word search outside the fusion: the words of a query, and BM25 over the rows that FTS5 found.

use crate::text::cjk;
use knox_util::js;
use regex::Regex;
use std::sync::LazyLock;

/// What a query looks for: the CJK pairs that the index holds, then the other words of two characters and more.
pub(super) struct Terms(Vec<String>);

impl Terms {
    pub fn of(query: &str) -> Self {
        let rest = query.to_lowercase().replace(cjk::is_cjk, " ");
        let words = rest.split(js::is_space).filter(|word| js::len(word) > 1).map(str::to_owned);
        Self(cjk::bigrams(query).into_iter().chain(words).collect())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }

    /// Any of the terms, as an FTS5 query; `None` when no term has a letter or a digit. With `prefix` a word also finds the
    /// longer ones that begin with it.
    pub fn fts_query(&self, prefix: bool) -> Option<String> {
        static WORD: LazyLock<Regex> = LazyLock::new(|| js::regex(r"[\p{L}\p{N}_]+"));
        let quoted: Vec<String> = self
            .iter()
            .flat_map(|term| WORD.find_iter(term))
            .map(|word| word.as_str())
            .filter(|word| js::len(word) > 1)
            .map(|word| if prefix && !cjk::has_cjk(word) { format!("\"{word}\"*") } else { format!("\"{word}\"") })
            .collect();
        (!quoted.is_empty()).then(|| quoted.join(" OR "))
    }
}

/// The text of a row for [`rank`].
pub(super) struct Document {
    /// In lower case. A term in it counts three times.
    pub title: String,
    /// All of the text in lower case, the title included.
    pub text: String,
    /// Its length without what joins the parts.
    pub length: usize,
    /// Added to the score.
    pub boost: f64,
}

/// Orders the rows by BM25 among themselves, the best first, and keeps `limit`.
pub(super) fn rank<T>(rows: Vec<T>, terms: &Terms, limit: usize, document: impl Fn(&T) -> Document) -> Vec<T> {
    const K1: f64 = 1.5;
    const B: f64 = 0.75;
    if terms.is_empty() || rows.len() < 2 {
        return rows.into_iter().take(limit).collect();
    }
    let documents: Vec<Document> = rows.iter().map(document).collect();
    let total = rows.len() as f64;
    let average = documents.iter().map(|document| document.length as f64).sum::<f64>() / total;
    let weighted: Vec<(&str, f64)> = terms
        .iter()
        .map(|term| {
            let with = documents.iter().filter(|document| document.text.contains(term)).count() as f64;
            (term, ((total - with + 0.5) / (with + 0.5) + 1.0).ln().max(0.0))
        })
        .collect();
    let score = |document: &Document| {
        let length = js::len(&document.text) as f64;
        let bm25 = weighted.iter().map(|(term, idf)| {
            let count = document.text.matches(term).count() + 2 * document.title.matches(term).count();
            let count = count as f64;
            idf * ((count * (K1 + 1.0)) / (count + K1 * (1.0 - B + B * length / average)))
        });
        // Fold from 0 so that the additions run in the order of 2.x.
        bm25.fold(0.0, |sum, score| sum + score) + document.boost
    };
    let mut scored: Vec<(f64, T)> = documents.iter().map(score).zip(rows).collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().take(limit).map(|(_, row)| row).collect()
}
