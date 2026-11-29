/**
 * Audit export (ORG-105): the org event log for a time range, redacted and
 * signed, so a team can hand an auditor what the department did.
 *
 * Format `knox-org-audit` v1 (JSON):
 *  - every event with `at` in [from, to]: seq, at, actor, kind, id, op, the
 *    before / after hashes, its chain hash and the chain hash before it, the
 *    reason, and the row body. Every string in a body and every reason is
 *    passed through `redactSecrets`;
 *  - `contentSha256` over the canonical JSON of everything but the signature;
 *  - `hmacSha256` over that digest with this machine's org key
 *    (`~/.knoxcoder/org/hmac.key`, 32 random bytes, 0600), and its key id.
 *    Same scheme as checkpoint bundles; the key never leaves the machine.
 *
 * Verifying (`verifyAuditExport`) refuses a file from another project
 * (its `projectId` is not this workspace's), checks the digest, checks the
 * HMAC when the file was signed with this machine's key, and re-walks the
 * chain: each event must hash from the chain before it. A link whose reason
 * was redacted cannot be recomputed and is listed, not failed. Nothing is
 * ever written into the store: the log is append-only and stays local.
 */

import { createHash, createHmac, randomBytes } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import { redactSecrets } from "../util/redactSecrets";
import { canonicalJson, chainHash, type OrgEvent } from "./store/events";
import { ORG_DIR_NAME, orgGlobalRoot, orgProjectId, type OrgStore } from "./store/orgStore";

export const AUDIT_FORMAT = "knox-org-audit";
export const AUDIT_VERSION = 1;
export const AUDIT_MAX_EVENTS = 200_000;
const KEY_FILE = "hmac.key";

export interface AuditEvent {
  seq: number;
  at: number;
  actor: string;
  kind: string;
  id: string;
  op: string;
  beforeHash: string | null;
  afterHash: string | null;
  reason: string | null;
  /** True when redaction changed the reason (the chain link cannot be recomputed). */
  reasonRedacted?: boolean;
  chain: string;
  prevChain: string;
  row: unknown;
}

export interface AuditExport {
  format: typeof AUDIT_FORMAT;
  version: typeof AUDIT_VERSION;
  projectId: string;
  range: { from: number; to: number };
  exportedAt: number;
  redacted: true;
  events: AuditEvent[];
  contentSha256: string;
  hmacSha256?: string;
  hmacKeyId?: string;
}

function sha256(text: string): string {
  return createHash("sha256").update(text).digest("hex");
}

export function orgHmacKeyPath(globalDir = orgGlobalRoot()): string {
  return path.join(globalDir, ORG_DIR_NAME, KEY_FILE);
}

export function readOrgHmacKey(keyPath: string): Buffer | null {
  try {
    const key = fs.readFileSync(keyPath);
    return key.length >= 32 ? key : null;
  } catch {
    return null;
  }
}

export function loadOrCreateOrgHmacKey(keyPath: string): Buffer {
  const existing = readOrgHmacKey(keyPath);
  if (existing) {
    return existing;
  }
  const key = randomBytes(32);
  fs.mkdirSync(path.dirname(keyPath), { recursive: true });
  // `wx`: never overwrite a key another window created meanwhile.
  try {
    fs.writeFileSync(keyPath, key, { mode: 0o600, flag: "wx" });
  } catch {
    const raced = readOrgHmacKey(keyPath);
    if (raced) {
      return raced;
    }
    throw new Error(`could not create the org HMAC key at ${keyPath}`);
  }
  return key;
}

export function hmacKeyId(key: Buffer): string {
  return sha256(key.toString("hex")).slice(0, 16);
}

/** Every string inside `value`, redacted. */
export function redactDeep(value: unknown): unknown {
  if (typeof value === "string") {
    return redactSecrets(value);
  }
  if (Array.isArray(value)) {
    return value.map(redactDeep);
  }
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value as Record<string, unknown>).map(([k, v]) => [k, redactDeep(v)]));
  }
  return value;
}

function contentOf(e: Omit<AuditExport, "contentSha256" | "hmacSha256" | "hmacKeyId">): string {
  return canonicalJson(e);
}

/** All events, oldest first, page by page. */
async function* allEvents(store: OrgStore): AsyncGenerator<OrgEvent> {
  for (let after = 0; ; ) {
    const page = await store.events({ afterSeq: after });
    if (!page.length) {
      return;
    }
    yield* page;
    after = page[page.length - 1].seq;
  }
}

export async function buildAuditExport(
  store: OrgStore,
  options: { workspaceDir: string; from?: number; to?: number; now?: number; key?: Buffer | null },
): Promise<AuditExport> {
  const from = options.from ?? 0;
  const to = options.to ?? Number.MAX_SAFE_INTEGER;
  if (from > to) {
    throw new Error("the range starts after it ends");
  }
  const events: AuditEvent[] = [];
  let prev = "";
  for await (const e of allEvents(store)) {
    if (e.at >= from && e.at <= to) {
      if (events.length >= AUDIT_MAX_EVENTS) {
        throw new Error(`more than ${AUDIT_MAX_EVENTS} events in the range; export a shorter one`);
      }
      const reason = e.reason === null ? null : redactSecrets(e.reason);
      events.push({
        seq: e.seq,
        at: e.at,
        actor: e.actor,
        kind: e.kind,
        id: e.id,
        op: e.op,
        beforeHash: e.beforeHash,
        afterHash: e.afterHash,
        reason,
        ...(reason !== e.reason ? { reasonRedacted: true } : {}),
        chain: e.chain,
        prevChain: prev,
        row: redactDeep(e.row ?? null),
      });
    }
    prev = e.chain;
  }
  const body = {
    format: AUDIT_FORMAT,
    version: AUDIT_VERSION,
    projectId: orgProjectId(options.workspaceDir),
    range: { from, to },
    exportedAt: options.now ?? Date.now(),
    redacted: true,
    events,
  } as const;
  const contentSha256 = sha256(contentOf(body));
  const out: AuditExport = { ...body, contentSha256 };
  if (options.key) {
    out.hmacSha256 = createHmac("sha256", options.key).update(contentSha256, "utf8").digest("hex");
    out.hmacKeyId = hmacKeyId(options.key);
  }
  return out;
}

export interface AuditVerifyResult {
  ok: boolean;
  /** Why the file is refused or broken (empty when ok). */
  problems: string[];
  signature: "verified" | "other-key" | "unsigned";
  events: number;
  /** Links that could not be recomputed because the reason was redacted. */
  unverifiableLinks: number[];
}

/** Verify an export for this workspace. Refuses another project's file outright. */
export function verifyAuditExport(raw: string | AuditExport, options: { workspaceDir: string; key?: Buffer | null }): AuditVerifyResult {
  const result: AuditVerifyResult = { ok: false, problems: [], signature: "unsigned", events: 0, unverifiableLinks: [] };
  let file: AuditExport;
  try {
    file = typeof raw === "string" ? (JSON.parse(raw) as AuditExport) : raw;
  } catch {
    return { ...result, problems: ["not JSON"] };
  }
  if (file?.format !== AUDIT_FORMAT || file.version !== AUDIT_VERSION || !Array.isArray(file.events)) {
    return { ...result, problems: [`not a ${AUDIT_FORMAT} v${AUDIT_VERSION} file`] };
  }
  if (file.projectId !== orgProjectId(options.workspaceDir)) {
    return { ...result, problems: ["refused: the export belongs to another project"] };
  }
  result.events = file.events.length;
  const { contentSha256, hmacSha256, hmacKeyId: keyId, ...body } = file;
  if (sha256(contentOf(body)) !== contentSha256) {
    result.problems.push("content digest mismatch: the file was changed after export");
  }
  if (hmacSha256) {
    if (options.key && keyId === hmacKeyId(options.key)) {
      const expected = createHmac("sha256", options.key).update(contentSha256, "utf8").digest("hex");
      if (expected === hmacSha256) {
        result.signature = "verified";
      } else {
        result.problems.push("HMAC mismatch");
      }
    } else {
      result.signature = "other-key";
    }
  }
  let lastSeq = -1;
  for (const e of file.events) {
    if (e.seq <= lastSeq) {
      result.problems.push(`#${e.seq}: out of order`);
    }
    lastSeq = e.seq;
    if (e.reasonRedacted) {
      result.unverifiableLinks.push(e.seq);
      continue;
    }
    const expected = chainHash(e.prevChain, { seq: e.seq, at: e.at, actor: e.actor, kind: e.kind, id: e.id, op: e.op as OrgEvent["op"], beforeHash: e.beforeHash, afterHash: e.afterHash, reason: e.reason });
    if (expected !== e.chain) {
      result.problems.push(`#${e.seq}: chain mismatch`);
    }
  }
  result.problems = result.problems.slice(0, 50);
  result.ok = result.problems.length === 0;
  return result;
}

/** Write an export under `~/.knoxcoder/org/<projectId>/exports/` (0600). Returns the path. */
export async function writeAuditExport(
  store: OrgStore,
  options: { workspaceDir: string; from?: number; to?: number; globalDir?: string; now?: number },
): Promise<{ path: string; events: number }> {
  const key = loadOrCreateOrgHmacKey(orgHmacKeyPath(options.globalDir));
  const file = await buildAuditExport(store, { ...options, key });
  const dir = path.join(path.dirname(store.info.path), "exports");
  fs.mkdirSync(dir, { recursive: true });
  const stamp = new Date(file.exportedAt).toISOString().replace(/[:.]/g, "-");
  const out = path.join(dir, `audit-${stamp}.json`);
  fs.writeFileSync(out, JSON.stringify(file, null, 2), { mode: 0o600 });
  return { path: out, events: file.events.length };
}
