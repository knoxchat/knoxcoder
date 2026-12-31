/**
 * Crash-safe reverts (ORG-163), the counterpart of `landingJournal.ts`.
 *
 * On-call and a bounced linked landing undo a land on the user's tree, then
 * verify it and write rows. Before the first file is written the intent is
 * recorded in `<org dir>/revert-journal[-<repo>].json` (0600), with every
 * file's text before and after. The journal goes away when the rows are
 * written. One found later means a process died in between; `settleRevert`
 * decides from the bytes on the tree, never from a guess:
 *
 *  - every file is as the revert wanted it → the revert is on the tree.
 *  - some are, the rest still hold the text before it → write the rest. The
 *    revert was computed and (on-call) proven before its first write, and a
 *    half-reverted tree is the one state nobody asked for.
 *  - none is → the revert did not start. It is not started now either: the
 *    user may have restored the checkpoint since.
 *  - any file is something else (edited since) → touch nothing.
 *
 * Who finishes the rows: `revertRecovery.ts`.
 */

import fs from "node:fs";
import path from "node:path";

import type { Department } from "./department";
import { writeJsonDurable } from "./durableJson";
import type { RedTreeReport } from "./oncall";

export interface RevertJournal {
  version: 1;
  checkpointId: string;
  at: number;
  ticketId: string;
  crId: string;
  files: { path: string; before?: string; after?: string }[];
  cause:
    | { kind: "oncall"; incidentId: string; report: RedTreeReport; probes: number }
    | { kind: "linked"; ids: string[]; culprit: string; reason: string }
    /** ORG-195. `ticketId` / `crId` name the newest landing. */
    | { kind: "epic"; epicId: string; landings: { crId: string; ticketId: string }[] };
}

type JournalDep = Pick<Department, "store"> & { repo?: string };

export function revertJournalPath(dep: JournalDep): string {
  return path.join(path.dirname(dep.store.info.path), dep.repo ? `revert-journal-${dep.repo}.json` : "revert-journal.json");
}

/** `before` = the tree now, `after` = what the revert writes (undefined = absent). */
export function writeRevertJournal(
  dep: JournalDep,
  journal: Omit<RevertJournal, "version" | "files">,
  before: ReadonlyMap<string, string | undefined>,
  after: ReadonlyMap<string, string | undefined>,
): void {
  const files = [...after].map(([p, text]) => ({ path: p, before: before.get(p), after: text }));
  writeJsonDurable(revertJournalPath(dep), { version: 1, ...journal, files } satisfies RevertJournal);
}

export function clearRevertJournal(dep: JournalDep): void {
  fs.rmSync(revertJournalPath(dep), { force: true });
}

export function hasRevertJournal(dep: JournalDep): boolean {
  return fs.existsSync(revertJournalPath(dep));
}

/** Undefined when there is none, or it cannot be read (see `hasRevertJournal`). */
export function readRevertJournal(dep: JournalDep): RevertJournal | undefined {
  try {
    const j = JSON.parse(fs.readFileSync(revertJournalPath(dep), "utf8")) as RevertJournal;
    return j.version === 1 && Array.isArray(j.files) && typeof j.ticketId === "string" && typeof j.checkpointId === "string" && (j.cause?.kind === "oncall" || j.cause?.kind === "linked" || j.cause?.kind === "epic")
      ? j
      : undefined;
  } catch {
    return undefined;
  }
}

export type RevertSettlement =
  | { kind: "reverted"; completed: string[] }
  | { kind: "not_started" }
  | { kind: "foreign"; paths: string[]; written: string[] }
  | { kind: "write_failed"; message: string };

/** Tree lock held. */
export async function settleRevert(dep: Department, journal: RevertJournal): Promise<RevertSettlement> {
  const done: string[] = [];
  const rest = new Map<string, string | undefined>();
  const foreign: string[] = [];
  for (const f of journal.files) {
    const now = await dep.lander.read(f.path);
    if (now === f.after) {
      done.push(f.path);
    } else if (now === f.before) {
      rest.set(f.path, f.after);
    } else {
      foreign.push(f.path);
    }
  }
  if (foreign.length) {
    return { kind: "foreign", paths: foreign, written: done };
  }
  if (rest.size && !done.length) {
    return { kind: "not_started" };
  }
  if (rest.size) {
    const written = await dep.lander.write(rest);
    if (!written.ok) {
      return { kind: "write_failed", message: written.message ?? "write failed" };
    }
  }
  return { kind: "reverted", completed: [...rest.keys()] };
}
