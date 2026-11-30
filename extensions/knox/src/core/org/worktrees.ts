/**
 * Per-ticket worktrees (ORG-021).
 *
 * One git worktree per ticket, on branch `knox/kx-<n>-<slug>`, at
 * `~/.knoxcoder/org/<projectId>/worktrees/kx-<n>` (contract I-9). It is
 * created once, seeded with the user's uncommitted state
 * (`seedWorktreeWithLocalChanges`, committed as a baseline inside the
 * worktree), and reused by every session on the ticket: engineer, reviewer,
 * QA, and the rework rounds in between. The change request is always the
 * worktree's uncommitted diff against that baseline, so its hash changes
 * exactly when the work changes.
 *
 * For large repos the checkout is sparse, limited to the literal directory
 * prefixes of the ticket scope (cone mode). GC removes worktrees of tickets
 * that are done or cancelled.
 *
 * `TicketWorktreeManager` is the port the pipeline uses; the scripted eval
 * supplies an in-memory one.
 */

import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import type { IDE } from "..";
import {
  captureWorktreePatch,
  seedWorktreeWithLocalChanges,
} from "../tools/subagent/isolation";
import {
  discardAgentWorktree,
  enterAgentWorktree,
  toFileUri,
  WORKTREE_FILE_COUNT_WARN,
  wrapIdeForWorktree,
  type AgentWorktreeState,
} from "../tools/worktree";
import { localPathOrUriToPath } from "../util/pathToUri";
import { ORG_DIR_NAME, orgGlobalRoot, orgProjectId, type OrgStore } from "./store/orgStore";
import { nodeCommandRunner, type CommandRunner } from "./ports";
import { prepareTree, unlinkTree, type TreeSetupConfig } from "./treeSetup";
import type { Ticket } from "./types";

export interface TicketWorktree {
  ticketId: string;
  branch: string;
  /** Absolute checkout path. */
  path: string;
  /** IDE whose file and subprocess calls land in the worktree. */
  ide: IDE;
  /** Commit the change request diff is taken against (the seed baseline). */
  baseCommit: string;
  reused: boolean;
  warning?: string;
  /** Paths that are links into the user's tree (ORG-151); never part of the change. */
  linked?: readonly string[];
  /** ORG-190: what the checkout is made from. Absent = git. */
  source?: "git" | "checkpoint";
}

export interface CapturedChange {
  patch: string;
  files: string[];
  diffstat: Record<string, { added: number; removed: number }>;
  /** sha-256 of the patch text; empty patch hashes too (callers check `files`). */
  diffHash: string;
}

/** One file of a change: its baseline and its current worktree text (undefined = absent). */
export interface FileVersions {
  base?: string;
  result?: string;
  /** NUL byte on either side: never merged as text. */
  binary: boolean;
  /**
   * ORG-189: `base` and `result` are exact. For a binary file they are hash
   * tokens, and `resultBytes` (undefined = deleted) is what lands.
   */
  bytes?: true;
  resultBytes?: Buffer;
  /** The change sets (or clears) the executable bit. */
  exec?: boolean;
}

export interface TicketWorktreeManager {
  /** Create, or reuse, the ticket's worktree. */
  open(ticket: Ticket): Promise<TicketWorktree>;
  /** The worktree's current change against its baseline. */
  capture(worktree: TicketWorktree): Promise<CapturedChange>;
  /** Baseline and current text of `paths` in the worktree (merge queue rebase, ORG-061). */
  versions(worktree: TicketWorktree, paths: readonly string[]): Promise<Map<string, FileVersions>>;
  /**
   * Re-baseline the worktree on the user's tree as it is now, then write
   * `files` on top as the uncommitted change. The merge queue uses it after
   * a conflict or a red integration, so the author works against what landed.
   */
  rebase(worktree: TicketWorktree, files: ReadonlyMap<string, string | undefined>): Promise<TicketWorktree>;
  /** Remove the ticket's worktree and branch. Idempotent. */
  release(ticketId: string): Promise<void>;
  /** Release worktrees of done / cancelled tickets. Returns released ids. */
  gc(store: OrgStore): Promise<string[]>;
}

export function diffHash(patch: string): string {
  return createHash("sha256").update(patch).digest("hex");
}

/** `+n -m` per file from a unified git diff. Binary files count 0 / 0. */
export function parseUnifiedDiffstat(patch: string): Record<string, { added: number; removed: number }> {
  const out: Record<string, { added: number; removed: number }> = {};
  let current: string | undefined;
  let inHunk = false;
  for (const line of patch.split("\n")) {
    const header = /^diff --git a\/(.+?) b\/(.+)$/.exec(line);
    if (header) {
      current = header[2];
      out[current] = out[current] ?? { added: 0, removed: 0 };
      inHunk = false;
      continue;
    }
    if (!current) {
      continue;
    }
    if (line.startsWith("@@")) {
      inHunk = true;
      continue;
    }
    if (!inHunk) {
      continue;
    }
    if (line.startsWith("+") && !line.startsWith("+++")) {
      out[current].added++;
    } else if (line.startsWith("-") && !line.startsWith("---")) {
      out[current].removed++;
    }
  }
  return out;
}

export function ticketSlug(title: string): string {
  const slug = title
    .toLowerCase()
    .normalize("NFKD")
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 32)
    .replace(/-+$/, "");
  return slug || "ticket";
}

function ticketNumber(ticketId: string): string {
  const match = /^KX-([1-9]\d{0,8})$/.exec(ticketId);
  if (!match) {
    throw new Error(`not a ticket id: ${ticketId}`);
  }
  return match[1];
}

/** `knox/kx-12-add-verbose-flag`. */
export function ticketBranchName(ticket: Pick<Ticket, "id" | "title">): string {
  return `knox/kx-${ticketNumber(ticket.id)}-${ticketSlug(ticket.title)}`;
}

export function orgWorktreesDir(workspaceDir: string, globalDir = orgGlobalRoot()): string {
  return path.join(globalDir, ORG_DIR_NAME, orgProjectId(workspaceDir), "worktrees");
}

export function ticketWorktreePath(workspaceDir: string, ticketId: string, globalDir?: string): string {
  return path.join(orgWorktreesDir(workspaceDir, globalDir), `kx-${ticketNumber(ticketId)}`);
}

/**
 * Cone-mode directories for a scope: the literal leading directories of each
 * glob. Undefined when any glob has no literal directory (`**`, `*.ts`),
 * since a sparse checkout would then hide files the ticket may touch.
 */
export function sparsePathsForScope(scope: readonly string[]): string[] | undefined {
  const dirs = new Set<string>();
  for (const glob of scope) {
    const segments = glob.split("/");
    const literal: string[] = [];
    for (const segment of segments.slice(0, -1)) {
      if (/[*?[\]{}]/.test(segment)) {
        break;
      }
      literal.push(segment);
    }
    // A plain file path keeps its directory; a glob keeps its literal prefix.
    if (!literal.length) {
      return undefined;
    }
    dirs.add(literal.join("/"));
  }
  if (!dirs.size) {
    return undefined;
  }
  // Drop directories already covered by a parent.
  const sorted = [...dirs].sort();
  return sorted.filter((d) => !sorted.some((p) => p !== d && d.startsWith(`${p}/`)));
}

export function isBinaryText(text: string | undefined): boolean {
  return text !== undefined && text.includes("\0");
}

/** `git show <commit>:<path>` read as text, no shell, 64 MiB cap. Undefined = not in that commit. */
function gitShow(cwd: string, commit: string, rel: string): Promise<string | undefined> {
  if (!/^[0-9a-f]{7,64}$/.test(commit) || rel.startsWith("-")) {
    return Promise.resolve(undefined);
  }
  return new Promise((resolve) => {
    execFile("git", ["show", `${commit}:${rel}`], { cwd, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 }, (error, stdout) => {
      resolve(error ? undefined : stdout);
    });
  });
}

async function git(ide: IDE, cwd: string, args: string[]): Promise<{ ok: boolean; stdout: string; stderr: string }> {
  try {
    const [stdout, stderr] = await ide.subprocess(`git ${args.join(" ")}`, cwd);
    return { ok: true, stdout: stdout ?? "", stderr: stderr ?? "" };
  } catch (error) {
    return { ok: false, stdout: "", stderr: typeof error === "string" ? error : (error as Error).message };
  }
}

export interface GitTicketWorktreeOptions {
  /** The user's IDE (workspace root = first workspace dir). */
  ide: IDE;
  /** Workspace root path; keys the org dir. */
  workspaceDir: string;
  globalDir?: string;
  /** Tracked-file count above which checkouts go sparse. */
  sparseThreshold?: number;
  /** ORG-151: how a checkout is made runnable. */
  setup?: TreeSetupConfig;
  run?: CommandRunner;
  signal?: AbortSignal;
}

/**
 * What a checkout needs to outlive this process: the commit its change is
 * taken against (HEAD moves when an engineer commits, ORG-154) and its links.
 * A sidecar next to the checkout, so no seat can write it.
 */
interface WorktreeSidecar {
  base: string;
  linked: string[];
}

const sidecarPath = (worktreePath: string) => `${worktreePath}.json`;

function readSidecar(worktreePath: string): WorktreeSidecar | undefined {
  try {
    const v = JSON.parse(fs.readFileSync(sidecarPath(worktreePath), "utf8")) as Partial<WorktreeSidecar>;
    return typeof v.base === "string" && /^[0-9a-f]{7,64}$/.test(v.base)
      ? { base: v.base, linked: Array.isArray(v.linked) ? v.linked.filter((l): l is string => typeof l === "string" && !path.isAbsolute(l) && !l.split(/[\\/]/).includes("..")) : [] }
      : undefined;
  } catch {
    return undefined;
  }
}

function writeSidecar(worktreePath: string, sidecar: WorktreeSidecar): void {
  fs.writeFileSync(sidecarPath(worktreePath), JSON.stringify(sidecar), { mode: 0o600 });
}

/** Queue trees open in this process (ORG-156). One process drives an org at a time (`runLease.ts`). */
export const liveQueueTrees = new Set<string>();

/** Remove integration trees (and their branches) a crash left behind. Returns their names. */
export async function gcQueueTrees(ide: IDE, workspaceRoot: string, globalDir?: string): Promise<string[]> {
  const dir = orgWorktreesDir(workspaceRoot, globalDir);
  let names: string[] = [];
  try {
    names = fs.readdirSync(dir).filter((n) => /^queue-[A-Za-z0-9_-]+$/.test(n) && !liveQueueTrees.has(path.join(dir, n)));
  } catch {
    return [];
  }
  for (const name of names) {
    const at = path.join(dir, name);
    await git(ide, workspaceRoot, ["worktree", "remove", "--force", `"${at.replace(/(["\\$`])/g, "\\$1")}"`]);
    fs.rmSync(at, { recursive: true, force: true });
    await git(ide, workspaceRoot, ["worktree", "prune"]);
    const branch = await git(ide, workspaceRoot, ["rev-parse", "--verify", "-q", `refs/heads/knox/${name}`]);
    if (branch.ok) {
      await git(ide, workspaceRoot, ["branch", "-D", `knox/${name}`]);
    }
  }
  return names.sort();
}

/** Git-backed manager over `tools/worktree.ts` and `subagent/isolation.ts`. */
export function createGitTicketWorktreeManager(options: GitTicketWorktreeOptions): TicketWorktreeManager {
  const live = new Map<string, { state: AgentWorktreeState; worktree: TicketWorktree }>();
  const threshold = options.sparseThreshold ?? WORKTREE_FILE_COUNT_WARN;
  const workspaceRoot = localPathOrUriToPath(options.workspaceDir);

  const stateFor = (ticket: Pick<Ticket, "id" | "title">, worktreePath: string): AgentWorktreeState => ({
    enabled: true,
    sessionId: `org-${ticket.id}`,
    workspaceUri: toFileUri(workspaceRoot),
    worktreePath,
    worktreeUri: toFileUri(worktreePath),
    branch: ticketBranchName(ticket),
    createdAt: Date.now(),
  });

  const run = options.run ?? nodeCommandRunner;
  const setup = options.setup ?? {};

  /** Links and setup command; the sidecar is written before anyone works in the checkout. */
  const prepare = async (worktreePath: string, base: string) => {
    const prepared = await prepareTree(workspaceRoot, worktreePath, setup, run, options.signal);
    writeSidecar(worktreePath, { base, linked: prepared.linked });
    return prepared;
  };

  const wrap = (state: AgentWorktreeState, ticketId: string, baseCommit: string, reused: boolean, warning?: string, linked: readonly string[] = []) => {
    const worktree: TicketWorktree = {
      ticketId,
      branch: state.branch,
      path: state.worktreePath,
      ide: wrapIdeForWorktree(options.ide, state),
      baseCommit,
      reused,
      warning,
      linked,
    };
    live.set(ticketId, { state, worktree });
    return worktree;
  };

  return {
    async open(ticket) {
      const cached = live.get(ticket.id);
      if (cached) {
        return { ...cached.worktree, reused: true };
      }
      const worktreePath = ticketWorktreePath(workspaceRoot, ticket.id, options.globalDir);
      const branch = ticketBranchName(ticket);
      // Reuse a checkout left by an earlier window or restart.
      if (fs.existsSync(path.join(worktreePath, ".git"))) {
        const sidecar = readSidecar(worktreePath);
        if (sidecar && (await git(options.ide, worktreePath, ["cat-file", "-e", sidecar.base])).ok) {
          const branchNow = await git(options.ide, worktreePath, ["rev-parse", "--abbrev-ref", "HEAD"]);
          const prepared = await prepare(worktreePath, sidecar.base);
          const linked = [...new Set([...sidecar.linked, ...prepared.linked])];
          const state = stateFor(ticket, worktreePath);
          const named = branchNow.ok && branchNow.stdout.trim().startsWith(`knox/kx-${ticketNumber(ticket.id)}-`) ? branchNow.stdout.trim() : branch;
          return wrap({ ...state, branch: named }, ticket.id, sidecar.base, true, prepared.problem, linked);
        }
        const head = await git(options.ide, worktreePath, ["rev-parse", "--abbrev-ref", "HEAD"]);
        const base = await git(options.ide, worktreePath, ["rev-parse", "HEAD"]);
        if (head.ok && head.stdout.trim() === branch && base.ok) {
          return wrap(stateFor(ticket, worktreePath), ticket.id, base.stdout.trim(), true);
        }
      }
      let sparsePaths: string[] | undefined;
      const counted = await git(options.ide, workspaceRoot, ["ls-files"]);
      if (counted.ok && counted.stdout.split("\n").filter(Boolean).length > threshold) {
        sparsePaths = sparsePathsForScope(ticket.scope);
      }
      const state = await enterAgentWorktree(options.ide, `org-${ticket.id}`, null, {
        worktreePath,
        branch,
        sparsePaths,
        root: workspaceRoot,
      });
      const seed = await seedWorktreeWithLocalChanges(options.ide, state, `org-${ticket.id}`);
      if (seed.warning) {
        // Working from HEAD as if the user had no edits would produce a change against the wrong tree.
        await discardAgentWorktree(options.ide, state).catch(() => undefined);
        throw new Error(`ticket ${ticket.id}: ${seed.warning}`);
      }
      const base = await git(options.ide, worktreePath, ["rev-parse", "HEAD"]);
      if (!base.ok || !/^[0-9a-f]{7,64}$/.test(base.stdout.trim())) {
        await discardAgentWorktree(options.ide, state).catch(() => undefined);
        throw new Error(`ticket ${ticket.id}: worktree has no base commit (${base.stderr.trim()})`);
      }
      const prepared = await prepare(worktreePath, base.stdout.trim());
      const warning = [state.warning, prepared.problem].filter(Boolean).join("\n") || undefined;
      return wrap(state, ticket.id, base.stdout.trim(), false, warning, prepared.linked);
    },

    async capture(worktree) {
      const entry = live.get(worktree.ticketId);
      const state = entry?.state ?? stateFor({ id: worktree.ticketId, title: worktree.branch }, worktree.path);
      const { patch, files } = await captureWorktreePatch(
        options.ide,
        { ...state, branch: worktree.branch },
        { base: worktree.baseCommit, exclude: worktree.linked ?? entry?.worktree.linked },
      );
      return { patch, files, diffstat: parseUnifiedDiffstat(patch), diffHash: diffHash(patch) };
    },

    async versions(worktree, paths) {
      const out = new Map<string, FileVersions>();
      for (const rel of paths) {
        const base = await gitShow(worktree.path, worktree.baseCommit, rel);
        let result: string | undefined;
        try {
          result = fs.readFileSync(path.join(worktree.path, rel), "utf8");
        } catch {
          result = undefined;
        }
        out.set(rel, { base, result, binary: isBinaryText(base) || isBinaryText(result) });
      }
      return out;
    },

    async rebase(worktree, files) {
      const entry = live.get(worktree.ticketId);
      const state = entry?.state ?? stateFor({ id: worktree.ticketId, title: worktree.branch }, worktree.path);
      const head = await git(options.ide, workspaceRoot, ["rev-parse", "HEAD"]);
      if (!head.ok || !/^[0-9a-f]{7,64}$/.test(head.stdout.trim())) {
        throw new Error(`cannot rebase ${worktree.ticketId}: the workspace has no HEAD`);
      }
      unlinkTree(worktree.path, worktree.linked ?? entry?.worktree.linked ?? []);
      // The old base is wrong from here on; a crash now reopens at HEAD, never at a stale base.
      fs.rmSync(sidecarPath(worktree.path), { force: true });
      const reset = await git(options.ide, worktree.path, ["reset", "--hard", "-q", head.stdout.trim()]);
      const clean = await git(options.ide, worktree.path, ["clean", "-fdq"]);
      if (!reset.ok || !clean.ok) {
        throw new Error(`cannot rebase ${worktree.ticketId}: ${(reset.stderr || clean.stderr).trim()}`);
      }
      const seed = await seedWorktreeWithLocalChanges(options.ide, { ...state, branch: worktree.branch }, `org-${worktree.ticketId}`);
      if (seed.warning) {
        throw new Error(`cannot rebase ${worktree.ticketId}: ${seed.warning}`);
      }
      const base = await git(options.ide, worktree.path, ["rev-parse", "HEAD"]);
      if (!base.ok) {
        throw new Error(`cannot rebase ${worktree.ticketId}: ${base.stderr.trim()}`);
      }
      // The base is recorded before the change is put back on top of it.
      writeSidecar(worktree.path, { base: base.stdout.trim(), linked: [] });
      for (const [rel, text] of files) {
        const abs = path.join(worktree.path, rel);
        if (text === undefined) {
          fs.rmSync(abs, { force: true });
        } else {
          fs.mkdirSync(path.dirname(abs), { recursive: true });
          fs.writeFileSync(abs, text);
        }
      }
      const prepared = await prepare(worktree.path, base.stdout.trim());
      return wrap({ ...state, branch: worktree.branch }, worktree.ticketId, base.stdout.trim(), true, prepared.problem, prepared.linked);
    },

    async release(ticketId) {
      const entry = live.get(ticketId);
      live.delete(ticketId);
      const at = entry?.worktree.path ?? ticketWorktreePath(workspaceRoot, ticketId, options.globalDir);
      unlinkTree(at, entry?.worktree.linked ?? readSidecar(at)?.linked ?? []);
      fs.rmSync(sidecarPath(at), { force: true });
      if (entry) {
        await discardAgentWorktree(options.ide, entry.state).catch(() => undefined);
        return;
      }
      const worktreePath = ticketWorktreePath(workspaceRoot, ticketId, options.globalDir);
      if (!fs.existsSync(worktreePath)) {
        return;
      }
      const head = await git(options.ide, worktreePath, ["rev-parse", "--abbrev-ref", "HEAD"]);
      const branch = head.ok ? head.stdout.trim() : "";
      const state = {
        ...stateFor({ id: ticketId, title: "" }, worktreePath),
        // Only delete a branch that is ours.
        branch: branch.startsWith(`knox/kx-${ticketNumber(ticketId)}-`) ? branch : "",
      };
      if (state.branch) {
        await discardAgentWorktree(options.ide, state).catch(() => undefined);
      } else {
        await git(options.ide, workspaceRoot, ["worktree", "remove", "--force", worktreePath]);
        fs.rmSync(worktreePath, { recursive: true, force: true });
        await git(options.ide, workspaceRoot, ["worktree", "prune"]);
      }
    },

    async gc(store) {
      const { rows } = await store.list("ticket", { states: ["done", "cancelled"] });
      const finished = new Set(rows.map((t) => t.id));
      const dir = orgWorktreesDir(workspaceRoot, options.globalDir);
      let onDisk: string[] = [];
      try {
        onDisk = fs
          .readdirSync(dir)
          .map((name) => /^kx-([1-9]\d{0,8})$/.exec(name))
          .filter((m): m is RegExpExecArray => m !== null)
          .map((m) => `KX-${m[1]}`);
      } catch {
        onDisk = [];
      }
      const released: string[] = [];
      for (const id of new Set([...onDisk, ...live.keys()])) {
        if (finished.has(id)) {
          await this.release(id);
          released.push(id);
        }
      }
      await gcQueueTrees(options.ide, workspaceRoot, options.globalDir);
      return released.sort();
    },
  };
}
