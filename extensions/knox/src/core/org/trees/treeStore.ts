/**
 * Byte-exact trees (ORG-188): freeze a folder into a manifest, check it out
 * somewhere else, and say exactly what changed there. No git.
 *
 *  - A **manifest** lists every path with the sha-256 of its bytes, whether it
 *    is a file or a symlink, and the executable bit. `hash` identifies it.
 *  - Bytes are blobs in the store's `objects/`, shared between manifests. A
 *    checkout is written from blobs, never from the folder, so a save in the
 *    middle cannot mix two states. Every blob is checked when it is read.
 *  - A file over `maxFileBytes` is listed but not stored: it is copied from
 *    the folder, must still have the same bytes, and a change may not touch it.
 *  - A symlink that points out of the folder is left out: a checkout must hold
 *    no way back into the user's files.
 *
 * Freezing is incremental: a stat cache skips files whose size, mtime, ctime,
 * and inode are unchanged since they were hashed, except files touched so
 * close to the last freeze that the clock could not tell the two apart.
 */

import { createHash } from "node:crypto";
import fs from "node:fs";
import fsp from "node:fs/promises";
import path from "node:path";

import { renameRetry, renameRetrySync } from "../../util/renameRetry";
import { writeJsonDurable } from "../durableJson";
import { treeWorkers, WORKER_MIN_ITEMS, type RawStat } from "./treeWorkers";
import { childLayers, isIgnored, isNeverInTree, rootLayers, type TreeLayers } from "./treeIgnore";

export const MAX_TREE_FILE_BYTES = 64 * 1024 * 1024;
export const TREE_STORE_BYTES = 2 * 1024 * 1024 * 1024;
const PARALLEL = 32;
/** Small files of small trees are written in place, this many at a time (a few milliseconds). */
const SLICE = 32;
const SMALL_BYTES = 256 * 1024;
/** A file changed this close to the freeze is hashed again next time. */
const RACY_MS = 2_000;

export interface TreeEntry {
  /** sha-256 of the bytes, or of the link target. */
  sha: string;
  kind: "file" | "link";
  size: number;
  exec?: true;
  /** Too large to store; copied from the folder. */
  disk?: true;
}

export interface TreeManifest {
  version: 1;
  files: Record<string, TreeEntry>;
}

export interface TreeBase {
  hash: string;
  manifest: TreeManifest;
}

/** The editor's checkpoint encryption, when it is on. */
export interface TreeCipher {
  /** Absent when encryption is off; what was sealed before can still be opened. */
  seal?(bytes: Uint8Array): Uint8Array;
  open(bytes: Uint8Array): Uint8Array;
}

export interface TreeChange {
  path: string;
  before?: TreeEntry;
  after?: TreeEntry;
}

/** `[size, mtimeMs, ctimeMs, ino, sha, exec]` */
type Stat = [number, number, number, number, string, 0 | 1];
interface StatCache {
  at: number;
  files: Map<string, Stat>;
}

/** The hash on record for a file that has not changed since, or undefined. */
function trusted(cache: StatCache, rel: string, s: readonly [number, number, number, number, ...unknown[]]): string | undefined {
  const hit = cache.files.get(rel);
  return hit && hit[0] === s[0] && hit[1] === s[1] && hit[2] === s[2] && hit[3] === s[3] && Math.max(s[1], s[2]) < cache.at - RACY_MS ? hit[4] : undefined;
}

function sameCached(a: Stat | undefined, b: Stat): boolean {
  return a !== undefined && a.every((v, i) => v === b[i]);
}

const sha256 = (bytes: Uint8Array | string) => createHash("sha256").update(bytes).digest("hex");

/** Directories that are not the parent of another: creating them creates the rest. */
function deepest(dirs: readonly string[]): string[] {
  const all = new Set(dirs.filter((d) => d !== "."));
  for (const d of [...all]) {
    for (let i = d.lastIndexOf("/"); i > 0; i = d.lastIndexOf("/", i - 1)) {
      all.delete(d.slice(0, i));
    }
  }
  return [...all];
}

/** Wait until a file written now gets a later time than every file in `stats`. False when the clock is too coarse to wait for. */
async function clockPassed(probe: string, stats: ReadonlyMap<string, Stat>): Promise<boolean> {
  let last = 0;
  for (const s of stats.values()) {
    last = Math.max(last, s[1], s[2]);
  }
  try {
    for (let i = 0; i < 25; i++) {
      await fsp.writeFile(probe, String(i));
      const s = await fsp.lstat(probe);
      if (s.mtimeMs > last && s.ctimeMs > last) {
        return true;
      }
      await new Promise((r) => setTimeout(r, 2));
    }
    return false;
  } finally {
    await fsp.rm(probe, { force: true });
  }
}

/** Relative, no `..`, nothing git or Windows would read as something else. */
export function isTreePath(rel: string): boolean {
  return (
    rel.length > 0 &&
    rel.length <= 4_096 &&
    !path.isAbsolute(rel) &&
    !/^[A-Za-z]:/.test(rel) &&
    !/[\0\n\r\\]/.test(rel) &&
    rel.split("/").every((s) => s !== "" && s !== "." && s !== ".." && s.toLowerCase() !== ".git")
  );
}

export async function eachLimit<T>(items: readonly T[], fn: (item: T) => Promise<void>, limit = PARALLEL): Promise<void> {
  let next = 0;
  let failed: unknown;
  const worker = async () => {
    while (next < items.length && failed === undefined) {
      const item = items[next++];
      try {
        await fn(item);
      } catch (error) {
        failed ??= error ?? new Error("failed");
      }
    }
  };
  await Promise.all(Array.from({ length: Math.min(limit, items.length) }, worker));
  if (failed !== undefined) {
    throw failed;
  }
}

/** Cone mode, as `git sparse-checkout`: files at the root and beside each ancestor, and everything under `dirs`. */
export function inSparse(rel: string, dirs: readonly string[] | undefined): boolean {
  if (!dirs) {
    return true;
  }
  const parent = rel.includes("/") ? rel.slice(0, rel.lastIndexOf("/")) : "";
  return parent === "" || dirs.some((d) => rel.startsWith(`${d}/`) || d === parent || d.startsWith(`${parent}/`));
}

export function manifestHash(manifest: TreeManifest): string {
  const h = createHash("sha256");
  for (const p of Object.keys(manifest.files).sort()) {
    const f = manifest.files[p];
    h.update(`${p}\0${f.sha}\0${f.kind}\0${f.exec ? "x" : ""}\0`);
  }
  return h.digest("hex");
}

async function statOf(abs: string): Promise<fs.Stats | undefined> {
  try {
    return await fsp.lstat(abs);
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code;
    if (code === "ENOENT" || code === "ENOTDIR") {
      return undefined;
    }
    throw error;
  }
}

const isExec = (s: fs.Stats) => process.platform !== "win32" && (s.mode & 0o111) !== 0;
const sameStat = (a: fs.Stats, b: fs.Stats) => a.size === b.size && a.mtimeMs === b.mtimeMs && a.ctimeMs === b.ctimeMs && a.ino === b.ino;

export interface FreezeOptions {
  /** Paths kept even if an ignore rule excludes them. */
  include?: readonly string[];
}

export class TreeStore {
  private blobs?: Map<string, number>;
  private bytes = 0;
  /** Blobs being written, so files with the same bytes write one. */
  private readonly writing = new Map<string, Promise<void>>();
  private queue: Promise<unknown> = Promise.resolve();

  constructor(
    readonly dir: string,
    private readonly options: { cipher?: () => Promise<TreeCipher | undefined>; maxFileBytes?: number; maxStoreBytes?: number } = {},
  ) {}

  private get maxFileBytes(): number {
    return this.options.maxFileBytes ?? MAX_TREE_FILE_BYTES;
  }

  /** Freeze and GC never overlap: a blob written by one must not be swept by the other. */
  private exclusive<T>(fn: () => Promise<T>): Promise<T> {
    const run = this.queue.then(fn, fn);
    this.queue = run.catch(() => undefined);
    return run;
  }

  // -------------------------------------------------------------------------
  // Blobs

  private blobPath(sha: string): string {
    return path.join(this.dir, "objects", sha.slice(0, 2), sha);
  }

  private async index(): Promise<Map<string, number>> {
    if (!this.blobs) {
      const found = new Map<string, number>();
      let total = 0;
      for (const prefix of await fsp.readdir(path.join(this.dir, "objects")).catch(() => [] as string[])) {
        for (const name of await fsp.readdir(path.join(this.dir, "objects", prefix)).catch(() => [] as string[])) {
          if (/^[0-9a-f]{64}$/.test(name)) {
            const size = (await statOf(path.join(this.dir, "objects", prefix, name)))?.size ?? 0;
            found.set(name, size);
            total += size;
          }
        }
      }
      this.blobs = found;
      this.bytes = total;
    }
    return this.blobs;
  }

  private async put(bytes: Buffer, sha: string): Promise<void> {
    const blobs = await this.index();
    if (blobs.has(sha)) {
      return;
    }
    let run = this.writing.get(sha);
    if (!run) {
      run = this.writeBlob(blobs, bytes, sha).finally(() => this.writing.delete(sha));
      this.writing.set(sha, run);
    }
    return run;
  }

  private async writeBlob(blobs: Map<string, number>, bytes: Buffer, sha: string): Promise<void> {
    const cipher = await this.options.cipher?.();
    const payload = cipher?.seal ? cipher.seal(bytes) : bytes;
    if (this.bytes + payload.length > (this.options.maxStoreBytes ?? TREE_STORE_BYTES)) {
      throw new Error("the Department's tree storage is full; finish or cancel open tickets to free it");
    }
    const at = this.blobPath(sha);
    await fsp.mkdir(path.dirname(at), { recursive: true, mode: 0o700 });
    const tmp = `${at}.${process.pid}.${Math.random().toString(36).slice(2)}.tmp`;
    try {
      await fsp.writeFile(tmp, payload, { mode: 0o600 });
      await renameRetry(tmp, at);
    } catch (error) {
      await fsp.rm(tmp, { force: true }).catch(() => undefined);
      throw error;
    }
    if (!blobs.has(sha)) {
      blobs.set(sha, payload.length);
      this.bytes += payload.length;
    }
  }

  /** Keep bytes on their own (a round's file). Returns their sha-256. */
  async putBytes(bytes: Buffer): Promise<string> {
    const sha = sha256(bytes);
    return this.exclusive(async () => {
      await this.put(bytes, sha);
      return sha;
    });
  }

  /** `read` for an unsealed blob, without waiting. */
  private readPlain(sha: string): Buffer {
    let bytes: Buffer;
    try {
      bytes = fs.readFileSync(this.blobPath(sha));
    } catch {
      this.blobs?.delete(sha);
      throw new Error(`tree content ${sha.slice(0, 12)} is missing`);
    }
    if (sha256(bytes) !== sha) {
      this.blobs?.delete(sha);
      throw new Error(`tree content ${sha.slice(0, 12)} is corrupt`);
    }
    return bytes;
  }

  /** Bytes of a blob, checked. Throws when it is missing, corrupt, or cannot be opened. */
  async read(sha: string): Promise<Buffer> {
    let stored: Buffer;
    try {
      stored = await fsp.readFile(this.blobPath(sha));
    } catch {
      this.blobs?.delete(sha);
      throw new Error(`tree content ${sha.slice(0, 12)} is missing`);
    }
    const cipher = await this.options.cipher?.();
    let bytes = stored;
    if (sha256(stored) !== sha && cipher) {
      bytes = Buffer.from(cipher.open(stored));
    }
    if (sha256(bytes) !== sha) {
      // Not counted as stored any more, so the next freeze writes it again.
      this.blobs?.delete(sha);
      throw new Error(`tree content ${sha.slice(0, 12)} is corrupt`);
    }
    return bytes;
  }

  // -------------------------------------------------------------------------
  // Manifests

  private manifestPath(hash: string): string {
    return path.join(this.dir, "manifests", `${hash}.json`);
  }

  load(hash: string): TreeBase | undefined {
    if (!/^[0-9a-f]{64}$/.test(hash)) {
      return undefined;
    }
    try {
      const manifest = JSON.parse(fs.readFileSync(this.manifestPath(hash), "utf8")) as TreeManifest;
      return manifest.version === 1 && manifestHash(manifest) === hash && Object.keys(manifest.files).every(isTreePath) ? { hash, manifest } : undefined;
    } catch {
      return undefined;
    }
  }

  /** `files` in path order. */
  private save(files: Record<string, TreeEntry>): TreeBase {
    const manifest: TreeManifest = { version: 1, files };
    const hash = manifestHash(manifest);
    if (!fs.existsSync(this.manifestPath(hash))) {
      fs.mkdirSync(path.join(this.dir, "manifests"), { recursive: true, mode: 0o700 });
      writeJsonDurable(this.manifestPath(hash), manifest);
    }
    return { hash, manifest };
  }

  // -------------------------------------------------------------------------
  // Stat cache

  private loadStats(file: string): StatCache {
    try {
      const raw = JSON.parse(fs.readFileSync(file, "utf8")) as { at: number; files: [string, ...Stat][] };
      return { at: raw.at, files: new Map(raw.files.map(([p, ...s]) => [p, s as Stat])) };
    } catch {
      return { at: 0, files: new Map() };
    }
  }

  private saveStats(file: string, at: number, stats: ReadonlyMap<string, Stat>): void {
    try {
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(`${file}.tmp`, JSON.stringify({ at, files: [...stats].map(([p, s]) => [p, ...s]) }), { mode: 0o600 });
      renameRetrySync(`${file}.tmp`, file);
    } catch {
      // Only a cache.
    }
  }

  // -------------------------------------------------------------------------
  // Walk

  /** Files and links under `root` that belong to its tree. */
  private async walk(root: string, skip: ReadonlySet<string>, keep: ReadonlySet<string>): Promise<string[]> {
    const out: string[] = [];
    const keepDirs = new Set<string>();
    for (const p of keep) {
      for (let i = p.indexOf("/"); i >= 0; i = p.indexOf("/", i + 1)) {
        keepDirs.add(p.slice(0, i));
      }
    }
    let level: { dir: string; layers: TreeLayers; ignored: boolean }[] = [{ dir: "", layers: rootLayers(root), ignored: false }];
    while (level.length) {
      const next: typeof level = [];
      await eachLimit(level, async ({ dir, layers, ignored }) => {
        let entries: fs.Dirent[];
        try {
          entries = await fsp.readdir(path.join(root, dir), { withFileTypes: true });
        } catch (error) {
          const code = (error as NodeJS.ErrnoException).code;
          if (code === "ENOENT" || code === "ENOTDIR") {
            return; // removed while walking
          }
          throw error;
        }
        for (const e of entries) {
          const rel = dir ? `${dir}/${e.name}` : e.name;
          if (isNeverInTree(e.name) || skip.has(rel) || !isTreePath(rel)) {
            continue;
          }
          const excluded = ignored || isIgnored(layers, rel, e.isDirectory());
          if (e.isDirectory()) {
            if (!excluded) {
              next.push({ dir: rel, layers: childLayers(layers, root, rel), ignored: false });
            } else if (keepDirs.has(rel)) {
              next.push({ dir: rel, layers, ignored: true });
            }
          } else if ((e.isFile() || e.isSymbolicLink()) && (!excluded || keep.has(rel))) {
            out.push(rel);
          }
        }
      });
      level = next;
    }
    return out.sort();
  }

  /**
   * What the stat cache and the workers can answer about many paths at once.
   * A path that is missing here (a link, a large file, one that changed while
   * it was read) is looked at on its own by `entry`.
   */
  private async bulk(root: string, paths: readonly string[], cache: StatCache, stats: Map<string, Stat>, store: boolean): Promise<Map<string, TreeEntry>> {
    const out = new Map<string, TreeEntry>();
    const blobs = await this.index();
    const cipher = store ? await this.options.cipher?.() : undefined;
    const add = (rel: string, sha: string, s: RawStat) => {
      const exec = process.platform !== "win32" && (s[4] & 0o111) !== 0;
      stats.set(rel, [s[0], s[1], s[2], s[3], sha, exec ? 1 : 0]);
      out.set(rel, { sha, kind: "file", size: s[0], ...(exec ? { exec: true as const } : {}) });
    };
    const found = await treeWorkers.map("stat", paths.map((p) => path.join(root, p)));
    const toHash: string[] = [];
    const sizes = new Map<string, number>();
    paths.forEach((rel, i) => {
      const s = found[i];
      if (!s || s[5] !== 0 || s[0] > this.maxFileBytes) {
        return;
      }
      const sha = trusted(cache, rel, s);
      if (sha && (!store || blobs.has(sha))) {
        add(rel, sha, s);
      } else {
        toHash.push(rel);
        sizes.set(rel, s[0]);
      }
    });
    // Sealing needs the editor's key, which stays on this thread.
    if (cipher?.seal) {
      return out;
    }
    if (store) {
      const room = (this.options.maxStoreBytes ?? TREE_STORE_BYTES) - this.bytes;
      const worst = toHash.reduce((n, rel) => n + sizes.get(rel)!, 0);
      if (worst > room) {
        return out; // one by one, so the cap is exact
      }
    }
    const objects = path.join(this.dir, "objects");
    const hashed = await treeWorkers.map("hash", toHash.map((rel): [string, string, 0 | 1] => [path.join(root, rel), objects, store ? 1 : 0]));
    toHash.forEach((rel, i) => {
      const h = hashed[i];
      if (h) {
        add(rel, h[0], h[1]);
        if (store && !blobs.has(h[0])) {
          blobs.set(h[0], h[1][0]);
          this.bytes += h[1][0];
        }
      }
    });
    return out;
  }

  private async inBulk(root: string, paths: readonly string[], cache: StatCache, stats: Map<string, Stat>, store: boolean): Promise<Map<string, TreeEntry>> {
    return paths.length < WORKER_MIN_ITEMS ? new Map() : this.bulk(root, paths, cache, stats, store);
  }

  /** One path as it is now; undefined when it is gone or does not belong in a tree. */
  private async entry(root: string, rel: string, cache: StatCache, stats: Map<string, Stat>, store: boolean): Promise<TreeEntry | undefined> {
    const abs = path.join(root, rel);
    for (let attempt = 0; ; attempt++) {
      const s = await statOf(abs);
      if (!s) {
        return undefined;
      }
      if (s.isSymbolicLink()) {
        const target = await fsp.readlink(abs).catch(() => undefined);
        if (target === undefined) {
          continue;
        }
        const to = path.resolve(path.dirname(abs), target);
        if (path.isAbsolute(target) || !(to === root || to.startsWith(root + path.sep)) || path.relative(root, to).split(path.sep).includes(".git")) {
          return undefined;
        }
        const bytes = Buffer.from(target);
        const sha = sha256(bytes);
        if (store) {
          await this.put(bytes, sha);
        }
        return { sha, kind: "link", size: bytes.length };
      }
      if (!s.isFile()) {
        return undefined;
      }
      const exec = isExec(s);
      const disk = s.size > this.maxFileBytes;
      let sha = trusted(cache, rel, [s.size, s.mtimeMs, s.ctimeMs, s.ino]);
      if (!sha || (store && !disk && !(await this.index()).has(sha))) {
        if (disk) {
          const h = createHash("sha256");
          for await (const chunk of fs.createReadStream(abs)) {
            h.update(chunk as Buffer);
          }
          sha = h.digest("hex");
        } else {
          const bytes = await fsp.readFile(abs);
          sha = sha256(bytes);
          const after = await statOf(abs);
          if (after && sameStat(s, after) && store) {
            await this.put(bytes, sha);
          }
        }
        const after = await statOf(abs);
        if (!after || !sameStat(s, after)) {
          if (attempt >= 4) {
            throw new Error(`${rel} keeps changing`);
          }
          continue;
        }
      }
      stats.set(rel, [s.size, s.mtimeMs, s.ctimeMs, s.ino, sha, exec ? 1 : 0]);
      return { sha, kind: "file", size: s.size, ...(exec ? { exec: true as const } : {}), ...(disk ? { disk: true as const } : {}) };
    }
  }

  /** The folder as it is now, bytes stored. */
  freeze(folder: string, options: FreezeOptions = {}): Promise<TreeBase> {
    return this.exclusive(async () => {
      const root = await fsp.realpath(folder);
      const statFile = path.join(this.dir, "stat", `${sha256(root).slice(0, 32)}.json`);
      const cache = this.loadStats(statFile);
      const at = Date.now();
      const stats = new Map<string, Stat>();
      const files: Record<string, TreeEntry> = {};
      const paths = await this.walk(root, new Set(), new Set(options.include ?? []));
      await this.index();
      const known = await this.inBulk(root, paths, cache, stats, true);
      await eachLimit(
        paths.filter((p) => !known.has(p)),
        async (rel) => {
          const e = await this.entry(root, rel, cache, stats, true);
          if (e) {
            known.set(rel, e);
          }
        },
      );
      for (const rel of paths) {
        const e = known.get(rel);
        if (e) {
          files[rel] = e;
        }
      }
      // Nothing new: the cache on disk still says the same.
      if (stats.size !== cache.files.size || [...stats].some(([p, st]) => !sameCached(cache.files.get(p), st) || Math.max(st[1], st[2]) >= cache.at - RACY_MS)) {
        this.saveStats(statFile, at, stats);
      }
      return this.save(files);
    });
  }

  /**
   * Write a manifest to an empty `dest`. Throws, and removes `dest`, when any
   * content is missing or corrupt: there is never a partial tree. `folder`
   * supplies files too large to store.
   */
  async checkout(base: TreeBase, dest: string, options: { folder: string; sparse?: readonly string[] }): Promise<void> {
    if (fs.existsSync(dest) && fs.readdirSync(dest).length) {
      throw new Error(`${dest} is not empty`);
    }
    const stats = new Map<string, Stat>();
    const entries = Object.entries(base.manifest.files).filter(([p]) => inSparse(p, options.sparse));
    try {
      await fsp.mkdir(dest, { recursive: true, mode: 0o700 });
      await eachLimit(deepest(entries.map(([p]) => path.posix.dirname(p))), async (d) => {
        await fsp.mkdir(path.join(dest, d), { recursive: true });
      });
      const files = entries.filter(([, e]) => e.kind === "file");
      const stored = files.filter(([, e]) => !e.disk);
      const sealed = Boolean(await this.options.cipher?.());
      let sliced = 0;
      if (stored.length >= WORKER_MIN_ITEMS && !sealed) {
        const written = await treeWorkers.map("checkout", stored.map(([p, e]): [string, string, string, number] => [this.blobPath(e.sha), path.join(dest, p), e.sha, e.exec ? 0o755 : 0o644]));
        stored.forEach(([p, e], i) => stats.set(p, [written[i][0], written[i][1], written[i][2], written[i][3], e.sha, e.exec ? 1 : 0]));
      }
      await eachLimit(
        files.filter(([p]) => !stats.has(p)),
        async ([p, e]) => {
          const abs = path.join(dest, p);
          if (e.disk) {
            await fsp.copyFile(path.join(options.folder, p), abs, fs.constants.COPYFILE_FICLONE);
            const h = createHash("sha256");
            for await (const chunk of fs.createReadStream(abs)) {
              h.update(chunk as Buffer);
            }
            if (h.digest("hex") !== e.sha) {
              throw new Error(`${p} changed while it was copied`);
            }
            await fsp.chmod(abs, e.exec ? 0o755 : 0o644);
          } else if (!sealed && e.size <= SMALL_BYTES) {
            fs.writeFileSync(abs, this.readPlain(e.sha), { mode: e.exec ? 0o755 : 0o644, flag: "wx" });
            if (++sliced % SLICE === 0) {
              await new Promise((r) => setImmediate(r));
            }
          } else {
            await fsp.writeFile(abs, await this.read(e.sha), { mode: e.exec ? 0o755 : 0o644, flag: "wx" });
          }
          const s = fs.lstatSync(abs);
          stats.set(p, [s.size, s.mtimeMs, s.ctimeMs, s.ino, e.sha, e.exec ? 1 : 0]);
        },
      );
      // Links last: nothing is ever written through one.
      for (const [p, e] of entries) {
        if (e.kind === "link") {
          await fsp.symlink((await this.read(e.sha)).toString(), path.join(dest, p));
        }
      }
      // Nobody else has written here yet. Once the file clock has ticked past
      // the last write, any later edit shows in a file's times, so these stats
      // can be trusted. A file system that keeps whole seconds gets no cache.
      if (await clockPassed(`${dest}.tick`, stats)) {
        this.saveStats(`${dest}.stat.json`, Date.now() + RACY_MS * 2, stats);
      }
    } catch (error) {
      await fsp.rm(dest, { recursive: true, force: true });
      await fsp.rm(`${dest}.stat.json`, { force: true });
      throw error;
    }
  }

  /** What `dest` differs in from the manifest it was checked out from. New bytes are stored. */
  async changes(base: TreeBase, dest: string, options: { exclude?: readonly string[]; sparse?: readonly string[] } = {}): Promise<TreeChange[]> {
    const root = await fsp.realpath(dest);
    const cache = this.loadStats(`${dest}.stat.json`);
    const tracked = Object.keys(base.manifest.files).filter((p) => inSparse(p, options.sparse));
    const skip = new Set(options.exclude ?? []);
    const paths = await this.walk(root, skip, new Set(tracked));
    const out: TreeChange[] = [];
    const seen = new Set(paths);
    const same = (a: TreeEntry | undefined, b: TreeEntry | undefined) => a?.sha === b?.sha && a?.kind === b?.kind && Boolean(a?.exec) === Boolean(b?.exec);
    const known = await this.inBulk(root, paths, cache, new Map(), false);
    await eachLimit(paths, async (rel) => {
      const before = base.manifest.files[rel];
      const now = known.get(rel) ?? (await this.entry(root, rel, cache, new Map(), false));
      if (!now) {
        const s = await statOf(path.join(root, rel));
        if (s?.isSymbolicLink()) {
          throw new Error(`${rel} is a symlink out of the checkout; a change cannot contain one`);
        }
        if (before) {
          out.push({ path: rel, before });
        }
        return;
      }
      if (same(before, now)) {
        return;
      }
      if (now.kind === "link" || before?.kind === "link") {
        throw new Error(`${rel} is a symlink; a change cannot add or alter one`);
      }
      if (now.disk || before?.disk) {
        throw new Error(`${rel} is larger than ${Math.round(this.maxFileBytes / 1024 / 1024)} MB; a change cannot touch it`);
      }
      // The caller reads it back from here, so a later edit cannot slip in.
      const stored = await this.entry(root, rel, { at: 0, files: new Map() }, new Map(), true);
      if (!same(before, stored)) {
        out.push({ path: rel, before, after: stored });
      }
    });
    for (const rel of tracked) {
      if (!seen.has(rel) && !skip.has(rel) && !rel.split("/").some(isNeverInTree)) {
        if (base.manifest.files[rel].kind === "link") {
          throw new Error(`${rel} is a symlink; a change cannot remove one`);
        }
        out.push({ path: rel, before: base.manifest.files[rel] });
      }
    }
    return out.sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
  }

  /** Drop manifests not in `keep`, and the content only they named. `content` adds single blobs to keep. */
  gc(keep: Iterable<string>, content: () => Iterable<string> = () => []): Promise<{ manifests: number; blobs: number }> {
    return this.exclusive(async () => {
      const kept = new Set(keep);
      const live = new Set<string>(content());
      let manifests = 0;
      for (const name of await fsp.readdir(path.join(this.dir, "manifests")).catch(() => [] as string[])) {
        const hash = /^([0-9a-f]{64})\.json$/.exec(name)?.[1];
        if (hash && kept.has(hash)) {
          const base = this.load(hash);
          if (!base) {
            return { manifests: 0, blobs: 0 }; // unreadable: delete nothing
          }
          for (const e of Object.values(base.manifest.files)) {
            live.add(e.sha);
          }
        } else {
          await fsp.rm(path.join(this.dir, "manifests", name), { force: true });
          manifests++;
        }
      }
      let blobs = 0;
      for (const [sha, size] of [...(await this.index())]) {
        if (!live.has(sha)) {
          await fsp.rm(this.blobPath(sha), { force: true });
          this.blobs!.delete(sha);
          this.bytes -= size;
          blobs++;
        }
      }
      return { manifests, blobs };
    });
  }
}
