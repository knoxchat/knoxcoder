/**
 * Landing records (ORG-111): what each land put on the user's tree, so the
 * SRE can bisect across landings and revert one without guessing.
 *
 * The merge queue writes one record per landed change request, next to the
 * patches: `<org dir>/landings/<seq>-CR-n.json` (0600, local only).
 * A record holds, per path, the text the tree had just before the land
 * (`before`, with earlier changes of the same batch already applied) and the
 * text the land wrote (`after`). A file over `MAX_RECORDED_BYTES` keeps only
 * hashes and cannot be reverted from the record.
 *
 * Reverting a landing on a tree that has moved since is a 3-way merge of the
 * landing's own change undone onto the current text (`merge3(after, current,
 * before)`). It is pure, so the bisect and the real revert compute the same
 * files.
 */

import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import { merge3 } from "../context/memory/recipes/merge3";
import type { SoulOracle } from "../context/soul/oracleVerdict";
import type { Department } from "./department";
import { writeJsonDurable } from "./durableJson";

export const MAX_RECORDED_BYTES = 2 * 1024 * 1024;
/** Records kept per store; on-call only ever looks at the newest few (`MAX_SUSPECTS`). */
export const MAX_LANDING_RECORDS = 200;

export interface LandedFile {
  /** Text before the land; undefined = the file did not exist. */
  before?: string;
  /** Text the land wrote; undefined = the land deleted it. */
  after?: string;
  beforeSha?: string;
  afterSha?: string;
  /** Contents not kept (too large or binary): the record cannot revert this file. */
  omitted?: boolean;
}

export interface LandingRecord {
  version: 1;
  /** Order of landing on this store (1, 2, …). */
  seq: number;
  crId: string;
  ticketId: string;
  checkpointId: string;
  at: number;
  /** Tickets landed in the same batch. */
  batch: string[];
  files: Record<string, LandedFile>;
  /** The user-tree verify right after the land, when one ran (ORG-113). */
  postLand?: { passed: boolean; command?: string; at: number };
  /** ORG-183. Absent on records written before it. */
  work?: LandingWork;
}

/** Whether what a landing taught is about code as it is now, or stays true without it (ORG-185). */
export type LandingMemoryKind = "state" | "lesson";

export interface LandingMemory {
  id: string;
  kind: LandingMemoryKind;
  scope: string;
  /** The earlier fact it superseded. */
  replaces?: string;
  /** Set while this landing's undo keeps the row closed. */
  closed?: { at: string; by: "reverted" | "off_tree" };
}

/**
 * The work record (ORG-183): ids and hashes that join a landing to who made
 * it, the check that passed, the memories it used and produced, and its
 * recipe. Written by code only. `steps` makes every follow-up idempotent, so
 * a crash between the landing and the Brain is finished by the next run.
 */
export interface LandingWork {
  epicId?: string;
  author: string;
  reviewers: string[];
  base: string;
  oracle?: { kind: string; command?: string; at: number };
  memoriesUsed: { injected: string[]; cited: string[] };
  memoriesMade: LandingMemory[];
  recipe?: { id: string; how: "captured" | "repeated" | "replayed" };
  /** `live`: on the tree. `reverted`: the Department undid it. `off_tree`: the user restored an older state. */
  status: "live" | "reverted" | "off_tree";
  reason?: string;
  steps: { indexed?: true; credited?: true; recipe?: "started" | "done"; librarian?: true; undone?: true };
}

/** Per repo (ORG-141): the primary repo keeps `landings/`, another repo `landings-<id>/`. */
export function landingsDir(dep: Pick<Department, "store"> & { repo?: string }): string {
  return path.join(path.dirname(dep.store.info.path), dep.repo ? `landings-${dep.repo}` : "landings");
}

const sha = (text: string | undefined) => (text === undefined ? undefined : createHash("sha256").update(text).digest("hex"));

function fileEntry(before: string | undefined, after: string | undefined, binary: boolean): LandedFile {
  const big = (before?.length ?? 0) > MAX_RECORDED_BYTES || (after?.length ?? 0) > MAX_RECORDED_BYTES;
  if (binary || big) {
    return { beforeSha: sha(before), afterSha: sha(after), omitted: true };
  }
  return { before, after, beforeSha: sha(before), afterSha: sha(after) };
}

function recordFiles(dir: string): string[] {
  try {
    return fs
      .readdirSync(dir)
      .filter((f) => /^\d+-CR-\d+\.json$/.test(f))
      .sort((a, b) => Number(a.split("-")[0]) - Number(b.split("-")[0]));
  } catch {
    return [];
  }
}

export function writeLandingRecord(
  dep: Pick<Department, "store"> & { repo?: string },
  input: Omit<LandingRecord, "version" | "seq" | "files"> & {
    files: { path: string; before?: string; after?: string; binary?: boolean }[];
  },
): LandingRecord {
  const dir = landingsDir(dep);
  fs.mkdirSync(dir, { recursive: true });
  const last = recordFiles(dir).at(-1);
  const seq = (last ? Number(last.split("-")[0]) : 0) + 1;
  const files: Record<string, LandedFile> = {};
  for (const f of [...input.files].sort((a, b) => a.path.localeCompare(b.path))) {
    files[f.path] = fileEntry(f.before, f.after, f.binary === true);
  }
  const { crId, ticketId, checkpointId, at, batch, postLand, work } = input;
  const record: LandingRecord = { version: 1, seq, crId, ticketId, checkpointId, at, batch, files, postLand, ...(work ? { work } : {}) };
  fs.writeFileSync(path.join(dir, `${seq}-${input.crId}.json`), JSON.stringify(record), { mode: 0o600, flag: "wx" });
  for (const old of recordFiles(dir).slice(0, -MAX_LANDING_RECORDS)) {
    fs.rmSync(path.join(dir, old), { force: true });
  }
  return record;
}

/**
 * Read-modify-write of one record, whole or not at all. Reads the file again,
 * so a caller holding an older copy cannot drop what another step recorded.
 * Undefined when the record is gone (trimmed) or unreadable.
 */
export function updateLandingRecord(
  dep: Pick<Department, "store"> & { repo?: string },
  record: Pick<LandingRecord, "seq" | "crId">,
  change: (current: LandingRecord) => LandingRecord,
): LandingRecord | undefined {
  const file = path.join(landingsDir(dep), `${record.seq}-${record.crId}.json`);
  let current: LandingRecord;
  try {
    current = JSON.parse(fs.readFileSync(file, "utf8")) as LandingRecord;
  } catch {
    return undefined;
  }
  const next = change(current);
  writeJsonDurable(file, next);
  return next;
}

export function updateLandingPostLand(dep: Pick<Department, "store"> & { repo?: string }, record: LandingRecord, oracle: SoulOracle | undefined, at: number): LandingRecord {
  const postLand = { passed: oracle?.passed === true, command: oracle?.command, at };
  return updateLandingRecord(dep, record, (r) => ({ ...r, postLand })) ?? { ...record, postLand };
}

/** Every readable record, oldest first. A corrupt file is skipped, never trusted. */
export function listLandingRecords(dep: Pick<Department, "store"> & { repo?: string }): LandingRecord[] {
  const dir = landingsDir(dep);
  const out: LandingRecord[] = [];
  for (const f of recordFiles(dir)) {
    try {
      const r = JSON.parse(fs.readFileSync(path.join(dir, f), "utf8")) as LandingRecord;
      if (r.version === 1 && typeof r.seq === "number" && typeof r.crId === "string" && r.files && typeof r.files === "object") {
        out.push(r);
      }
    } catch {
      // unreadable: not evidence
    }
  }
  return out;
}

// ---------------------------------------------------------------------------
// Revert (pure)

export type RevertOutcome =
  | { ok: true; files: Map<string, string | undefined> }
  | { ok: false; path: string; reason: string };

/**
 * Undo `records` (newest first) on top of `current`. `current` holds the
 * tree's text for every path any record touched (undefined = absent).
 */
export function revertLandings(records: readonly LandingRecord[], current: ReadonlyMap<string, string | undefined>): RevertOutcome {
  const tree = new Map(current);
  const touched = new Set<string>();
  for (const r of [...records].sort((a, b) => b.seq - a.seq)) {
    for (const [p, f] of Object.entries(r.files)) {
      const now = tree.get(p);
      if (f.omitted) {
        return { ok: false, path: p, reason: `${r.crId}: ${p} was not recorded (binary or too large); restore checkpoint ${r.checkpointId} by hand` };
      }
      touched.add(p);
      if (now === f.after) {
        tree.set(p, f.before);
        continue;
      }
      if (now === f.before) {
        continue; // already undone on the tree
      }
      if (f.before === undefined || f.after === undefined || now === undefined) {
        return { ok: false, path: p, reason: `${r.crId}: ${p} was added or deleted by the land and changed since` };
      }
      const m = merge3(f.after, now, f.before);
      if (!m.ok) {
        return { ok: false, path: p, reason: `${r.crId}: ${p}: ${m.reason}` };
      }
      tree.set(p, m.text);
    }
  }
  const files = new Map<string, string | undefined>();
  for (const p of touched) {
    if (tree.get(p) !== current.get(p)) {
      files.set(p, tree.get(p));
    }
  }
  return { ok: true, files };
}

/** Paths any of these records touched. */
export function recordPaths(records: readonly LandingRecord[]): string[] {
  return [...new Set(records.flatMap((r) => Object.keys(r.files)))].sort();
}

// ---------------------------------------------------------------------------
// Bisect

export type ProbeResult = "green" | "red" | "unknown";

export type BisectOutcome =
  | { kind: "culprit"; index: number; probes: number }
  /** Even with every suspect undone the tree is red: not caused by these landings. */
  | { kind: "not_landings"; probes: number }
  | { kind: "inconclusive"; probes: number; reason: string };

/**
 * `probe(k)` = the tree with only the first `k` suspects applied (suspects
 * `k…n-1` reverted). `probe(n)` is the red tree that opened the incident.
 * Finds the smallest k whose probe is red; the culprit is suspect k-1.
 * At most ⌈log2 n⌉ + 1 probes.
 */
export async function bisectLandings(n: number, probe: (k: number) => Promise<ProbeResult>): Promise<BisectOutcome> {
  let probes = 1;
  const base = await probe(0);
  if (base === "unknown") {
    return { kind: "inconclusive", probes, reason: "the tree with every suspect reverted could not be verified" };
  }
  if (base === "red") {
    return { kind: "not_landings", probes };
  }
  let lo = 0; // green
  let hi = n; // red
  while (hi - lo > 1) {
    const mid = Math.floor((lo + hi) / 2);
    probes++;
    const r = await probe(mid);
    if (r === "unknown") {
      return { kind: "inconclusive", probes, reason: `the tree with ${mid} of ${n} suspects could not be verified` };
    }
    if (r === "green") {
      lo = mid;
    } else {
      hi = mid;
    }
  }
  return { kind: "culprit", index: hi - 1, probes };
}
