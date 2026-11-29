/**
 * org.sqlite schema and migrations (ORG-003).
 *
 * Rows are validated JSON (`org/types.ts` is the single source of shape);
 * columns only hold what queries filter or sort on. Migration `i` takes the
 * database from `user_version = i` to `i + 1`. Append a step and the schema
 * version follows; never edit a shipped step.
 */

import type { OrgDb } from "./db";
import { ORG_EVENTS_DDL } from "./events";

export type OrgMigration = (db: OrgDb) => Promise<void>;

export const ORG_MIGRATIONS: readonly OrgMigration[] = [
  // v0 → v1: rows (projection), append-only event log, id counters, full-text index.
  async (db) => {
    await db.exec(ORG_EVENTS_DDL);
    await db.exec(`
      CREATE TABLE org_rows (
        rid            INTEGER PRIMARY KEY,
        kind           TEXT    NOT NULL,
        id             TEXT    NOT NULL,
        schema_version INTEGER NOT NULL,
        state          TEXT,
        body           TEXT    NOT NULL,
        updated_at     INTEGER NOT NULL,
        UNIQUE (kind, id)
      );
      CREATE INDEX org_rows_kind_state ON org_rows (kind, state, updated_at);
      CREATE TABLE org_counters (
        kind TEXT PRIMARY KEY,
        next INTEGER NOT NULL
      ) WITHOUT ROWID;
      CREATE VIRTUAL TABLE org_fts USING fts5(
        kind UNINDEXED,
        id UNINDEXED,
        text,
        tokenize = 'unicode61 remove_diacritics 2'
      );
    `);
    // Deleted rows are removed from the index b-tree, not just shadowed (I-10).
    // Needs SQLite 3.42+; older builds still delete, only less thoroughly.
    await db
      .exec("INSERT INTO org_fts (org_fts, rank) VALUES ('secure-delete', 1);")
      .catch(() => {});
  },
];

export const ORG_DB_SCHEMA_VERSION = ORG_MIGRATIONS.length;
