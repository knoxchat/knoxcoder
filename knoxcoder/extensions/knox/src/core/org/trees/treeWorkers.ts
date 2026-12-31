/**
 * The per-file work of a tree, in worker threads (ORG-192). One file costs a
 * handful of system calls; done one by one through the async API they take
 * several times longer than git does, and done synchronously on the main
 * thread they would freeze the editor.
 *
 * The worker is a string because the extension is bundled into one file. It
 * uses Node's own modules only, and never anything but the paths it is given.
 */

import os from "node:os";
import { Worker } from "node:worker_threads";

/** `[size, mtimeMs, ctimeMs, ino, mode, kind]`; kind 0 = file, 1 = link, 2 = other. */
export type RawStat = [number, number, number, number, number, 0 | 1 | 2];

interface Ops {
  /** `[blob, dest, sha, mode]` → the written file's stat. Throws on missing or corrupt content. */
  checkout: { item: [string, string, string, number]; result: RawStat };
  /** Absolute path → stat, or null when it is gone. */
  stat: { item: string; result: RawStat | null };
  /**
   * `[abs, objects dir, store]` → `[sha, stat]`, the bytes stored when `store`
   * is 1. Null when the file changed while it was read, or is gone.
   */
  hash: { item: [string, string, 0 | 1]; result: [string, RawStat] | null };
}

const SOURCE = String.raw`
const { parentPort } = require("node:worker_threads");
const fs = require("node:fs"), path = require("node:path"), crypto = require("node:crypto");
const sha = (b) => crypto.createHash("sha256").update(b).digest("hex");
const raw = (s) => [s.size, s.mtimeMs, s.ctimeMs, s.ino, s.mode & 0o777, s.isFile() ? 0 : s.isSymbolicLink() ? 1 : 2];
const same = (a, b) => a.size === b.size && a.mtimeMs === b.mtimeMs && a.ctimeMs === b.ctimeMs && a.ino === b.ino;
// Same as util/renameRetry: two threads may store the same bytes at once.
const rename = (from, to) => {
  for (let i = 0; ; i++) {
    try { return fs.renameSync(from, to); } catch (e) {
      if (i >= 8 || process.platform !== "win32" || !["EPERM", "EACCES", "EBUSY"].includes(e.code)) {
        fs.rmSync(from, { force: true });
        throw e;
      }
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 5 << Math.min(i, 6));
    }
  }
};
let n = 0;
const ops = {
  checkout([blob, dest, want, mode]) {
    let bytes;
    try { bytes = fs.readFileSync(blob); } catch { throw new Error("tree content " + want.slice(0, 12) + " is missing"); }
    if (sha(bytes) !== want) throw new Error("tree content " + want.slice(0, 12) + " is corrupt");
    const fd = fs.openSync(dest, "wx", mode);
    try {
      let at = 0;
      while (at < bytes.length) at += fs.writeSync(fd, bytes, at);
      return raw(fs.fstatSync(fd));
    } finally { fs.closeSync(fd); }
  },
  stat(abs) {
    const s = fs.lstatSync(abs, { throwIfNoEntry: false });
    return s ? raw(s) : null;
  },
  hash([abs, objects, store]) {
    const before = fs.lstatSync(abs, { throwIfNoEntry: false });
    if (!before || !before.isFile()) return null;
    const bytes = fs.readFileSync(abs);
    const after = fs.lstatSync(abs, { throwIfNoEntry: false });
    if (!after || !same(before, after)) return null;
    const hash = sha(bytes);
    if (store) {
      const dir = path.join(objects, hash.slice(0, 2));
      const to = path.join(dir, hash);
      const there = fs.lstatSync(to, { throwIfNoEntry: false });
      if (!there || there.size !== bytes.length) {
        fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
        const tmp = to + "." + process.pid + "." + require("node:worker_threads").threadId + "." + ++n + ".tmp";
        fs.writeFileSync(tmp, bytes, { mode: 0o600 });
        rename(tmp, to);
      }
    }
    return [hash, raw(after)];
  },
};
parentPort.on("message", ({ op, items }) => {
  try {
    parentPort.postMessage({ results: items.map(ops[op]) });
  } catch (error) {
    parentPort.postMessage({ error: String((error && error.message) || error), code: error && error.code });
  }
});
`;

const CHUNK = 128;
/** Below this, threads cost more than they save. */
export const WORKER_MIN_ITEMS = 400;
/** Threads nobody used for this long stop. */
const IDLE_MS = 10_000;

export class TreeWorkers {
  private workers: Worker[] = [];
  private idle?: ReturnType<typeof setTimeout>;
  private turn: Promise<unknown> = Promise.resolve();

  /** Threads start on first use and stop when idle. Calls take turns: each uses every thread. */
  constructor(private readonly size = Math.max(2, Math.min(6, os.availableParallelism()))) {}

  map<K extends keyof Ops>(op: K, items: readonly Ops[K]["item"][]): Promise<Ops[K]["result"][]> {
    clearTimeout(this.idle);
    const run = this.turn.then(() => this.run(op, items));
    this.turn = run.catch(() => undefined).then(() => {
      clearTimeout(this.idle);
      this.idle = setTimeout(() => void this.close(), IDLE_MS);
      this.idle.unref?.();
    });
    return run;
  }

  private async run<K extends keyof Ops>(op: K, items: readonly Ops[K]["item"][]): Promise<Ops[K]["result"][]> {
    const out = new Array<Ops[K]["result"]>(items.length);
    const chunks = Math.ceil(items.length / CHUNK);
    let next = 0;
    let failed: Error | undefined;
    const drive = async (w: Worker) => {
      while (next < chunks && !failed) {
        const at = next++ * CHUNK;
        try {
          const results = await this.call(w, op, items.slice(at, at + CHUNK));
          for (let i = 0; i < results.length; i++) {
            out[at + i] = results[i] as Ops[K]["result"];
          }
        } catch (error) {
          failed ??= error as Error;
        }
      }
    };
    await Promise.all(this.start(Math.min(this.size, chunks)).map(drive));
    if (failed) {
      throw failed;
    }
    return out;
  }

  private start(count: number): Worker[] {
    while (this.workers.length < count) {
      const w = new Worker(SOURCE, { eval: true, execArgv: [], env: {} });
      // Never what keeps the process alive, and never an uncaught error: a call in flight has its own handlers.
      w.unref();
      w.on("error", () => undefined);
      w.on("exit", () => {
        this.workers = this.workers.filter((x) => x !== w);
      });
      this.workers.push(w);
    }
    return this.workers.slice(0, count);
  }

  private call(w: Worker, op: string, items: readonly unknown[]): Promise<unknown[]> {
    return new Promise((resolve, reject) => {
      w.ref();
      const done = () => {
        w.unref();
        w.off("message", onMessage);
        w.off("error", onError);
        w.off("exit", onExit);
      };
      const onMessage = (m: { results?: unknown[]; error?: string; code?: string }) => {
        done();
        if (m.results) {
          resolve(m.results);
        } else {
          reject(Object.assign(new Error(m.error), { code: m.code }));
        }
      };
      const onError = (e: unknown) => {
        done();
        reject(e instanceof Error ? e : new Error(String(e)));
      };
      const onExit = () => onError(new Error("a tree worker stopped"));
      w.on("message", onMessage);
      w.on("error", onError);
      w.on("exit", onExit);
      w.postMessage({ op, items });
    });
  }

  async close(): Promise<void> {
    await Promise.all(this.workers.splice(0).map((w) => w.terminate().catch(() => undefined)));
  }
}

/** One pool per process. */
export const treeWorkers = new TreeWorkers();
