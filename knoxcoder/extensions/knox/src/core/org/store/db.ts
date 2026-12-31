/**
 * org.sqlite connection, pragmas, and data safety (ORG-003).
 *
 * Same rules as Memory Brain (`brain/store/dbSafety.ts`):
 *  - `PRAGMA user_version` is the schema version.
 *  - Before migrating an existing file, `VACUUM INTO backups/` (newest 3 kept).
 *  - A file that is definitely corrupt is moved aside as `*.corrupt-<ts>`.
 * One difference: a database written by a *newer* Knox is refused and left
 * untouched. Org rows feed workflow guards, so reading a schema we do not
 * know is worse than not opening the board.
 */

import fs from "node:fs";
import path from "node:path";

import { open } from "sqlite";
import sqlite3 from "sqlite3";

/** Subset of the `sqlite` package's Database the org store uses. */
export interface OrgDb {
  exec(sql: string): Promise<unknown>;
  run(sql: string, params?: unknown[]): Promise<{ changes?: number }>;
  get<T = Record<string, unknown>>(sql: string, params?: unknown[]): Promise<T | undefined>;
  all<T = Record<string, unknown>>(sql: string, params?: unknown[]): Promise<T[]>;
  close(): Promise<void>;
}

export type OrgDbOpener = (filename: string) => Promise<OrgDb>;

/** Production opener: the same `sqlite` + `sqlite3` pair Memory Brain uses. */
export const openSqliteOrgDb: OrgDbOpener = async (filename) => {
  const db = await open({ filename, driver: sqlite3.Database });
  return {
    exec: (sql) => db.exec(sql),
    run: (sql, params = []) => db.run(sql, params),
    get: (sql, params = []) => db.get(sql, params),
    all: (sql, params = []) => db.all(sql, params),
    close: () => db.close(),
  };
};

export const ORG_KEEP_BACKUPS = 3;

export type OrgStoreErrorCode =
  | "invalid_row"
  | "invalid_actor"
  | "not_found"
  | "unreadable_row"
  | "newer_schema"
  | "closed";

export class OrgStoreError extends Error {
  constructor(
    readonly code: OrgStoreErrorCode,
    message: string,
  ) {
    super(message);
    this.name = "OrgStoreError";
  }
}

export async function applyOrgPragmas(db: OrgDb): Promise<void> {
  await db.exec("PRAGMA busy_timeout = 5000;");
  await db.exec("PRAGMA journal_mode = WAL;");
  await db.exec("PRAGMA synchronous = NORMAL;");
  await db.exec("PRAGMA foreign_keys = ON;");
  // Erased rows must not linger in free pages (contract I-10).
  await db.exec("PRAGMA secure_delete = ON;");
}

function stamp(): string {
  return new Date().toISOString().replace(/[:.]/g, "-");
}

export function orgBackupsDir(dbPath: string): string {
  return path.join(path.dirname(dbPath), "backups");
}

function pruneBackups(dir: string): void {
  const files = fs
    .readdirSync(dir)
    .filter((f) => f.startsWith("org-v") && f.endsWith(".sqlite"))
    .sort();
  for (const f of files.slice(0, Math.max(0, files.length - ORG_KEEP_BACKUPS))) {
    try {
      fs.unlinkSync(path.join(dir, f));
    } catch {
      // best effort
    }
  }
}

/** Copy the open database (WAL folded in) to `backups/`. */
export async function backupOrgDb(db: OrgDb, dbPath: string, fromVersion: number): Promise<string> {
  const dir = orgBackupsDir(dbPath);
  fs.mkdirSync(dir, { recursive: true });
  let dest = path.join(dir, `org-v${fromVersion}-${stamp()}.sqlite`);
  for (let n = 1; fs.existsSync(dest); n++) {
    dest = path.join(dir, `org-v${fromVersion}-${stamp()}-${n}.sqlite`);
  }
  await db.exec("PRAGMA wal_checkpoint(TRUNCATE);").catch(() => {});
  await db.run("VACUUM INTO ?", [dest]);
  pruneBackups(dir);
  return dest;
}

/** True only for errors that mean the file is not a usable sqlite database. */
export function isCorruptionError(error: unknown): boolean {
  const e = error as { code?: unknown; errcode?: unknown; message?: unknown };
  const code = String(e?.code ?? "");
  if (code === "SQLITE_CORRUPT" || code === "SQLITE_NOTADB") {
    return true;
  }
  // Primary result codes 11 (CORRUPT) / 26 (NOTADB) for drivers that expose numbers.
  const errcode = Number(e?.errcode);
  if (errcode === 11 || errcode === 26) {
    return true;
  }
  return /file is not a database|database disk image is malformed/i.test(String(e?.message ?? ""));
}

/** Move a corrupt database (and its WAL / SHM) aside. Returns the new path. */
export function moveCorruptAside(dbPath: string): string {
  const dest = `${dbPath}.corrupt-${stamp()}`;
  fs.renameSync(dbPath, dest);
  for (const ext of ["-wal", "-shm"]) {
    if (fs.existsSync(dbPath + ext)) {
      try {
        fs.renameSync(dbPath + ext, dest + ext);
      } catch {
        // best effort
      }
    }
  }
  return dest;
}

/** A `-wal` / `-shm` without its database belongs to a different file; drop it. */
export function removeOrphanWal(dbPath: string): void {
  if (fs.existsSync(dbPath)) {
    return;
  }
  for (const ext of ["-wal", "-shm"]) {
    try {
      fs.unlinkSync(dbPath + ext);
    } catch {
      // absent
    }
  }
}
