/**
 * Per-project org store (ORG-003 / ORG-004): `~/.knoxcoder/org/<projectId>/org.sqlite`.
 *
 * - One file per workspace root; `projectId` is the same hash Memory Brain
 *   uses (`brain/projectScope.ts` `hashProjectId`).
 * - Every row is validated by `org/types.ts` on write *and* on read. A row
 *   that no longer parses is reported as unreadable, never returned as if
 *   it were fine, and never silently treated as absent by `get`.
 * - Every mutation names an actor and appends one `org_events` row in the
 *   same transaction as the projection update (`org_rows` + `org_fts`).
 *   Triggers keep the log append-only; erasure may only blank bodies.
 *   `verify` checks the hash chain and projection drift; `rebuildProjection`
 *   replays the log. `revertTo` undoes by appending, never by rewriting.
 * - The store is low level: it does not enforce workflow guards (ORG-023)
 *   or separation of duties (`policy.ts`). Callers above it do.
 * - Writes are serialised on the connection and run in `BEGIN IMMEDIATE`
 *   transactions; two windows share the file through WAL + busy_timeout, and
 *   open / migrate runs under a file lock.
 */

import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { withFileLock } from "../../util/fileLock.js";
import { KNOX_GLOBAL_DIR_NAME } from "../../util/globalDirName.js";
import {
  artifactKindOf,
  formatOrgId,
  ORG_ID_PREFIXES,
  ORG_ROW_SCHEMAS,
  parseOrgRow,
  type OrgArtifactKind,
  type OrgRow,
  type OrgRowKind,
} from "../types";
import {
  applyOrgPragmas,
  backupOrgDb,
  isCorruptionError,
  moveCorruptAside,
  openSqliteOrgDb,
  OrgStoreError,
  removeOrphanWal,
  type OrgDb,
  type OrgDbOpener,
} from "./db";
import {
  canonicalJson,
  chainHash,
  MAX_REASON_CHARS,
  sha256,
  validActor,
  type OrgEvent,
  type OrgEventOp,
  type OrgMutationMeta,
} from "./events";
import { orgIndexText, orgMatchQuery, orgSearchableText } from "./fts";
import { ORG_MIGRATIONS, type OrgMigration } from "./schema";

export const ORG_DIR_NAME = "org";
export const ORG_DB_FILE = "org.sqlite";

/** Same derivation as `hashProjectId` (not imported: that module pulls in the Brain). */
export function orgProjectId(workspaceDir: string): string {
  return createHash("sha256").update(workspaceDir).digest("hex").slice(0, 32);
}

/** `KNOX_GLOBAL_DIR` or `~/.knoxcoder`. Never `~/.knox` (contract I-9). */
export function orgGlobalRoot(): string {
  return (process.env.KNOX_GLOBAL_DIR ?? path.join(os.homedir(), KNOX_GLOBAL_DIR_NAME)).replace(
    /[\\/]+$/,
    "",
  );
}

export function orgStorePath(workspaceDir: string, globalDir = orgGlobalRoot()): string {
  if (!workspaceDir.trim()) {
    throw new Error("org store needs a workspace directory");
  }
  return path.join(globalDir, ORG_DIR_NAME, orgProjectId(workspaceDir), ORG_DB_FILE);
}

export interface OpenOrgStoreOptions {
  workspaceDir: string;
  /** Overrides the global root (tests). */
  globalDir?: string;
  /** Overrides the sqlite driver (tests). */
  openDb?: OrgDbOpener;
  /** Event timestamps (tests). Default `Date.now`. */
  now?: () => number;
  /** @internal Tests only: replace the migration list. */
  migrations?: readonly OrgMigration[];
}

export interface OrgStoreOpenInfo {
  path: string;
  /** `user_version` found on open (0 = new file). */
  fromVersion: number;
  schemaVersion: number;
  backupPath?: string;
  corruptPath?: string;
}

export interface OrgListOptions {
  /** Filter on the row's `state` (or a seat's `status`). */
  states?: readonly string[];
  limit?: number;
  offset?: number;
}

export interface OrgListResult<K extends OrgRowKind> {
  /** Most recently updated first. */
  rows: OrgRow<K>[];
  /** Ids whose stored row no longer validates. */
  unreadable: string[];
}

export interface OrgSearchHit {
  kind: OrgRowKind;
  id: string;
  /** Higher is better (negated BM25). */
  score: number;
}

export interface OrgEventQuery {
  /** Only events with `seq` greater than this. */
  afterSeq?: number;
  kind?: OrgRowKind;
  id?: string;
  limit?: number;
}

export interface OrgVerifyResult {
  ok: boolean;
  events: number;
  /** First problems found (capped). */
  problems: string[];
}

export interface OrgEraseResult {
  existed: boolean;
  /** Event bodies blanked. */
  scrubbed: number;
}

interface StoredRow {
  id: string;
  body: string;
}

interface EventRow {
  seq: number;
  at: number;
  actor: string;
  kind: OrgRowKind;
  id: string;
  op: OrgEventOp;
  before_hash: string | null;
  after_hash: string | null;
  reason: string | null;
  body: string | null;
  chain: string;
}

const MAX_LIST = 1_000;
const MAX_SEARCH = 200;
const MAX_EVENTS = 5_000;
const VERIFY_PAGE = 1_000;
const MAX_PROBLEMS = 20;

function rowState(row: Record<string, unknown>): string | null {
  const value = row.state ?? row.status;
  return typeof value === "string" ? value : null;
}

function rowUpdatedAt(row: Record<string, unknown>, fallback: number): number {
  for (const key of ["updatedAt", "createdAt", "at"]) {
    const value = row[key];
    if (typeof value === "number") {
      return value;
    }
  }
  return fallback;
}

function isArtifactKind(kind: OrgRowKind): kind is OrgArtifactKind {
  return kind in ORG_ID_PREFIXES;
}

function isRowKind(kind: string): kind is OrgRowKind {
  return kind in ORG_ROW_SCHEMAS;
}

function clamp(value: number | undefined, fallback: number, max: number): number {
  if (value === undefined || !Number.isFinite(value)) {
    return fallback;
  }
  return Math.min(Math.max(0, Math.floor(value)), max);
}

function toEvent(r: EventRow): OrgEvent {
  let row: unknown = null;
  if (r.body !== null) {
    try {
      row = JSON.parse(r.body);
    } catch {
      row = null;
    }
  }
  return {
    seq: Number(r.seq),
    at: Number(r.at),
    actor: r.actor,
    kind: r.kind,
    id: r.id,
    op: r.op,
    beforeHash: r.before_hash,
    afterHash: r.after_hash,
    reason: r.reason,
    row,
    chain: r.chain,
  };
}

/** A committed `put` that changed a row (ORG-104 hooks). `before` is the previous row, if any. */
export interface OrgPutEvent {
  kind: OrgRowKind;
  row: unknown;
  before?: unknown;
  actor: string;
  reason?: string;
}
export type OrgPutObserver = (event: OrgPutEvent) => void;

export class OrgStore {
  private tail: Promise<unknown> = Promise.resolve();
  private closed = false;
  private readonly observers = new Set<OrgPutObserver>();

  /** Called after each committed put that changed a row. Observers must not throw (errors are dropped). */
  observe(observer: OrgPutObserver): () => void {
    this.observers.add(observer);
    return () => void this.observers.delete(observer);
  }

  constructor(
    private readonly db: OrgDb,
    readonly info: OrgStoreOpenInfo,
    private readonly now: () => number = Date.now,
  ) {}

  /** Allocate the next id of an artifact kind (`KX-1`, `KX-2`, …). */
  async nextId(kind: OrgArtifactKind): Promise<string> {
    return this.transaction(async () => {
      await this.db.run(
        `INSERT INTO org_counters (kind, next) VALUES (?, 1)
         ON CONFLICT (kind) DO UPDATE SET next = next + 1`,
        [kind],
      );
      const row = await this.db.get<{ next: number }>(
        "SELECT next FROM org_counters WHERE kind = ?",
        [kind],
      );
      return formatOrgId(kind, Number(row?.next));
    });
  }

  /**
   * Validate and upsert one row, re-index it, and append a `put` event.
   * Writing a row identical to the stored one is a no-op (no event).
   */
  async put<K extends OrgRowKind>(kind: K, raw: unknown, meta: OrgMutationMeta): Promise<OrgRow<K>> {
    const reason = this.checkMeta(meta);
    const parsed = parseOrgRow(kind, raw);
    if (!parsed.ok) {
      throw new OrgStoreError("invalid_row", parsed.error);
    }
    const row = parsed.value;
    const record = row as unknown as Record<string, unknown>;
    const id = record.id as string;
    const body = canonicalJson(row);
    const afterHash = sha256(body);
    const commit: { changed?: { before?: string } } = {};
    await this.transaction(async () => {
      const existing = await this.db.get<{ rid: number; body: string }>(
        "SELECT rid, body FROM org_rows WHERE kind = ? AND id = ?",
        [kind, id],
      );
      const beforeHash = existing ? sha256(existing.body) : null;
      if (beforeHash === afterHash) {
        return;
      }
      const at = this.now();
      await this.writeProjection(kind, row, body, at);
      await this.appendEvent({ at, actor: meta.actor, kind, id, op: "put", beforeHash, afterHash, reason, body });
      commit.changed = { before: existing?.body };
    });
    const changed = commit.changed;
    if (changed && this.observers.size) {
      let before: unknown;
      try {
        before = changed.before === undefined ? undefined : JSON.parse(changed.before);
      } catch {
        before = undefined;
      }
      for (const observer of this.observers) {
        try {
          observer({ kind, row, before, actor: meta.actor, reason: reason ?? undefined });
        } catch {
          // an observer never breaks a write
        }
      }
    }
    return row;
  }

  /** Delete a row and its index entry and append a `remove` event. History keeps its bodies. */
  async remove(kind: OrgRowKind, id: string, meta: OrgMutationMeta): Promise<boolean> {
    const reason = this.checkMeta(meta);
    return this.transaction(async () => {
      const existing = await this.deleteProjection(kind, id);
      if (existing === undefined) {
        return false;
      }
      await this.appendEvent({
        at: this.now(),
        actor: meta.actor,
        kind,
        id,
        op: "remove",
        beforeHash: sha256(existing),
        afterHash: null,
        reason,
        body: null,
      });
      return true;
    });
  }

  /**
   * Erasure (contract I-10): delete the row and index entry, blank every
   * event body for it, and append an `erase` event. Hashes and the chain stay,
   * so history remains verifiable without holding the content.
   */
  async erase(kind: OrgRowKind, id: string, meta: OrgMutationMeta): Promise<OrgEraseResult> {
    const reason = this.checkMeta(meta);
    return this.transaction(async () => {
      const existing = await this.deleteProjection(kind, id);
      const scrubbed = await this.db.run(
        "UPDATE org_events SET body = NULL WHERE kind = ? AND id = ? AND body IS NOT NULL",
        [kind, id],
      );
      await this.appendEvent({
        at: this.now(),
        actor: meta.actor,
        kind,
        id,
        op: "erase",
        beforeHash: existing === undefined ? null : sha256(existing),
        afterHash: null,
        reason,
        body: null,
      });
      return { existed: existing !== undefined, scrubbed: Number(scrubbed.changes ?? 0) };
    });
  }

  /**
   * Undo by appending: write the row exactly as event `seq` left it. Fails
   * with `not_found` if that event is not a `put` of this row or its body was
   * erased, and with `invalid_row` if the old row no longer validates.
   */
  async revertTo<K extends OrgRowKind>(
    kind: K,
    id: string,
    seq: number,
    meta: OrgMutationMeta,
  ): Promise<OrgRow<K>> {
    this.assertOpen();
    const event = await this.db.get<{ body: string | null }>(
      "SELECT body FROM org_events WHERE seq = ? AND kind = ? AND id = ? AND op = 'put'",
      [seq, kind, id],
    );
    if (!event?.body) {
      throw new OrgStoreError("not_found", `no revertible put #${seq} for ${kind} ${id}`);
    }
    return this.put(kind, JSON.parse(event.body), {
      actor: meta.actor,
      reason: meta.reason ?? `revert to #${seq}`,
    });
  }

  /** The row, or undefined when absent. Throws `unreadable_row` if it no longer validates. */
  async get<K extends OrgRowKind>(kind: K, id: string): Promise<OrgRow<K> | undefined> {
    this.assertOpen();
    const stored = await this.db.get<StoredRow>(
      "SELECT id, body FROM org_rows WHERE kind = ? AND id = ?",
      [kind, id],
    );
    if (!stored) {
      return undefined;
    }
    const decoded = this.decode(kind, stored);
    if (!decoded) {
      throw new OrgStoreError("unreadable_row", `${kind} ${id} no longer validates`);
    }
    return decoded;
  }

  async list<K extends OrgRowKind>(kind: K, options: OrgListOptions = {}): Promise<OrgListResult<K>> {
    this.assertOpen();
    const params: unknown[] = [kind];
    let where = "kind = ?";
    if (options.states) {
      if (options.states.length === 0) {
        return { rows: [], unreadable: [] };
      }
      where += ` AND state IN (${options.states.map(() => "?").join(", ")})`;
      params.push(...options.states);
    }
    params.push(clamp(options.limit, MAX_LIST, MAX_LIST), clamp(options.offset, 0, Number.MAX_SAFE_INTEGER));
    const stored = await this.db.all<StoredRow>(
      `SELECT id, body FROM org_rows WHERE ${where}
       ORDER BY updated_at DESC, rid DESC LIMIT ? OFFSET ?`,
      params,
    );
    const rows: OrgRow<K>[] = [];
    const unreadable: string[] = [];
    for (const s of stored) {
      const decoded = this.decode(kind, s);
      if (decoded) {
        rows.push(decoded);
      } else {
        unreadable.push(s.id);
      }
    }
    return { rows, unreadable };
  }

  /** BM25 search over artifact text. Empty or term-less queries return []. */
  async search(
    query: string,
    options: { kinds?: readonly OrgRowKind[]; limit?: number } = {},
  ): Promise<OrgSearchHit[]> {
    this.assertOpen();
    const match = orgMatchQuery(query);
    if (!match || options.kinds?.length === 0) {
      return [];
    }
    const params: unknown[] = [match];
    let kindFilter = "";
    if (options.kinds) {
      kindFilter = ` AND kind IN (${options.kinds.map(() => "?").join(", ")})`;
      params.push(...options.kinds);
    }
    params.push(clamp(options.limit, 20, MAX_SEARCH));
    const hits = await this.db.all<{ kind: OrgRowKind; id: string; score: number }>(
      `SELECT kind, id, bm25(org_fts) AS score FROM org_fts
       WHERE org_fts MATCH ?${kindFilter}
       ORDER BY score LIMIT ?`,
      params,
    );
    return hits.map((h) => ({ kind: h.kind, id: h.id, score: -Number(h.score) }));
  }

  /** Events in `seq` order, oldest first. */
  async events(query: OrgEventQuery = {}): Promise<OrgEvent[]> {
    this.assertOpen();
    const where: string[] = ["seq > ?"];
    const params: unknown[] = [clamp(query.afterSeq, 0, Number.MAX_SAFE_INTEGER)];
    if (query.kind) {
      where.push("kind = ?");
      params.push(query.kind);
    }
    if (query.id) {
      where.push("id = ?");
      params.push(query.id);
    }
    params.push(clamp(query.limit, MAX_EVENTS, MAX_EVENTS));
    const rows = await this.db.all<EventRow>(
      `SELECT * FROM org_events WHERE ${where.join(" AND ")} ORDER BY seq LIMIT ?`,
      params,
    );
    return rows.map(toEvent);
  }

  /** Highest event seq (0 = empty log). Cheap: the GUI polls it. */
  async latestSeq(): Promise<number> {
    this.assertOpen();
    const row = await this.db.get<{ seq: number | null }>("SELECT max(seq) AS seq FROM org_events");
    return Number(row?.seq ?? 0);
  }

  /** Every event for one row, oldest first. */
  history(kind: OrgRowKind, id: string): Promise<OrgEvent[]> {
    return this.events({ kind, id });
  }

  /**
   * Check the log: chain continuity, body ↔ after_hash, ops, and that the
   * projection matches the latest event of every row (and has no row
   * without an event).
   */
  async verify(): Promise<OrgVerifyResult> {
    this.assertOpen();
    const problems: string[] = [];
    const note = (p: string) => {
      if (problems.length < MAX_PROBLEMS) {
        problems.push(p);
      }
    };
    let prev = "";
    let lastSeq = 0;
    let count = 0;
    const latest = new Map<string, { op: OrgEventOp; afterHash: string | null }>();
    for (;;) {
      const page = await this.db.all<EventRow>(
        "SELECT * FROM org_events WHERE seq > ? ORDER BY seq LIMIT ?",
        [lastSeq, VERIFY_PAGE],
      );
      if (page.length === 0) {
        break;
      }
      for (const r of page) {
        count++;
        const seq = Number(r.seq);
        const fields = {
          seq,
          at: Number(r.at),
          actor: r.actor,
          kind: r.kind,
          id: r.id,
          op: r.op,
          beforeHash: r.before_hash,
          afterHash: r.after_hash,
          reason: r.reason,
        };
        const expected = chainHash(prev, fields);
        if (expected !== r.chain) {
          note(`#${seq}: chain mismatch`);
        }
        prev = r.chain;
        if (r.body !== null && sha256(r.body) !== r.after_hash) {
          note(`#${seq}: body does not match after_hash`);
        }
        if (r.op === "put" ? r.after_hash === null : r.after_hash !== null) {
          note(`#${seq}: ${r.op} with wrong after_hash`);
        }
        if (!validActor(r.actor)) {
          note(`#${seq}: invalid actor`);
        }
        latest.set(`${r.kind}\u0000${r.id}`, { op: r.op, afterHash: r.after_hash });
        lastSeq = seq;
      }
    }
    const rows = await this.db.all<{ kind: string; id: string; body: string }>(
      "SELECT kind, id, body FROM org_rows",
    );
    const live = new Set<string>();
    for (const row of rows) {
      const key = `${row.kind}\u0000${row.id}`;
      live.add(key);
      const last = latest.get(key);
      if (!last || last.op !== "put") {
        note(`${row.kind} ${row.id}: row without a put event`);
      } else if (sha256(row.body) !== last.afterHash) {
        note(`${row.kind} ${row.id}: row differs from its last event`);
      }
    }
    for (const [key, last] of latest) {
      if (last.op === "put" && !live.has(key)) {
        note(`${key.replace("\u0000", " ")}: put event without a row`);
      }
    }
    return { ok: problems.length === 0, events: count, problems };
  }

  /**
   * Rebuild `org_rows` and `org_fts` from the log (recovery, bench replay).
   * Id counters are kept, so ids are never reused. Returns live row count
   * and the keys whose latest body is missing or no longer validates.
   */
  async rebuildProjection(): Promise<{ rows: number; unreadable: string[] }> {
    return this.transaction(async () => {
      await this.db.exec("DELETE FROM org_fts; DELETE FROM org_rows;");
      const latest = await this.db.all<EventRow>(
        `SELECT e.* FROM org_events e
         JOIN (SELECT kind, id, max(seq) AS seq FROM org_events GROUP BY kind, id) m
           ON e.seq = m.seq
         ORDER BY e.seq`,
      );
      let rows = 0;
      const unreadable: string[] = [];
      for (const e of latest) {
        if (e.op !== "put") {
          continue;
        }
        let raw: unknown;
        try {
          raw = e.body === null ? undefined : JSON.parse(e.body);
        } catch {
          raw = undefined;
        }
        const parsed = raw !== undefined && isRowKind(e.kind) ? parseOrgRow(e.kind, raw) : undefined;
        if (!parsed?.ok) {
          unreadable.push(`${e.kind} ${e.id}`);
          continue;
        }
        await this.writeProjection(e.kind, parsed.value, e.body as string, Number(e.at));
        rows++;
      }
      return { rows, unreadable };
    });
  }

  /**
   * Reclaim free pages (ORG-123): checkpoint the WAL and VACUUM. Rows and
   * events are untouched; the log stays append-only. Queued behind any write.
   */
  async compact(): Promise<{ pages: number; freePages: number }> {
    this.assertOpen();
    const run = this.tail.then(async () => {
      await this.db.exec("PRAGMA wal_checkpoint(TRUNCATE);");
      await this.db.exec("VACUUM;");
      await this.db.exec("PRAGMA wal_checkpoint(TRUNCATE);");
      const pages = Number((await this.db.get<{ page_count: number }>("PRAGMA page_count;"))?.page_count ?? 0);
      const freePages = Number((await this.db.get<{ freelist_count: number }>("PRAGMA freelist_count;"))?.freelist_count ?? 0);
      return { pages, freePages };
    });
    this.tail = run.catch(() => undefined);
    return run;
  }

  async close(): Promise<void> {
    if (this.closed) {
      return;
    }
    this.closed = true;
    await this.tail.catch(() => {});
    await this.db.close().catch(() => {});
  }

  private checkMeta(meta: OrgMutationMeta): string | null {
    this.assertOpen();
    if (!meta || !validActor(meta.actor)) {
      throw new OrgStoreError("invalid_actor", `invalid actor: ${String(meta?.actor)}`);
    }
    const reason = meta.reason?.trim();
    return reason ? reason.slice(0, MAX_REASON_CHARS) : null;
  }

  private async writeProjection<K extends OrgRowKind>(
    kind: K,
    row: OrgRow<K>,
    body: string,
    at: number,
  ): Promise<void> {
    const record = row as unknown as Record<string, unknown>;
    const id = record.id as string;
    await this.db.run(
      `INSERT INTO org_rows (kind, id, schema_version, state, body, updated_at)
       VALUES (?, ?, ?, ?, ?, ?)
       ON CONFLICT (kind, id) DO UPDATE SET
         schema_version = excluded.schema_version,
         state = excluded.state,
         body = excluded.body,
         updated_at = excluded.updated_at`,
      [kind, id, record.schemaVersion, rowState(record), body, rowUpdatedAt(record, at)],
    );
    const stored = await this.db.get<{ rid: number }>(
      "SELECT rid FROM org_rows WHERE kind = ? AND id = ?",
      [kind, id],
    );
    const rid = Number(stored?.rid);
    await this.db.run("DELETE FROM org_fts WHERE rowid = ?", [rid]);
    const text = orgSearchableText(kind, row);
    if (text) {
      await this.db.run("INSERT INTO org_fts (rowid, kind, id, text) VALUES (?, ?, ?, ?)", [
        rid,
        kind,
        id,
        orgIndexText(text),
      ]);
    }
    // An explicitly numbered row keeps the counter ahead of it.
    if (isArtifactKind(kind) && artifactKindOf(id) === kind) {
      const n = Number(id.slice(id.lastIndexOf("-") + 1));
      await this.db.run(
        `INSERT INTO org_counters (kind, next) VALUES (?, ?)
         ON CONFLICT (kind) DO UPDATE SET next = max(next, excluded.next)`,
        [kind, n],
      );
    }
  }

  /** Delete row + index entry. Returns the old body, or undefined if absent. */
  private async deleteProjection(kind: OrgRowKind, id: string): Promise<string | undefined> {
    const existing = await this.db.get<{ rid: number; body: string }>(
      "SELECT rid, body FROM org_rows WHERE kind = ? AND id = ?",
      [kind, id],
    );
    if (!existing) {
      return undefined;
    }
    await this.db.run("DELETE FROM org_fts WHERE rowid = ?", [existing.rid]);
    await this.db.run("DELETE FROM org_rows WHERE rid = ?", [existing.rid]);
    return existing.body;
  }

  /** Must run inside `transaction` (BEGIN IMMEDIATE), so the chain tip cannot race. */
  private async appendEvent(e: {
    at: number;
    actor: string;
    kind: OrgRowKind;
    id: string;
    op: OrgEventOp;
    beforeHash: string | null;
    afterHash: string | null;
    reason: string | null;
    body: string | null;
  }): Promise<void> {
    const tip = await this.db.get<{ seq: number; chain: string }>(
      "SELECT seq, chain FROM org_events ORDER BY seq DESC LIMIT 1",
    );
    const autoinc = await this.db.get<{ seq: number }>(
      "SELECT seq FROM sqlite_sequence WHERE name = 'org_events'",
    );
    // AUTOINCREMENT never reuses a seq, even after the max row is gone.
    const seq = Math.max(Number(tip?.seq ?? 0), Number(autoinc?.seq ?? 0)) + 1;
    const chain = chainHash(tip?.chain ?? "", { ...e, seq });
    await this.db.run(
      `INSERT INTO org_events (seq, at, actor, kind, id, op, before_hash, after_hash, reason, body, chain)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      [seq, e.at, e.actor, e.kind, e.id, e.op, e.beforeHash, e.afterHash, e.reason, e.body, chain],
    );
  }

  /** Run `fn` in one serialised `BEGIN IMMEDIATE` transaction. */
  private transaction<T>(fn: () => Promise<T>): Promise<T> {
    this.assertOpen();
    const run = this.tail.then(async () => {
      await this.db.exec("BEGIN IMMEDIATE");
      try {
        const result = await fn();
        await this.db.exec("COMMIT");
        return result;
      } catch (error) {
        await this.db.exec("ROLLBACK").catch(() => {});
        throw error;
      }
    });
    this.tail = run.catch(() => undefined);
    return run;
  }

  private decode<K extends OrgRowKind>(kind: K, stored: StoredRow): OrgRow<K> | undefined {
    let raw: unknown;
    try {
      raw = JSON.parse(stored.body);
    } catch {
      return undefined;
    }
    const parsed = parseOrgRow(kind, raw);
    if (!parsed.ok || (parsed.value as { id?: unknown }).id !== stored.id) {
      return undefined;
    }
    return parsed.value;
  }

  private assertOpen(): void {
    if (this.closed) {
      throw new OrgStoreError("closed", "org store is closed");
    }
  }
}

async function readVersion(db: OrgDb): Promise<number> {
  const check = await db.get<{ quick_check: string }>("PRAGMA quick_check(1)");
  if (check?.quick_check !== "ok") {
    throw Object.assign(new Error("database disk image is malformed"), { code: "SQLITE_CORRUPT" });
  }
  const row = await db.get<{ user_version: number }>("PRAGMA user_version");
  return Number(row?.user_version ?? 0);
}

async function migrate(db: OrgDb, from: number, migrations: readonly OrgMigration[]): Promise<void> {
  for (let v = from; v < migrations.length; v++) {
    await db.exec("BEGIN IMMEDIATE");
    try {
      await migrations[v](db);
      await db.exec(`PRAGMA user_version = ${v + 1}`);
      await db.exec("COMMIT");
    } catch (error) {
      await db.exec("ROLLBACK").catch(() => {});
      throw error;
    }
  }
}

/**
 * Open (creating or migrating) the org store for a workspace. Throws
 * `newer_schema` without touching a file written by a newer Knox.
 */
export async function openOrgStore(options: OpenOrgStoreOptions): Promise<OrgStore> {
  const dbPath = orgStorePath(options.workspaceDir, options.globalDir);
  const openDb = options.openDb ?? openSqliteOrgDb;
  const migrations = options.migrations ?? ORG_MIGRATIONS;
  const target = migrations.length;
  fs.mkdirSync(path.dirname(dbPath), { recursive: true });

  return withFileLock(`${dbPath}.init.lock`, async () => {
    removeOrphanWal(dbPath);
    let corruptPath: string | undefined;
    let db: OrgDb | undefined;
    let fromVersion: number;
    try {
      db = await openDb(dbPath);
      // Read-only probe first: WAL and other pragmas write the header, and a
      // newer file must stay byte-identical.
      await db.exec("PRAGMA busy_timeout = 5000;");
      fromVersion = await readVersion(db);
    } catch (error) {
      await db?.close().catch(() => {});
      db = undefined;
      if (!isCorruptionError(error) || !fs.existsSync(dbPath)) {
        throw error;
      }
      corruptPath = moveCorruptAside(dbPath);
      db = await openDb(dbPath);
      fromVersion = 0;
    }

    try {
      if (fromVersion > target) {
        throw new OrgStoreError(
          "newer_schema",
          `org.sqlite is schema v${fromVersion}; this Knox understands v${target}. Update Knox.`,
        );
      }
      await applyOrgPragmas(db);
      let backupPath: string | undefined;
      if (fromVersion > 0 && fromVersion < target) {
        backupPath = await backupOrgDb(db, dbPath, fromVersion);
      }
      await migrate(db, fromVersion, migrations);
      return new OrgStore(
        db,
        {
          path: dbPath,
          fromVersion,
          schemaVersion: target,
          backupPath,
          corruptPath,
        },
        options.now,
      );
    } catch (error) {
      await db.close().catch(() => {});
      throw error;
    }
  });
}
