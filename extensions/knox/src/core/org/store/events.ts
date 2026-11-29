/**
 * Org event log helpers (ORG-004, contract I-10).
 *
 * Every artifact mutation appends one `org_events` row; `org_rows` is the
 * projection of the latest event per (kind, id). Each event carries
 *   before_hash / after_hash  sha-256 of the canonical row JSON
 *   chain                     sha-256 over the previous chain and this event's
 *                             metadata and hashes (not its body)
 * so tampering with history or metadata breaks the chain, while erasure can
 * still blank a body (`body = NULL`) without breaking it.
 */

import { createHash } from "node:crypto";

import { seatIdSchema, type OrgRowKind } from "../types";

export type OrgEventOp = "put" | "remove" | "erase";

/** Non-seat actor for store-internal work (rebuilds, migrations). */
export const ORG_SYSTEM_ACTOR = "system";

export interface OrgMutationMeta {
  /** Seat id, `ceo`, or `system`. */
  actor: string;
  /** Why, for the audit trail (≤ 1000 chars). */
  reason?: string;
}

export interface OrgEvent {
  seq: number;
  at: number;
  actor: string;
  kind: OrgRowKind;
  id: string;
  op: OrgEventOp;
  beforeHash: string | null;
  afterHash: string | null;
  reason: string | null;
  /** Row as written (JSON), or null for remove / erase / an erased body. Not re-validated. */
  row: unknown;
  chain: string;
}

export const MAX_REASON_CHARS = 1_000;

export function validActor(actor: unknown): actor is string {
  return seatIdSchema.safeParse(actor).success;
}

/** JSON with object keys sorted at every level, so equal rows hash equally. */
export function canonicalJson(value: unknown): string {
  return JSON.stringify(value, (_key, v) => {
    if (v && typeof v === "object" && !Array.isArray(v)) {
      return Object.fromEntries(
        Object.keys(v as Record<string, unknown>)
          .sort()
          .map((k) => [k, (v as Record<string, unknown>)[k]]),
      );
    }
    return v;
  });
}

export function sha256(text: string): string {
  return createHash("sha256").update(text).digest("hex");
}

export interface ChainFields {
  seq: number;
  at: number;
  actor: string;
  kind: string;
  id: string;
  op: OrgEventOp;
  beforeHash: string | null;
  afterHash: string | null;
  reason: string | null;
}

export function chainHash(prev: string, e: ChainFields): string {
  return sha256(
    JSON.stringify([
      prev,
      e.seq,
      e.at,
      e.actor,
      e.kind,
      e.id,
      e.op,
      e.beforeHash,
      e.afterHash,
      e.reason,
    ]),
  );
}

/** SQL for the event table and its append-only guards (part of migration v1). */
export const ORG_EVENTS_DDL = `
  CREATE TABLE org_events (
    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
    at          INTEGER NOT NULL,
    actor       TEXT    NOT NULL,
    kind        TEXT    NOT NULL,
    id          TEXT    NOT NULL,
    op          TEXT    NOT NULL CHECK (op IN ('put', 'remove', 'erase')),
    before_hash TEXT,
    after_hash  TEXT,
    reason      TEXT,
    body        TEXT,
    chain       TEXT    NOT NULL
  );
  CREATE INDEX org_events_row ON org_events (kind, id, seq);
  CREATE TRIGGER org_events_no_delete BEFORE DELETE ON org_events
  BEGIN
    SELECT RAISE(ABORT, 'org_events is append-only');
  END;
  CREATE TRIGGER org_events_scrub_only BEFORE UPDATE ON org_events
  WHEN NOT (
    NEW.body IS NULL
    AND NEW.seq = OLD.seq AND NEW.at = OLD.at AND NEW.actor = OLD.actor
    AND NEW.kind = OLD.kind AND NEW.id = OLD.id AND NEW.op = OLD.op
    AND NEW.before_hash IS OLD.before_hash AND NEW.after_hash IS OLD.after_hash
    AND NEW.reason IS OLD.reason AND NEW.chain = OLD.chain
  )
  BEGIN
    SELECT RAISE(ABORT, 'org_events is append-only (only erasure may clear a body)');
  END;
`;
