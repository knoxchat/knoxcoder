/**
 * Rounds (ORG-193): what a ticket's checkout held at each new change-request
 * head, on the ticket's **lane** (`<org dir>/trees/lanes/KX-n.json`). Lanes
 * are the Department's own: they never appear in the user's checkpoint graph.
 *
 * A round names, per changed file, the bytes it started from and the bytes it
 * ended with, so it can be compared with any other round and put back when a
 * checkout is lost. It works the same on git and checkpoint trees. Saving one
 * is never a gate: a full store or a missing file only means no round.
 */

import fs from "node:fs";
import fsp from "node:fs/promises";
import path from "node:path";

import type { SoulOracle } from "../context/soul/oracleVerdict";
import { writeJsonDurable } from "./durableJson";
import { isTreePath, type TreeChange, type TreeEntry, type TreeStore } from "./trees/treeStore";
import { treePatch } from "./trees/treeDiff";
import type { CapturedChange, FileVersions, TicketWorktree } from "./worktrees";

export const LANDED_ROUNDS_KEPT = 3;

export interface RoundFile {
  before?: TreeEntry;
  after?: TreeEntry;
}

export interface Round {
  /** 1, 2, … on this ticket. */
  n: number;
  at: number;
  seat: string;
  crId: string;
  base: string;
  diffHash: string;
  files: Record<string, RoundFile>;
  oracle?: { passed: boolean; command?: string };
  /** ORG-196: 2 after a fork. */
  attempt?: number;
}

interface Lane {
  version: 1;
  ticketId: string;
  /** Numbers of rounds dropped are not used again. */
  last: number;
  rounds: Round[];
}

export interface TicketRounds {
  save(input: { ticketId: string; crId: string; seat: string; worktree: TicketWorktree; change: CapturedChange; versions: ReadonlyMap<string, FileVersions>; oracle?: SoulOracle; attempt?: number; at: number }): Promise<Round | undefined>;
  list(ticketId: string): Round[];
  /** Unified diff from one round to another; `0` = the base. Undefined when a round or its content is gone. */
  diff(ticketId: string, from: number, to: number): Promise<string | undefined>;
  /** A round's files as `FileVersions`, for putting them back on a fresh checkout. */
  versions(ticketId: string, n: number): Promise<Map<string, FileVersions> | undefined>;
  /** Keep the last few rounds of a landed ticket, none of a cancelled one. */
  trim(ticketId: string, keep: number): void;
}

const LANE = /^KX-[1-9]\d{0,8}$/;

export function lanesDir(storeDir: string): string {
  return path.join(storeDir, "lanes");
}

function readLane(storeDir: string, ticketId: string): Lane | undefined {
  if (!LANE.test(ticketId)) {
    return undefined;
  }
  try {
    const l = JSON.parse(fs.readFileSync(path.join(lanesDir(storeDir), `${ticketId}.json`), "utf8")) as Lane;
    return l.version === 1 && Array.isArray(l.rounds) && l.rounds.every((r) => Number.isInteger(r.n) && r.files && Object.keys(r.files).every(isTreePath)) ? l : undefined;
  } catch {
    return undefined;
  }
}

export function readRounds(storeDir: string, ticketId: string): Round[] {
  return readLane(storeDir, ticketId)?.rounds ?? [];
}

/** Content every lane still needs. Throws on a lane that cannot be read, so GC deletes nothing. */
export function laneBlobs(storeDir: string): Set<string> {
  const out = new Set<string>();
  let names: string[] = [];
  try {
    names = fs.readdirSync(lanesDir(storeDir));
  } catch {
    return out;
  }
  for (const name of names.filter((n) => n.endsWith(".json"))) {
    const lane = readLane(storeDir, name.slice(0, -".json".length));
    if (!lane) {
      throw new Error(`lane ${name} cannot be read`);
    }
    for (const r of lane.rounds) {
      for (const f of Object.values(r.files)) {
        for (const e of [f.before, f.after]) {
          if (e) {
            out.add(e.sha);
          }
        }
      }
    }
  }
  return out;
}

export function createTicketRounds(store: TreeStore): TicketRounds {
  const file = (id: string) => path.join(lanesDir(store.dir), `${id}.json`);
  const write = (lane: Lane) => {
    fs.mkdirSync(lanesDir(store.dir), { recursive: true, mode: 0o700 });
    writeJsonDurable(file(lane.ticketId), lane);
  };
  const entry = async (bytes: Buffer | undefined, exec: boolean): Promise<TreeEntry | undefined> =>
    bytes === undefined ? undefined : { sha: await store.putBytes(bytes), kind: "file", size: bytes.length, ...(exec ? { exec: true as const } : {}) };

  return {
    async save({ ticketId, crId, seat, worktree, change, versions, oracle, attempt, at }) {
      if (!LANE.test(ticketId)) {
        return undefined;
      }
      const verdict = oracle ? { passed: oracle.passed, ...(oracle.command ? { command: oracle.command } : {}) } : undefined;
      const lane: Lane = readLane(store.dir, ticketId) ?? { version: 1, ticketId, last: 0, rounds: [] };
      const last = lane.rounds.at(-1);
      if (last && last.diffHash === change.diffHash && last.base === worktree.baseCommit) {
        // The same bytes, judged again.
        if (verdict) {
          last.oracle = verdict;
          write(lane);
        }
        return last;
      }
      const files: Record<string, RoundFile> = {};
      for (const p of [...change.files].sort()) {
        const v = versions.get(p);
        const abs = path.join(worktree.path, p);
        const s = await fsp.lstat(abs).catch(() => undefined);
        if (!isTreePath(p) || !v || s?.isSymbolicLink()) {
          return undefined;
        }
        const exec = Boolean(s && process.platform !== "win32" && s.mode & 0o111);
        // Binary text is not exact (git trees): the base of a binary file is not kept.
        files[p] = {
          ...(v.base !== undefined && !v.binary ? { before: await entry(Buffer.from(v.base), v.exec === undefined ? exec : !v.exec) } : {}),
          ...(s?.isFile() ? { after: await entry(await fsp.readFile(abs), exec) } : {}),
        };
      }
      const round: Round = { n: lane.last + 1, at, seat, crId, base: worktree.baseCommit, diffHash: change.diffHash, files, ...(verdict ? { oracle: verdict } : {}), ...(attempt ? { attempt } : {}) };
      write({ ...lane, last: round.n, rounds: [...lane.rounds, round] });
      return round;
    },

    list: (ticketId) => readRounds(store.dir, ticketId),

    async diff(ticketId, from, to) {
      const rounds = readLane(store.dir, ticketId)?.rounds ?? [];
      const a = from === 0 ? undefined : rounds.find((r) => r.n === from);
      const b = to === 0 ? undefined : rounds.find((r) => r.n === to);
      if ((from !== 0 && !a) || (to !== 0 && !b)) {
        return undefined;
      }
      // A path a round did not change is at its base in that round.
      const at = (r: Round | undefined, other: Round | undefined, p: string) => (r?.files[p] ? r.files[p].after : other?.files[p]?.before);
      const changes: TreeChange[] = [...new Set([...Object.keys(a?.files ?? {}), ...Object.keys(b?.files ?? {})])]
        .sort()
        .map((p) => ({ path: p, before: at(a, b, p), after: at(b, a, p) }))
        .filter((c) => c.before?.sha !== c.after?.sha || Boolean(c.before?.exec) !== Boolean(c.after?.exec));
      return treePatch(store, changes).catch(() => undefined);
    },

    async versions(ticketId, n) {
      const round = readLane(store.dir, ticketId)?.rounds.find((r) => r.n === n);
      if (!round) {
        return undefined;
      }
      const out = new Map<string, FileVersions>();
      try {
        for (const [p, f] of Object.entries(round.files)) {
          const before = f.before && (await store.read(f.before.sha));
          const after = f.after && (await store.read(f.after.sha));
          out.set(p, { base: before?.toString("utf8"), result: after?.toString("utf8"), binary: [before, after].some((b) => b?.includes(0)), resultBytes: after, ...(f.after?.exec ? { exec: true } : {}) });
        }
      } catch {
        return undefined;
      }
      return out;
    },

    trim(ticketId, keep) {
      const lane = readLane(store.dir, ticketId);
      if (!lane) {
        return;
      }
      if (keep <= 0) {
        fs.rmSync(file(ticketId), { force: true });
      } else if (lane.rounds.length > keep) {
        write({ ...lane, rounds: lane.rounds.slice(-keep) });
      }
    },
  };
}
