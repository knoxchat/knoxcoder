/**
 * Ticket and queue trees without git (ORG-190): the same two ports the git
 * trees implement, on `trees/treeStore.ts`. A checkout is a frozen copy of
 * the user's folder in the org dir; its change is what differs from that
 * frozen state. `git` is never required. When it is there, the paths it
 * tracks despite an ignore rule are kept too.
 */

import { execFile } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

import type { IDE } from "..";
import { toFileUri, wrapIdeForWorktree, WORKTREE_FILE_COUNT_WARN, type AgentWorktreeState } from "../tools/worktree";
import { localPathOrUriToPath } from "../util/pathToUri";
import { writeJsonDurable } from "./durableJson";
import { nodeCommandRunner, type CommandRunner, type QueueTree } from "./ports";
import { ORG_DIR_NAME, orgGlobalRoot, orgProjectId, type OrgStore } from "./store/orgStore";
import { laneBlobs } from "./rounds";
import { isTreePath, TreeStore, type TreeBase } from "./trees/treeStore";
import { exactText, treePatch } from "./trees/treeDiff";
import { prepareTree, runTreeSetup, touchesManifest, unlinkTree, type TreeSetupConfig } from "./treeSetup";
import type { Ticket } from "./types";
import { diffHash, liveQueueTrees, orgWorktreesDir, parseUnifiedDiffstat, sparsePathsForScope, ticketBranchName, ticketWorktreePath, type FileVersions, type TicketWorktree, type TicketWorktreeManager } from "./worktrees";

export interface CheckpointTreeOptions {
  ide: IDE;
  workspaceDir: string;
  globalDir?: string;
  sparseThreshold?: number;
  setup?: TreeSetupConfig;
  run?: CommandRunner;
  signal?: AbortSignal;
}

const stores = new Map<string, TreeStore>();

/** One per project and process: freeze and GC take turns through it. */
export function treeStoreFor(options: Pick<CheckpointTreeOptions, "ide" | "workspaceDir" | "globalDir">): TreeStore {
  const root = localPathOrUriToPath(options.workspaceDir);
  return treeStoreAt(path.join(options.globalDir ?? orgGlobalRoot(), ORG_DIR_NAME, orgProjectId(root), "trees"), options.ide);
}

/** The tree store of an org dir (`<org dir>/trees`). */
export function treeStoreAt(dir: string, ide: IDE): TreeStore {
  let store = stores.get(dir);
  if (!store) {
    store = new TreeStore(dir, { cipher: async () => ide.checkpointCipher?.() });
    stores.set(dir, store);
  }
  return store;
}

/** Bases of queue trees open in this process; GC keeps them. */
const liveBases = new Map<string, string>();

/** Paths git tracks although an ignore rule excludes them. Empty without git. */
function trackedIgnored(root: string): Promise<string[]> {
  if (!fs.existsSync(path.join(root, ".git"))) {
    return Promise.resolve([]);
  }
  return new Promise((resolve) => {
    execFile("git", ["ls-files", "-z", "-c", "-i", "--exclude-standard"], { cwd: root, maxBuffer: 64 * 1024 * 1024, timeout: 30_000 }, (error, stdout) =>
      resolve(error ? [] : String(stdout).split("\0").filter((p) => p && isTreePath(p))),
    );
  });
}

export async function freezeWorkspace(store: TreeStore, root: string): Promise<TreeBase> {
  return store.freeze(root, { include: await trackedIgnored(root) });
}

/** `git` in a checkout must not find a repository the org dir happens to be inside. */
export function setGitCeiling(dir: string): void {
  const key = "GIT_CEILING_DIRECTORIES";
  const now = (process.env[key] ?? "").split(path.delimiter).filter(Boolean);
  if (!now.includes(dir)) {
    process.env[key] = [...now, dir].join(path.delimiter);
  }
}

interface Sidecar {
  source: "checkpoint";
  base: string;
  linked: string[];
  sparse?: string[];
  branch: string;
}

const sidecarPath = (at: string) => `${at}.json`;

function readSidecar(at: string): Sidecar | undefined {
  try {
    const v = JSON.parse(fs.readFileSync(sidecarPath(at), "utf8")) as Partial<Sidecar>;
    const safe = (l: unknown): l is string => typeof l === "string" && !path.isAbsolute(l) && !l.split(/[\\/]/).includes("..");
    return v.source === "checkpoint" && typeof v.base === "string" && typeof v.branch === "string"
      ? { source: "checkpoint", base: v.base, branch: v.branch, linked: (v.linked ?? []).filter(safe), ...(v.sparse ? { sparse: v.sparse.filter(safe) } : {}) }
      : undefined;
  } catch {
    return undefined;
  }
}

/** Whether a ticket's checkout on disk is a checkpoint tree (its sidecar says so). */
export function isCheckpointTree(worktreePath: string): boolean {
  return readSidecar(worktreePath) !== undefined;
}

function removeTree(at: string, linked: readonly string[]): void {
  unlinkTree(at, linked);
  for (const f of [sidecarPath(at), `${at}.stat.json`, at]) {
    fs.rmSync(f, { recursive: true, force: true });
  }
}

function stateFor(root: string, at: string, sessionId: string, branch: string): AgentWorktreeState {
  return { enabled: true, sessionId, workspaceUri: toFileUri(root), worktreePath: at, worktreeUri: toFileUri(at), branch, createdAt: Date.now() };
}

/** The path as the checkout may write it: in the tree, and not through a symlink. */
function writablePath(root: string, rel: string): string {
  if (!isTreePath(rel)) {
    throw new Error(`not a path in the tree: ${rel}`);
  }
  let at = root;
  for (const s of rel.split("/")) {
    at = path.join(at, s);
    if (fs.lstatSync(at, { throwIfNoEntry: false })?.isSymbolicLink()) {
      throw new Error(`${rel} goes through a symlink`);
    }
  }
  return at;
}

function writeText(root: string, files: ReadonlyMap<string, string | undefined>, modes?: ReadonlyMap<string, boolean>): void {
  for (const [rel, text] of files) {
    const abs = writablePath(root, rel);
    if (text === undefined) {
      fs.rmSync(abs, { force: true });
      continue;
    }
    fs.mkdirSync(path.dirname(abs), { recursive: true });
    fs.writeFileSync(abs, text);
    if (modes?.has(rel)) {
      fs.chmodSync(abs, modes.get(rel) ? 0o755 : 0o644);
    }
  }
}

/** What stands for a binary file where the pipeline compares text: its exact bytes, as a hash. */
export function binaryToken(sha: string | undefined): string | undefined {
  return sha === undefined ? undefined : `\0sha256:${sha}`;
}

export function createCheckpointTicketWorktreeManager(options: CheckpointTreeOptions): TicketWorktreeManager {
  const root = localPathOrUriToPath(options.workspaceDir);
  const store = treeStoreFor(options);
  const run = options.run ?? nodeCommandRunner;
  const setup = options.setup ?? {};
  const live = new Map<string, { worktree: TicketWorktree; base: TreeBase; sidecar: Sidecar }>();
  setGitCeiling(orgWorktreesDir(root, options.globalDir));

  const enter = async (ticketId: string, at: string, base: TreeBase, sidecar: Omit<Sidecar, "linked">, reused: boolean, extra: readonly string[] = []) => {
    const prepared = await prepareTree(root, at, setup, run, options.signal, Object.keys(base.manifest.files));
    const full: Sidecar = { ...sidecar, linked: [...new Set([...extra, ...prepared.linked])] };
    // Last: a checkout without a sidecar is not one, and is made again.
    writeJsonDurable(sidecarPath(at), full);
    const worktree: TicketWorktree = {
      ticketId,
      branch: full.branch,
      path: at,
      ide: wrapIdeForWorktree(options.ide, stateFor(root, at, `org-${ticketId}`, full.branch)),
      baseCommit: base.hash,
      reused,
      warning: prepared.problem,
      linked: full.linked,
      source: "checkpoint",
    };
    live.set(ticketId, { worktree, base, sidecar: full });
    return worktree;
  };

  const entryFor = (worktree: TicketWorktree) => {
    const hit = live.get(worktree.ticketId);
    if (hit) {
      return hit;
    }
    const sidecar = readSidecar(worktree.path);
    const base = sidecar && store.load(sidecar.base);
    if (!sidecar || !base) {
      throw new Error(`no checkout for ${worktree.ticketId}`);
    }
    return { worktree, base, sidecar };
  };
  const changesOf = (e: { worktree: TicketWorktree; base: TreeBase; sidecar: Sidecar }) =>
    store.changes(e.base, e.worktree.path, { exclude: e.sidecar.linked, sparse: e.sidecar.sparse });

  const checkout = async (ticketId: string, at: string, branch: string, scope?: readonly string[], sparse?: string[]) => {
    fs.rmSync(sidecarPath(at), { force: true });
    removeTree(at, live.get(ticketId)?.sidecar.linked ?? []);
    const base = await freezeWorkspace(store, root);
    const cone = sparse ?? (scope && Object.keys(base.manifest.files).length > (options.sparseThreshold ?? WORKTREE_FILE_COUNT_WARN) ? sparsePathsForScope(scope) : undefined);
    // Named before the checkout, so a GC in between keeps it.
    liveBases.set(at, base.hash);
    try {
      await store.checkout(base, at, { folder: root, sparse: cone });
    } finally {
      liveBases.delete(at);
    }
    return { base, sidecar: { source: "checkpoint" as const, base: base.hash, branch, ...(cone ? { sparse: cone } : {}) } };
  };

  return {
    async open(ticket: Ticket) {
      const cached = live.get(ticket.id);
      if (cached) {
        return { ...cached.worktree, reused: true };
      }
      const at = ticketWorktreePath(root, ticket.id, options.globalDir);
      const sidecar = readSidecar(at);
      const base = sidecar && fs.existsSync(at) ? store.load(sidecar.base) : undefined;
      if (sidecar && base) {
        const { linked, ...rest } = sidecar;
        return enter(ticket.id, at, base, rest, true, linked);
      }
      const made = await checkout(ticket.id, at, ticketBranchName(ticket), ticket.scope);
      return enter(ticket.id, at, made.base, made.sidecar, false);
    },

    async capture(worktree) {
      const changes = await changesOf(entryFor(worktree));
      const patch = await treePatch(store, changes);
      const stat = parseUnifiedDiffstat(patch);
      const files = changes.map((c) => c.path);
      return { patch, files, diffstat: Object.fromEntries(files.map((f) => [f, stat[f] ?? { added: 0, removed: 0 }])), diffHash: diffHash(patch) };
    },

    async versions(worktree, paths) {
      const e = entryFor(worktree);
      const changed = new Map((await changesOf(e)).map((c) => [c.path, c]));
      const out = new Map<string, FileVersions>();
      for (const p of paths) {
        const before = e.base.manifest.files[p];
        const after = changed.has(p) ? changed.get(p)!.after : before;
        const b = before && !before.disk ? await store.read(before.sha) : undefined;
        const a = after && !after.disk ? (after.sha === before?.sha ? b : await store.read(after.sha)) : undefined;
        const bt = b && exactText(b);
        const at = a && exactText(a);
        const binary = (b !== undefined && bt === undefined) || (a !== undefined && at === undefined);
        const mode = after && Boolean(after.exec) !== Boolean(before?.exec) ? { exec: Boolean(after.exec) } : {};
        out.set(p, binary ? { base: binaryToken(before?.sha), result: binaryToken(after?.sha), resultBytes: a, binary, bytes: true, ...mode } : { base: bt, result: at, binary, bytes: true, ...mode });
      }
      return out;
    },

    async rebase(worktree, files) {
      const e = entryFor(worktree);
      const made = await checkout(worktree.ticketId, worktree.path, e.sidecar.branch, undefined, e.sidecar.sparse);
      // The base is on record before the change goes back on top of it.
      writeJsonDurable(sidecarPath(worktree.path), { ...made.sidecar, linked: [] });
      // A hash token stands for exact bytes: the change's own are in the store; the tree's are already checked out.
      const text = new Map([...files].filter(([, v]) => !v?.startsWith("\0sha256:")));
      writeText(worktree.path, text);
      for (const [rel, v] of files) {
        if (!text.has(rel)) {
          const bytes = await store.read(v!.slice("\0sha256:".length)).catch(() => undefined);
          if (bytes) {
            const abs = writablePath(worktree.path, rel);
            fs.mkdirSync(path.dirname(abs), { recursive: true });
            fs.writeFileSync(abs, bytes);
          }
        }
      }
      return enter(worktree.ticketId, worktree.path, made.base, made.sidecar, true);
    },

    async release(ticketId) {
      const at = live.get(ticketId)?.worktree.path ?? ticketWorktreePath(root, ticketId, options.globalDir);
      const linked = live.get(ticketId)?.sidecar.linked ?? readSidecar(at)?.linked ?? [];
      live.delete(ticketId);
      removeTree(at, linked);
    },

    async gc(org: OrgStore) {
      const finished = new Set((await org.list("ticket", { states: ["done", "cancelled"] })).rows.map((t) => t.id));
      const dir = orgWorktreesDir(root, options.globalDir);
      const names = fs.existsSync(dir) ? fs.readdirSync(dir) : [];
      const released: string[] = [];
      for (const name of names) {
        const id = /^kx-([1-9]\d{0,8})\.json$/.exec(name)?.[1];
        if (id && finished.has(`KX-${id}`) && isCheckpointTree(path.join(dir, `kx-${id}`))) {
          await this.release(`KX-${id}`);
          released.push(`KX-${id}`);
        }
      }
      for (const name of names) {
        const at = path.join(dir, name);
        if (/^ckqueue-[A-Za-z0-9_-]+$/.test(name) && !liveQueueTrees.has(at)) {
          removeTree(at, []);
        }
      }
      const keep = new Set(liveBases.values());
      for (const name of fs.existsSync(dir) ? fs.readdirSync(dir) : []) {
        const sidecar = name.endsWith(".json") && !name.endsWith(".stat.json") ? readSidecar(path.join(dir, name.slice(0, -".json".length))) : undefined;
        if (sidecar) {
          keep.add(sidecar.base);
        }
      }
      // The lanes of open and recent tickets, read inside the store's turn.
      await store.gc(keep, () => laneBlobs(store.dir)).catch(() => undefined);
      return released.sort();
    },
  };
}

let queueCounter = 0;

/** An integration tree: the user's folder as it is now, frozen and checked out. */
export async function openCheckpointQueueTree(options: CheckpointTreeOptions, label: string): Promise<QueueTree> {
  const root = localPathOrUriToPath(options.workspaceDir);
  const store = treeStoreFor(options);
  const run = options.run ?? nodeCommandRunner;
  const setup = options.setup ?? {};
  const dir = orgWorktreesDir(root, options.globalDir);
  const safe = label.replace(/[^a-zA-Z0-9_-]/g, "_").slice(0, 40);
  const at = path.join(dir, `ckqueue-${safe}-${Date.now().toString(36)}-${(++queueCounter).toString(36)}`);
  setGitCeiling(dir);
  // Live until disposed: GC must not take a tree that is being verified.
  liveQueueTrees.add(at);
  let linked: string[] = [];
  const dispose = async () => {
    removeTree(at, linked);
    liveQueueTrees.delete(at);
    liveBases.delete(at);
  };
  let problem: string | undefined;
  let base: TreeBase;
  try {
    base = await freezeWorkspace(store, root);
    liveBases.set(at, base.hash);
    await store.checkout(base, at, { folder: root });
    const prepared = await prepareTree(root, at, setup, run, options.signal, Object.keys(base.manifest.files));
    linked = prepared.linked;
    problem = prepared.problem;
  } catch (error) {
    await dispose();
    throw error;
  }
  const reinstall = async (paths: Iterable<string>) => {
    if (touchesManifest(paths)) {
      problem = setup.setup
        ? await runTreeSetup(at, setup, run, options.signal)
        : "This change edits a dependency manifest, and org.yaml has no `worktree.setup` command to install it in a fresh checkout.";
    }
  };
  return {
    target: {
      root: at,
      ide: wrapIdeForWorktree(options.ide, stateFor(root, at, `org-queue-${safe}`, "")),
      purpose: "integrated",
      get note() {
        return problem;
      },
    },
    async write(files, modes) {
      writeText(at, files, modes);
      await reinstall(files.keys());
    },
    async writeBytes(files) {
      for (const [rel, bytes] of files) {
        const abs = writablePath(at, rel);
        if (bytes === undefined) {
          fs.rmSync(abs, { force: true });
        } else {
          fs.mkdirSync(path.dirname(abs), { recursive: true });
          fs.writeFileSync(abs, bytes);
        }
      }
      await reinstall(files.keys());
    },
    async apply(_patch, files) {
      return { status: "error", files, message: "checkpoint trees take whole files, not patches" };
    },
    dispose,
  };
}
