/**
 * One window drives an org at a time (ORG-157).
 *
 * The merge queue, the tree lock, and the dispatcher are per process, so two
 * windows on one folder could land over each other. Before a run (or on-call)
 * a process takes `<org dir>/run.lock`; a second window is told who holds it.
 * Runs of one process share the lease (counted). Board actions need no lease:
 * they are single store transactions.
 *
 * Holder death is seen by pid (same host) or by a heartbeat that stopped. A
 * holder that finds its lease taken (a suspended laptop) aborts its runs.
 */

import { randomUUID } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { withFileLock } from "../util/fileLock";
import { renameRetrySync } from "../util/renameRetry";

export const RUN_LEASE_FILE = "run.lock";
const BEAT_MS = 10_000;
/** A live pid that has not beaten this long is a recycled pid or a frozen window. */
const STALE_MS = 5 * 60_000;

interface LeaseOwner {
  pid: number;
  host: string;
  token: string;
  since: number;
  beat: number;
}

export interface RunLease {
  release(): Promise<void>;
}

interface Held {
  token: string;
  count: number;
  timer: ReturnType<typeof setInterval>;
  lost: Set<() => void>;
}

const heldLeases = new Map<string, Held>();

const leasePath = (storePath: string) => path.join(path.dirname(storePath), RUN_LEASE_FILE);

function readOwner(file: string): LeaseOwner | undefined {
  try {
    const o = JSON.parse(fs.readFileSync(file, "utf8")) as LeaseOwner;
    return typeof o.pid === "number" && typeof o.token === "string" ? o : undefined;
  } catch {
    return undefined;
  }
}

function alive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (e) {
    return (e as NodeJS.ErrnoException).code === "EPERM";
  }
}

function isLive(o: LeaseOwner | undefined): o is LeaseOwner {
  if (!o || Date.now() - o.beat > STALE_MS) {
    return false;
  }
  return o.host !== os.hostname() || alive(o.pid);
}

function write(file: string, owner: LeaseOwner): void {
  const tmp = `${file}.${owner.token}`;
  fs.writeFileSync(tmp, JSON.stringify(owner), { mode: 0o600 });
  renameRetrySync(tmp, file);
}

/** The other process that holds this org's lease, if one does. */
export function foreignLeaseHolder(storePath: string): { pid: number; host: string } | undefined {
  const file = leasePath(storePath);
  const owner = readOwner(file);
  return isLive(owner) && owner.token !== heldLeases.get(file)?.token ? { pid: owner.pid, host: owner.host } : undefined;
}

/** Take (or share) the lease. `onLost` runs if another process takes it over. */
export async function acquireRunLease(storePath: string, onLost: () => void = () => {}): Promise<{ ok: true; lease: RunLease } | { ok: false; error: string }> {
  const file = leasePath(storePath);
  return withFileLock(`${file}.mutex`, async () => {
    let held = heldLeases.get(file);
    if (!held) {
      const other = readOwner(file);
      if (isLive(other)) {
        return { ok: false as const, error: `The Department is already working on this folder in another window (process ${other.pid} on ${other.host}).` };
      }
      const owner: LeaseOwner = { pid: process.pid, host: os.hostname(), token: randomUUID(), since: Date.now(), beat: Date.now() };
      write(file, owner);
      const mine: Held = {
        token: owner.token,
        count: 0,
        lost: new Set(),
        timer: setInterval(() => {
          if (readOwner(file)?.token !== owner.token) {
            clearInterval(mine.timer);
            heldLeases.delete(file);
            mine.lost.forEach((fn) => fn());
            return;
          }
          try {
            write(file, { ...owner, beat: Date.now() });
          } catch {
            // disk full or gone: the next beat tries again
          }
        }, BEAT_MS),
      };
      (mine.timer as { unref?: () => void }).unref?.();
      heldLeases.set(file, mine);
      held = mine;
    }
    const lease = held;
    lease.count++;
    lease.lost.add(onLost);
    let released = false;
    return {
      ok: true as const,
      lease: {
        async release() {
          if (released) {
            return;
          }
          released = true;
          lease.lost.delete(onLost);
          if (--lease.count > 0 || heldLeases.get(file) !== lease) {
            return;
          }
          clearInterval(lease.timer);
          heldLeases.delete(file);
          if (readOwner(file)?.token === lease.token) {
            fs.rmSync(file, { force: true });
          }
        },
      },
    };
  });
}
