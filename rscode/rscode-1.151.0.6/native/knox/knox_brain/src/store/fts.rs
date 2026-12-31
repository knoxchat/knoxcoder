// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The FTS5 indexes: over the memories, over the frozen ones, and over the recipes.
//!
//! The live indexes hold no text of their own (`content=`). Triggers index a row with the pairs of its CJK runs and the
//! parts of its identifiers (FIX-27); taking a row out needs exactly the text that was put in, which is why index and
//! un-index share one expression. The triggers are part of the file, so a 2.x window keeps the index right as well.

use super::{Db, LOG, list};
use crate::text::cjk;
use crate::types::MemoryKind;
use anyhow::Result;
use rusqlite::ErrorCode;

const TOKENIZER: &str = "tokenize='porter unicode61 remove_diacritics 2'";

/// The memories.
pub const SEMANTIC: &str = "brain_semantic_fts";
pub const EPISODIC: &str = "brain_episodic_fts";
/// The recipes, over `brain_recipe_lex`: the id of a recipe is a hash, and FTS5 needs a number.
pub const RECIPES: &str = "brain_recipes_fts";

/// MEM-75: the slower segment, a copy of the text of every memory in the Frozen tier.
pub const fn frozen_table(kind: MemoryKind) -> &'static str {
    match kind {
        MemoryKind::Semantic => "brain_semantic_fts_frozen",
        MemoryKind::Episodic => "brain_episodic_fts_frozen",
    }
}

fn create_semantic() -> String {
    format!(
        "CREATE VIRTUAL TABLE brain_semantic_fts USING fts5(
        title,
        content,
        keywords,
        expansion,
        content='brain_semantic',
        content_rowid='id',
        {TOKENIZER}
      )"
    )
}

fn create_episodic() -> String {
    format!(
        "CREATE VIRTUAL TABLE brain_episodic_fts USING fts5(
        content,
        content='brain_episodic',
        content_rowid='id',
        {TOKENIZER}
      )"
    )
}

fn create_frozen() -> [String; 2] {
    [
        format!(
            "CREATE VIRTUAL TABLE IF NOT EXISTS brain_semantic_fts_frozen USING fts5(
      title,
      content,
      keywords,
      {TOKENIZER}
    )"
        ),
        format!(
            "CREATE VIRTUAL TABLE IF NOT EXISTS brain_episodic_fts_frozen USING fts5(
      content,
      {TOKENIZER}
    )"
        ),
    ]
}

/// What the index holds for the text of a row: the text with its CJK pairs, and the parts of its identifiers.
fn content_sql(row: &str) -> Result<String> {
    Ok(format!("({} || ' ' || ifnull({row}lex_extra, ''))", cjk::expand_sql(&format!("{row}content"))?))
}

/// The indexed values of a semantic row; `row` is `new.`, `old.` or nothing.
fn semantic_values(row: &str) -> Result<String> {
    Ok(format!(
        "{row}id, {}, {}, {}, ifnull({row}expansion_terms, '')",
        cjk::expand_sql(&format!("{row}title"))?,
        content_sql(row)?,
        cjk::expand_sql(&format!("{row}keywords"))?
    ))
}

fn memory_triggers() -> Result<Vec<(&'static str, String)>> {
    let (new, old) = (semantic_values("new.")?, semantic_values("old.")?);
    let (new_turn, old_turn) = (content_sql("new.")?, content_sql("old.")?);
    let index = format!(
        "INSERT INTO brain_semantic_fts(rowid, title, content, keywords, expansion)
        VALUES ({new});"
    );
    let unindex = format!(
        "INSERT INTO brain_semantic_fts(brain_semantic_fts, rowid, title, content, keywords, expansion)
        VALUES ('delete', {old});"
    );
    let index_turn = format!(
        "INSERT INTO brain_episodic_fts(rowid, content)
        VALUES (new.id, {new_turn});"
    );
    let unindex_turn = format!(
        "INSERT INTO brain_episodic_fts(brain_episodic_fts, rowid, content)
        VALUES ('delete', old.id, {old_turn});"
    );
    let trigger = |name: &'static str, event: &str, body: &[&str]| {
        (name, format!("CREATE TRIGGER {name} AFTER {event} BEGIN\n        {}\n      END", body.join("\n        ")))
    };
    Ok(vec![
        trigger("brain_semantic_fts_insert", "INSERT ON brain_semantic", &[&index]),
        trigger("brain_semantic_fts_delete", "DELETE ON brain_semantic", &[&unindex]),
        trigger("brain_semantic_fts_update", "UPDATE ON brain_semantic", &[&unindex, &index]),
        trigger("brain_episodic_fts_insert", "INSERT ON brain_episodic", &[&index_turn]),
        trigger("brain_episodic_fts_delete", "DELETE ON brain_episodic", &[&unindex_turn]),
        trigger("brain_episodic_fts_update", "UPDATE ON brain_episodic", &[&unindex_turn, &index_turn]),
    ])
}

/// Makes `triggers` the ones of the file. They are replaced only when they differ, so opening a current brain writes
/// nothing (2.x replaced them at every start). True when one of an older kind was there.
fn install_triggers(db: &Db, triggers: &[(&str, String)]) -> Result<bool> {
    let mut outdated = false;
    for (name, sql) in triggers {
        let present: Option<String> = db.value("SELECT sql FROM sqlite_master WHERE type = 'trigger' AND name = ?", [name])?;
        if present.as_ref() == Some(sql) {
            continue;
        }
        outdated |= present.is_some_and(|present| !present.contains("cjk_seq"));
        db.batch(&format!("DROP TRIGGER IF EXISTS {name};\n{sql};"))?;
    }
    Ok(outdated)
}

/// Creates what is missing and rebuilds an index that an older version laid out differently.
pub(super) fn install(db: &Db) -> Result<()> {
    db.atomic(|| {
        let layout = |table: &str| db.value::<String>("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?", [table]);
        // NEW-12: an index from before the `expansion` column has three columns. One that is not there yet has to take in
        // the memories that are.
        let laid_out = layout(SEMANTIC)?.is_some_and(|sql| sql.contains("expansion")) && layout(EPISODIC)?.is_some();
        for sql in create_frozen() {
            db.batch(&sql)?;
        }
        let old_text = install_triggers(db, &memory_triggers()?)?;
        if !laid_out || old_text {
            rebuild(db)?;
        }
        install_recipes(db)
    })
}

/// Indexes every memory again. `delete-all` corrupts an index without its own text, so the tables are made anew.
pub fn rebuild(db: &Db) -> Result<()> {
    db.atomic(|| {
        db.batch("DROP TABLE IF EXISTS brain_semantic_fts; DROP TABLE IF EXISTS brain_episodic_fts;")?;
        db.batch(&create_semantic())?;
        db.batch(&create_episodic())?;
        db.batch(&format!("INSERT INTO brain_semantic_fts(rowid, title, content, keywords, expansion) SELECT {} FROM brain_semantic", semantic_values("")?))?;
        db.batch(&format!("INSERT INTO brain_episodic_fts(rowid, content) SELECT id, {} FROM brain_episodic", content_sql("")?))?;
        db.batch("DROP TABLE IF EXISTS brain_semantic_fts_frozen; DROP TABLE IF EXISTS brain_episodic_fts_frozen;")?;
        for sql in create_frozen() {
            db.batch(&sql)?;
        }
        sync_frozen(db)
    })
}

/// Runs a search of an index. A damaged index is made anew from the tables and asked once more: the memories themselves
/// are elsewhere, so nothing is lost.
pub fn search<T>(db: &Db, query: impl Fn() -> Result<T>) -> Result<T> {
    let found = query();
    let Err(error) = &found else { return found };
    let damaged = matches!(error.downcast_ref(), Some(rusqlite::Error::SqliteFailure(failure, _)) if failure.code == ErrorCode::DatabaseCorrupt);
    if !damaged {
        return found;
    }
    LOG.warn(format_args!("the search index of the brain is damaged and is built again: {error:#}"));
    rebuild(db)?;
    rebuild_recipes(db)?;
    query()
}

// ── Frozen segment ────────────────────────────────────────────────────────

/// Puts these memories, which are Frozen now, into the frozen segment.
pub fn freeze(db: &Db, kind: MemoryKind, ids: &[i64]) -> Result<()> {
    put_frozen(db, kind, "m.id IN (SELECT value FROM json_each(?1))", &list(ids))
}

/// Writes the rows of `which` that the segment does not hold, or holds with another text.
fn put_frozen(db: &Db, kind: MemoryKind, which: &str, ids: &str) -> Result<()> {
    let (table, frozen) = (kind.table(), frozen_table(kind));
    let columns: &[&str] = match kind {
        MemoryKind::Semantic => &["title", "content", "keywords"],
        MemoryKind::Episodic => &["content"],
    };
    // `?1` is always bound; `which` may not use it.
    let of = |table: &str| columns.iter().map(|column| format!("ifnull({table}.{column}, '')")).collect::<Vec<_>>().join(", ");
    let sql = format!(
        "SELECT m.id, f.rowid IS NOT NULL, {}, {} FROM {table} m LEFT JOIN {frozen} f ON f.rowid = m.id
          WHERE m.tombstoned_at IS NULL AND ?1 IS NOT NULL AND {which}",
        of("m"),
        of("f")
    );
    let mut statement = db.connection().prepare_cached(&sql)?;
    let mut rows = statement.query([ids])?;
    let mut changed: Vec<(i64, bool, Vec<String>)> = Vec::new();
    while let Some(row) = rows.next()? {
        let texts = |from: usize| (from..from + columns.len()).map(|column| row.get::<_, String>(column)).collect::<rusqlite::Result<Vec<_>>>();
        let text: Vec<String> = texts(2)?.iter().map(|text| cjk::expand(text)).collect();
        let present: bool = row.get(1)?;
        if !present || texts(2 + columns.len())? != text {
            changed.push((row.get(0)?, present, text));
        }
    }
    let insert = format!("INSERT INTO {frozen}(rowid, {}) VALUES (?{})", columns.join(", "), ", ?".repeat(columns.len()));
    for (id, present, text) in changed {
        if present {
            thaw(db, kind, &[id])?;
        }
        let values: [&dyn rusqlite::ToSql; 1] = [&id];
        db.run(&insert, rusqlite::params_from_iter(values.into_iter().chain(text.iter().map(|text| text as &dyn rusqlite::ToSql))))?;
    }
    Ok(())
}

/// Takes these memories out of the frozen segment: they were thawed or erased. (2.x sent the `delete` command of an index
/// without text, which this table refuses, and ignored the refusal: the words of an erased memory stayed in the file.)
pub fn thaw(db: &Db, kind: MemoryKind, ids: &[i64]) -> Result<()> {
    let sql = format!("DELETE FROM {} WHERE rowid IN (SELECT value FROM json_each(?))", frozen_table(kind));
    db.run(&sql, [list(ids)])?;
    Ok(())
}

/// Makes the frozen segment hold the memories of the Frozen tier and no other.
pub fn sync_frozen(db: &Db) -> Result<()> {
    db.atomic(|| {
        for kind in [MemoryKind::Semantic, MemoryKind::Episodic] {
            let (table, frozen) = (kind.table(), frozen_table(kind));
            let now_frozen = format!("SELECT id FROM {table} WHERE tombstoned_at IS NULL AND tier = 'frozen'");
            db.run(&format!("DELETE FROM {frozen} WHERE rowid NOT IN ({now_frozen})"), [])?;
            put_frozen(db, kind, "m.tier = 'frozen'", "")?;
        }
        Ok(())
    })
}

/// Whether the row `id` of a query is in an index, which may be missing. A plain `SELECT` of the live index would read its
/// table instead.
pub fn is_indexed_sql(db: &Db, kind: MemoryKind) -> Result<String> {
    let live = if kind == MemoryKind::Semantic { SEMANTIC } else { EPISODIC };
    let mut sql = "(0".to_owned();
    for (table, id) in [(format!("{live}_docsize"), "id"), (frozen_table(kind).to_owned(), "rowid")] {
        if db.exists("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?", [&table])? {
            sql.push_str(&format!(" OR id IN (SELECT {id} FROM {table})"));
        }
    }
    Ok(sql + ")")
}

/// The memories in the frozen segment.
pub fn frozen_ids(db: &Db, kind: MemoryKind) -> Result<Vec<i64>> {
    db.values(&format!("SELECT rowid FROM {}", frozen_table(kind)), [])
}

// ── Recipes (MEM-34) ──────────────────────────────────────────────────────

/// The paths of a recipe's steps, whole and cut at `/` and `.`: `src/Button.tsx src Button tsx`.
fn paths_sql(recipe: &str) -> String {
    format!(
        "(
    SELECT ifnull(group_concat(path || ' ' || replace(replace(path, '/', ' '), '.', ' '), ' '), '')
    FROM brain_recipe_steps
    WHERE recipe_id = {recipe} AND path != ''
  )"
    )
}

fn recipe_values(row: &str) -> Result<String> {
    let text = ["title", "intent_text", "intent_fingerprint", "paths"].map(|column| cjk::expand_sql(&format!("{row}{column}")));
    let text = text.into_iter().collect::<Result<Vec<_>>>()?;
    Ok(format!("{row}id, {row}recipe_id, {}", text.join(", ")))
}

fn recipe_triggers() -> Result<Vec<(&'static str, String)>> {
    let add = format!(
        "INSERT OR IGNORE INTO brain_recipe_lex(recipe_id, title, intent_text, intent_fingerprint, paths)
      VALUES (new.id, new.title, new.intent_text, new.intent_fingerprint, {});",
        paths_sql("new.id")
    );
    let refresh = |row: &str| {
        format!(
            "
    UPDATE brain_recipe_lex
       SET paths = {}
     WHERE recipe_id = {row}.recipe_id
  ;",
            paths_sql(&format!("{row}.recipe_id"))
        )
    };
    let columns = "rowid, recipe_id, title, intent_text, intent_fingerprint, paths";
    let index = format!("INSERT INTO brain_recipes_fts({columns})\n      VALUES ({});", recipe_values("new.")?);
    let unindex = format!("INSERT INTO brain_recipes_fts(brain_recipes_fts, {columns})\n      VALUES ('delete', {});", recipe_values("old.")?);
    let trigger = |name: &'static str, event: &str, body: &str| (name, format!("CREATE TRIGGER {name} AFTER {event} BEGIN\n      {body}\n    END"));
    Ok(vec![
        trigger("brain_recipe_lex_insert", "INSERT ON brain_recipes", &add),
        trigger(
            "brain_recipe_lex_update",
            "UPDATE ON brain_recipes",
            &format!(
                "UPDATE brain_recipe_lex
         SET title = new.title,
             intent_text = new.intent_text,
             intent_fingerprint = new.intent_fingerprint
       WHERE recipe_id = new.id;
      {add}"
            ),
        ),
        trigger("brain_recipe_lex_delete", "DELETE ON brain_recipes", "DELETE FROM brain_recipe_lex WHERE recipe_id = old.id;"),
        trigger("brain_recipe_lex_steps_insert", "INSERT ON brain_recipe_steps", &refresh("new")),
        trigger("brain_recipe_lex_steps_update", "UPDATE ON brain_recipe_steps", &refresh("new")),
        trigger("brain_recipe_lex_steps_delete", "DELETE ON brain_recipe_steps", &refresh("old")),
        trigger("brain_recipes_fts_insert", "INSERT ON brain_recipe_lex", &index),
        trigger("brain_recipes_fts_delete", "DELETE ON brain_recipe_lex", &unindex),
        trigger("brain_recipes_fts_update", "UPDATE ON brain_recipe_lex", &format!("{unindex}\n      {index}")),
    ])
}

const CREATE_RECIPES: &str = "CREATE VIRTUAL TABLE brain_recipes_fts USING fts5(
        recipe_id UNINDEXED,
        title,
        intent_text,
        intent_fingerprint,
        paths,
        content='brain_recipe_lex',
        content_rowid='id',
        tokenize='porter unicode61 remove_diacritics 2'
      )";

fn install_recipes(db: &Db) -> Result<()> {
    let present = db.exists("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?", [RECIPES])?;
    // Only the triggers of the index name `cjk_seq`; those of the lexical table are plain in every version.
    let before: Option<String> = db.value("SELECT sql FROM sqlite_master WHERE type = 'trigger' AND name = 'brain_recipes_fts_insert'", [])?;
    install_triggers(db, &recipe_triggers()?)?;
    if !present || before.is_some_and(|sql| !sql.contains("cjk_seq")) {
        return rebuild_recipes(db);
    }
    fill_recipe_lex(db)
}

/// Brings the lexical table in line with the recipes; its triggers index what is new.
pub fn fill_recipe_lex(db: &Db) -> Result<()> {
    db.run("DELETE FROM brain_recipe_lex WHERE recipe_id NOT IN (SELECT id FROM brain_recipes)", [])?;
    db.run(
        &format!(
            "INSERT OR IGNORE INTO brain_recipe_lex (recipe_id, title, intent_text, intent_fingerprint, paths)
             SELECT r.id, r.title, r.intent_text, r.intent_fingerprint, {}
               FROM brain_recipes r
              WHERE NOT EXISTS (SELECT 1 FROM brain_recipe_lex l WHERE l.recipe_id = r.id)",
            paths_sql("r.id")
        ),
        [],
    )?;
    Ok(())
}

/// Indexes every recipe again.
pub fn rebuild_recipes(db: &Db) -> Result<()> {
    db.atomic(|| {
        // Without its triggers and its table the index does not follow the changes to the lexical table on the way.
        for name in ["insert", "delete", "update"] {
            db.batch(&format!("DROP TRIGGER IF EXISTS brain_recipes_fts_{name}"))?;
        }
        db.batch("DROP TABLE IF EXISTS brain_recipes_fts")?;
        fill_recipe_lex(db)?;
        db.batch(CREATE_RECIPES)?;
        db.batch(&format!(
            "INSERT INTO brain_recipes_fts(rowid, recipe_id, title, intent_text, intent_fingerprint, paths) SELECT {} FROM brain_recipe_lex",
            recipe_values("")?
        ))?;
        install_triggers(db, &recipe_triggers()?).map(drop)
    })
}
