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
  const record: LandingRecord = { version: 1, seq, crId: input.crId, ticketId: input.ticketId, checkpointId: input.checkpointId, at: input.at, batch: input.batch, files, postLand: input.postLand };
  fs.writeFileSync(path.join(dir, `${seq}-${input.crId}.json`), JSON.stringify(record), { mode: 0o600, flag: "wx" });
  for (const old of recordFiles(dir).slice(0, -MAX_LANDING_RECORDS)) {
    fs.rmSync(path.join(dir, old), { force: true });
  }
  return record;
}

export function updateLandingPostLand(dep: Pick<Department, "store"> & { repo?: string }, record: LandingRecord, oracle: SoulOracle | undefined, at: number): LandingRecord {
  const next: LandingRecord = { ...record, postLand: { passed: oracle?.passed === true, command: oracle?.command, at } };
  fs.writeFileSync(path.join(landingsDir(dep), `${record.seq}-${record.crId}.json`), JSON.stringify(next), { mode: 0o600 });
  return next;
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
