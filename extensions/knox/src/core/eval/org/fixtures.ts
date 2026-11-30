/**
 * In-memory department ports for the scripted org eval (ORG-032).
 *
 * The user's tree and every ticket worktree are file maps behind a small
 * IDE, so the real stack runs on top: `runAgentLoop`, `callTool` with full
 * middleware, the seat policy layer, the org store (real sqlite in a temp
 * dir), workflow guards, and the stage code. Only git and shell are faked:
 * patches are whole-file unified diffs between two maps, and the verifier
 * is a predicate over files.
 */

import { createHash } from "node:crypto";

import type { IDE } from "../..";
import type { SoulOracle } from "../../context/soul/oracleVerdict";
import type { OrgLander, OrgVerifier, QueueTree, VerifyTarget } from "../../org/ports";
import type { SubagentMergeResult } from "../../tools/subagent/isolation";
import { localPathToUri } from "../../util/pathToUri";
import type { CapturedChange, TicketWorktree, TicketWorktreeManager } from "../../org/worktrees";
import { parseUnifiedDiffstat, ticketBranchName } from "../../org/worktrees";
import { filePatchSections } from "../../org/stages/common";
import type { OrgStore } from "../../org/store/orgStore";

export type Files = Map<string, string>;

export const EVAL_ORG_ROOT = "/tmp/knox-eval-org";
export const USER_ROOT = `${EVAL_ORG_ROOT}/user`;

/** A file-map IDE rooted at `root` (absolute path). */
export function createMemoryIde(root: string, files: Files, log?: string[]): IDE {
  const rootUri = localPathToUri(root);
  const rel = (uri: string): string | undefined => {
    const u = uri.startsWith("file://") ? uri : localPathToUri(uri);
    if (u === rootUri) {
      return "";
    }
    return u.startsWith(`${rootUri}/`) ? decodeURIComponent(u.slice(rootUri.length + 1)) : undefined;
  };
  const isDir = (r: string) => r === "" || [...files.keys()].some((k) => k.startsWith(`${r}/`));
  return {
    getWorkspaceDirs: async () => [rootUri],
    getGitRootPath: async () => rootUri,
    getIdeInfo: async () => ({ remoteName: "local" }),
    getCurrentFile: async () => undefined,
    openFile: async () => {},
    saveFile: async () => {},
    fileExists: async (uri: string) => {
      const r = rel(uri);
      return r !== undefined && (files.has(r) || isDir(r));
    },
    readFile: async (uri: string) => {
      const r = rel(uri);
      const text = r === undefined ? undefined : files.get(r);
      if (text === undefined) {
        throw new Error(`missing file: ${uri}`);
      }
      return text;
    },
    writeFile: async (uri: string, contents: string) => {
      const r = rel(uri);
      if (r === undefined || r === "") {
        throw new Error(`write outside ${root}: ${uri}`);
      }
      log?.push(`write ${root}/${r}`);
      files.set(r, contents);
    },
    removeFile: async (uri: string) => {
      const r = rel(uri);
      if (r !== undefined) {
        files.delete(r);
      }
    },
    listDir: async (dirUri: string): Promise<[string, number][]> => {
      const r = rel(dirUri) ?? "";
      const prefix = r ? `${r}/` : "";
      const kids = new Map<string, number>();
      for (const key of files.keys()) {
        if (!key.startsWith(prefix)) {
          continue;
        }
        const [name, ...more] = key.slice(prefix.length).split("/");
        kids.set(name, more.length ? 2 : 1);
      }
      return [...kids.entries()].sort();
    },
    getSearchResults: async (query: string) => {
      const hits: string[] = [];
      for (const [key, text] of files) {
        text.split("\n").forEach((l, i) => {
          if (l.includes(query)) {
            hits.push(`${key}:${i + 1}:${l}`);
          }
        });
      }
      return hits.join("\n") || "No matches found";
    },
    subprocess: async () => {
      throw new Error("eval: no subprocess");
    },
    getProblems: async () => [],
  } as unknown as IDE;
}

/** Whole-file unified diff from `before` to `after` (sorted paths). */
export function fullFilePatch(before: Files, after: Files): string {
  const paths = [...new Set([...before.keys(), ...after.keys()])].sort();
  const parts: string[] = [];
  for (const p of paths) {
    const a = before.get(p);
    const b = after.get(p);
    if (a === b) {
      continue;
    }
    const lines = (s: string | undefined) => (s === undefined || s === "" ? [] : s.replace(/\n$/, "").split("\n"));
    const al = lines(a);
    const bl = lines(b);
    parts.push(
      `diff --git a/${p} b/${p}`,
      a === undefined ? "new file mode 100644" : b === undefined ? "deleted file mode 100644" : "",
      `--- ${a === undefined ? "/dev/null" : `a/${p}`}`,
      `+++ ${b === undefined ? "/dev/null" : `b/${p}`}`,
      `@@ -1,${al.length} +1,${bl.length} @@`,
      ...al.map((l) => `-${l}`),
      ...bl.map((l) => `+${l}`),
    );
  }
  return parts.filter((l) => l !== "").join("\n") + (parts.length ? "\n" : "");
}

/** Apply a `fullFilePatch` to `files`; refuse if any old side differs. */
export function applyFullFilePatch(files: Files, patch: string): { ok: true; files: string[] } | { ok: false; message: string } {
  const sections = filePatchSections(patch);
  const plan: [string, string | undefined][] = [];
  for (const [p, body] of sections) {
    const lines = body.split("\n");
    const minus = lines.filter((l) => l.startsWith("-") && !l.startsWith("---")).map((l) => l.slice(1));
    const plus = lines.filter((l) => l.startsWith("+") && !l.startsWith("+++")).map((l) => l.slice(1));
    const isNew = lines.some((l) => l === "--- /dev/null");
    const isGone = lines.some((l) => l === "+++ /dev/null");
    const current = files.get(p);
    const expected = isNew ? undefined : minus.length ? `${minus.join("\n")}\n` : "";
    if ((current ?? undefined) !== expected && !(isNew && current === undefined)) {
      return { ok: false, message: `${p}: the tree changed since the patch was taken` };
    }
    plan.push([p, isGone ? undefined : plus.length ? `${plus.join("\n")}\n` : ""]);
  }
  for (const [p, text] of plan) {
    if (text === undefined) {
      files.delete(p);
    } else {
      files.set(p, text);
    }
  }
  return { ok: true, files: plan.map(([p]) => p) };
}

export interface MemoryWorktrees extends TicketWorktreeManager {
  trees: Map<string, { files: Files; base: Files }>;
  released: string[];
  /** Tickets whose worktree the merge queue re-baselined. */
  rebases: string[];
}

export function createMemoryWorktrees(user: Files, writes?: string[]): MemoryWorktrees {
  const trees = new Map<string, { files: Files; base: Files; worktree: TicketWorktree }>();
  const released: string[] = [];
  const rebases: string[] = [];
  const manager: MemoryWorktrees = {
    trees: trees as unknown as MemoryWorktrees["trees"],
    released,
    rebases,
    async open(ticket) {
      const hit = trees.get(ticket.id);
      if (hit) {
        return { ...hit.worktree, reused: true };
      }
      const files = new Map(user);
      const base = new Map(user);
      const root = `${EVAL_ORG_ROOT}/wt/${ticket.id.toLowerCase()}`;
      const worktree: TicketWorktree = {
        ticketId: ticket.id,
        branch: ticketBranchName(ticket),
        path: root,
        ide: createMemoryIde(root, files, writes),
        baseCommit: createHash("sha1").update(JSON.stringify([...base])).digest("hex"),
        reused: false,
      };
      trees.set(ticket.id, { files, base, worktree });
      return worktree;
    },
    async capture(worktree): Promise<CapturedChange> {
      const tree = trees.get(worktree.ticketId);
      if (!tree) {
        throw new Error(`no worktree for ${worktree.ticketId}`);
      }
      const patch = fullFilePatch(tree.base, tree.files);
      const diffstat = parseUnifiedDiffstat(patch);
      return {
        patch,
        files: Object.keys(diffstat),
        diffstat,
        diffHash: createHash("sha256").update(patch).digest("hex"),
      };
    },
    async versions(worktree, paths) {
      const tree = trees.get(worktree.ticketId);
      if (!tree) {
        throw new Error(`no worktree for ${worktree.ticketId}`);
      }
      return new Map(paths.map((p) => [p, { base: tree.base.get(p), result: tree.files.get(p), binary: false }]));
    },
    async rebase(worktree, overrides) {
      const tree = trees.get(worktree.ticketId);
      if (!tree) {
        throw new Error(`no worktree for ${worktree.ticketId}`);
      }
      rebases.push(worktree.ticketId);
      tree.base.clear();
      tree.files.clear();
      for (const [k, v] of user) {
        tree.base.set(k, v);
        tree.files.set(k, v);
      }
      for (const [k, v] of overrides) {
        if (v === undefined) {
          tree.files.delete(k);
        } else {
          tree.files.set(k, v);
        }
      }
      tree.worktree = {
        ...tree.worktree,
        baseCommit: createHash("sha1").update(JSON.stringify([...tree.base])).digest("hex"),
        reused: true,
      };
      return tree.worktree;
    },
    async release(ticketId) {
      if (trees.delete(ticketId)) {
        released.push(ticketId);
      }
    },
    async gc(store: OrgStore) {
      const done = new Set((await store.list("ticket", { states: ["done", "cancelled"] })).rows.map((t) => t.id));
      const out: string[] = [];
      for (const id of [...trees.keys()]) {
        if (done.has(id)) {
          await manager.release(id);
          out.push(id);
        }
      }
      return out;
    },
  };
  return manager;
}

export interface MemoryLander extends OrgLander {
  checkpoints: Map<string, Files>;
  restores: string[];
  /** Integration trees opened, and whether each was disposed. */
  queueTrees: { label: string; disposed: boolean }[];
}

function writeFiles(files: Files, changes: ReadonlyMap<string, string | undefined>): void {
  for (const [k, v] of changes) {
    if (v === undefined) {
      files.delete(k);
    } else {
      files.set(k, v);
    }
  }
}

export function createMemoryLander(user: Files, userIde: IDE, userRoot: string = USER_ROOT): MemoryLander {
  const checkpoints = new Map<string, Files>();
  const restores: string[] = [];
  const queueTrees: MemoryLander["queueTrees"] = [];
  return {
    checkpoints,
    restores,
    queueTrees,
    async read(rel) {
      return user.get(rel);
    },
    async write(changes) {
      writeFiles(user, changes);
      return { ok: true };
    },
    async queueTree(label): Promise<QueueTree> {
      const files: Files = new Map(user);
      const root = `${EVAL_ORG_ROOT}/queue/${queueTrees.length + 1}`;
      const entry = { label, disposed: false };
      queueTrees.push(entry);
      return {
        target: { root, ide: createMemoryIde(root, files), purpose: "integrated" },
        async write(changes) {
          writeFiles(files, changes);
        },
        async apply(patch, paths): Promise<SubagentMergeResult> {
          const r = applyFullFilePatch(files, patch);
          return r.ok ? { status: "applied", files: r.files } : { status: "conflict", files: paths, message: r.message };
        },
        async dispose() {
          entry.disposed = true;
        },
      };
    },
    async checkpoint() {
      const id = `cp-${checkpoints.size + 1}`;
      checkpoints.set(id, new Map(user));
      return { id };
    },
    async apply(patch, files): Promise<SubagentMergeResult> {
      const r = applyFullFilePatch(user, patch);
      return r.ok ? { status: "applied", files: r.files } : { status: "conflict", files, message: r.message };
    },
    async restore(id, files) {
      const snap = checkpoints.get(id);
      if (!snap) {
        return { ok: false, message: `no checkpoint ${id}` };
      }
      for (const { path: k } of files) {
        const v = snap.get(k);
        if (v === undefined) {
          user.delete(k);
        } else {
          user.set(k, v);
        }
      }
      restores.push(id);
      return { ok: true };
    },
    async target(): Promise<VerifyTarget> {
      return { root: userRoot, ide: userIde, purpose: "integrated" };
    },
  };
}

/** Verifier as a predicate over the tree's files (read through its IDE). */
export function createPredicateVerifier(
  command: string,
  pass: (read: (rel: string) => Promise<string | undefined>, target: VerifyTarget) => Promise<boolean> | boolean,
  runs?: { purpose: VerifyTarget["purpose"]; root: string; passed: boolean }[],
): OrgVerifier {
  return {
    async verify(target) {
      const read = async (rel: string) => {
        try {
          return await target.ide.readFile(localPathToUri(`${target.root}/${rel}`));
        } catch {
          return undefined;
        }
      };
      const passed = await pass(read, target);
      runs?.push({ purpose: target.purpose, root: target.root, passed });
      const oracle: SoulOracle = { kind: "test", passed, command };
      return { oracle, command, output: passed ? "1 passing" : "1 failing" };
    },
  };
}
