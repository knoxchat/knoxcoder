/**
 * Department ports: the side effects the pipeline needs, behind interfaces
 * so the scripted eval can supply in-memory versions (ORG-032) and the host
 * the real ones.
 *
 *  - `OrgVerifier` runs the verify / test command on a tree and returns a
 *    `SoulOracle`. No command, or a command the policy refuses, is "not
 *    verified" (undefined), never a pass (contract I-2).
 *  - `OrgLander` is the user's working tree: checkpoint, apply, restore.
 *
 * The command a verifier runs is chosen by code (org config or detection),
 * never by a model, and still goes through `evaluateToolPolicy` so the
 * command guard applies (I-4).
 */

import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import type { IDE } from "..";
import { oracleKindForCommand, type SoulOracle } from "../context/soul/oracleVerdict";
import { BuiltInToolNames } from "../tools/builtIn";
import { mergePatchIntoWorkspace, seedWorktreeWithLocalChanges, type SubagentMergeResult } from "../tools/subagent/isolation";
import { killProcessTree } from "../tools/shellJobs";
import { evaluateToolPolicy } from "../tools/toolPolicy";
import {
  discardAgentWorktree,
  enterAgentWorktree,
  toFileUri,
  wrapIdeForWorktree,
  type AgentWorktreeState,
} from "../tools/worktree";
import { renameRetry } from "../util/renameRetry";
import { openCheckpointQueueTree } from "./checkpointTrees";
import { prepareTree, runTreeSetup, touchesManifest, unlinkTree, type TreeSetupConfig } from "./treeSetup";
import { liveQueueTrees, orgWorktreesDir } from "./worktrees";

export interface VerifyTarget {
  /** Absolute tree root (worktree, queue worktree, or the user's workspace). */
  root: string;
  ide: IDE;
  /** What is being verified, for logs and the oracle kind. */
  purpose: "worktree" | "tests" | "integrated";
  /** Why this checkout may not be runnable (ORG-151); said with the verify output. */
  readonly note?: string;
}

export interface VerifyResult {
  /** Undefined = not verified (no command, refused, or could not run). */
  oracle?: SoulOracle;
  /** Tail of the command output, for the next seat's context. */
  output: string;
  command?: string;
}

export interface OrgVerifier {
  verify(target: VerifyTarget): Promise<VerifyResult>;
}

/** ORG-190: what ticket and queue trees are made from. */
export type TreeKind = "git" | "checkpoint";

/** Whole-file contents keyed by workspace-relative path; undefined = delete. */
export type FileContents = ReadonlyMap<string, string | undefined>;

/**
 * A throwaway copy of the user's tree (the merge queue's integration tree,
 * ORG-061). The change is put on it and verified there, so a red
 * integration never touches the user's files.
 */
export interface QueueTree {
  target: VerifyTarget;
  /** `modes`: executable bits to set or clear. */
  write(files: FileContents, modes?: ReadonlyMap<string, boolean>): Promise<void>;
  /** ORG-189: checkpoint trees take bytes; git trees take the patch (`apply`). */
  writeBytes?(files: FileBytes): Promise<void>;
  apply(patch: string, files: string[]): Promise<SubagentMergeResult>;
  dispose(): Promise<void>;
}

export interface LandingCheckpointRequest {
  /** Every path the write touches; a path the checkpoint cannot cover is a `problem`. */
  paths: readonly string[];
  tags?: readonly string[];
}

/** `problem` says why there is none; then nothing may be written. */
export type LandingCheckpoint = { id: string; problem?: undefined } | { id?: undefined; problem: string };

/** One path of a write: text before and after (undefined = absent). Binary content is not in text. */
export interface WrittenFile {
  path: string;
  before?: string;
  after?: string;
  binary?: boolean;
}

/** Whole files as bytes (undefined = delete), for what text cannot carry. */
export type FileBytes = ReadonlyMap<string, Uint8Array | undefined>;

export interface OrgLander {
  /** Non-auto workspace checkpoint (the host pins the brain on it) that can undo a write to `paths`. */
  checkpoint(description: string, options: LandingCheckpointRequest): Promise<LandingCheckpoint>;
  /** Apply a patch to the user's tree atomically (all files or none). */
  apply(patch: string, files: string[], label: string): Promise<SubagentMergeResult>;
  /** Current text of a workspace-relative path on the user's tree; undefined = absent. */
  read(rel: string): Promise<string | undefined>;
  /** Write whole files to the user's tree. The caller holds a checkpoint and restores on failure. */
  write(files: FileContents): Promise<{ ok: boolean; message?: string }>;
  /** ORG-189: sha-256 of a file's bytes; undefined = absent. */
  hash?(rel: string): Promise<string | undefined>;
  writeBytes?(files: FileBytes): Promise<{ ok: boolean; message?: string }>;
  /** Set or clear the executable bit. */
  setModes?(modes: ReadonlyMap<string, boolean>): Promise<{ ok: boolean; message?: string }>;
  /** A fresh integration tree = the user's tree as it is now. */
  queueTree(label: string): Promise<QueueTree>;
  /**
   * Undo a write that failed half way: only `files`, and only where the tree
   * holds what this write put there. Anything else is left and reported.
   */
  restore(checkpointId: string, files: readonly WrittenFile[]): Promise<{ ok: boolean; message?: string }>;
  /** The user's tree, for the integrated re-verify. */
  target(): Promise<VerifyTarget>;
}

const OUTPUT_TAIL = 8_000;

function tail(text: string): string {
  return text.length <= OUTPUT_TAIL ? text : `…${text.slice(-OUTPUT_TAIL)}`;
}

/** First match: package.json `test` → npm test, Cargo.toml → cargo test, go.mod, Makefile `test:`. */
export function detectVerifyCommand(root: string): string | undefined {
  const has = (f: string) => fs.existsSync(path.join(root, f));
  try {
    if (has("package.json")) {
      const pkg = JSON.parse(fs.readFileSync(path.join(root, "package.json"), "utf8")) as {
        scripts?: Record<string, string>;
      };
      if (pkg.scripts?.test && !/no test specified/.test(pkg.scripts.test)) {
        return "npm test --silent";
      }
    }
  } catch {
    // unreadable package.json: fall through
  }
  if (has("Cargo.toml")) {
    return "cargo test --quiet";
  }
  if (has("go.mod")) {
    return "go test ./...";
  }
  try {
    if (has("Makefile") && /^test:/m.test(fs.readFileSync(path.join(root, "Makefile"), "utf8"))) {
      return "make test";
    }
  } catch {
    // ignore
  }
  return undefined;
}

export interface CommandRunResult {
  /** Null = the command did not run to an answer (`reason` says why). */
  exitCode: number | null;
  output: string;
  reason?: string;
}

export type CommandRunner = (command: string, cwd: string, timeoutMs: number, signal?: AbortSignal) => Promise<CommandRunResult>;

/** Output kept while a command runs; older text is dropped, never a reason to fail it. */
const RUN_OUTPUT_KEEP = 256 * 1024;

/** Runs in its own process group, so a timeout or Kill also stops what it started. */
export const nodeCommandRunner: CommandRunner = (command, cwd, timeoutMs, signal) =>
  new Promise((resolve) => {
    if (signal?.aborted) {
      resolve({ exitCode: null, output: "", reason: "stopped" });
      return;
    }
    let output = "";
    let reason: string | undefined;
    let settled = false;
    const child = spawn(command, { cwd, shell: true, env: process.env, windowsHide: true, detached: process.platform !== "win32", stdio: ["ignore", "pipe", "pipe"] });
    const stop = (why: string) => {
      reason ??= why;
      killProcessTree(child, "SIGKILL");
      // A grandchild that left the group may hold the pipes open; do not wait on it.
      setTimeout(() => finish({ exitCode: null, output, reason }), 2_000).unref?.();
    };
    const onAbort = () => stop("stopped");
    const timer = setTimeout(() => stop(`timed out after ${Math.round(timeoutMs / 1000)} s`), timeoutMs);
    function finish(result: CommandRunResult) {
      if (settled) {
        return;
      }
      settled = true;
      clearTimeout(timer);
      signal?.removeEventListener("abort", onAbort);
      resolve(result);
    }
    signal?.addEventListener("abort", onAbort, { once: true });
    const keep = (chunk: string) => {
      output += chunk;
      if (output.length > RUN_OUTPUT_KEEP * 2) {
        output = output.slice(-RUN_OUTPUT_KEEP);
      }
    };
    child.stdout.setEncoding("utf8").on("data", keep);
    child.stderr.setEncoding("utf8").on("data", keep);
    child.on("error", (error) => finish({ exitCode: null, output, reason: error.message }));
    child.on("close", (code, sig) => {
      if (reason !== undefined) {
        finish({ exitCode: null, output, reason });
      } else if (code === null && sig !== null && sig !== "SIGKILL" && sig !== "SIGTERM") {
        finish({ exitCode: 1, output: `${output}\ncrashed (${sig})` }); // SIGSEGV, SIGABRT: the tests crashed, that is red
      } else {
        finish({ exitCode: code, output, ...(code === null ? { reason: `killed (${sig})` } : {}) });
      }
    });
  });

/**
 * Exit codes that mean "never ran": not executable, not found (POSIX), not
 * found (cmd.exe), and killed from outside (137 / 143, as a shell reports them).
 */
const DID_NOT_RUN: ReadonlyMap<number, string> = new Map([
  [126, "the command is not executable"],
  [127, "a command was not found"],
  [9009, "a command was not found"],
  [137, "the command was killed (out of memory?)"],
  [143, "the command was terminated"],
]);

/**
 * Why a command never ran, or undefined when its exit code is an answer.
 * `cmd /c` exits 1 for a command that does not exist, the same as a failing
 * one, so on Windows its message decides. It must be the end of the output
 * (npm may add its own lines): a test that merely prints it is still red.
 */
export function whyDidNotRun(exitCode: number, output: string, platform: NodeJS.Platform = process.platform): string | undefined {
  if (platform === "win32" && exitCode === 1) {
    const last = output.split(/\r?\n/).filter((l) => l.trim() && !/^npm (ERR!|error)/i.test(l)).slice(-2).join("\n");
    if (/ is not recognized as an internal or external command,\noperable program or batch file\.\s*$/.test(last)) {
      return DID_NOT_RUN.get(9009);
    }
  }
  return DID_NOT_RUN.get(exitCode);
}

export interface CommandVerifierOptions {
  /** Fixed command (org config). Default: `detectVerifyCommand(root)`. */
  command?: string;
  /** Command for QA test runs. Default: same as `command`. */
  testCommand?: string;
  timeoutMs?: number;
  run?: CommandRunner;
  /** The run's abort signal: Kill stops a running verify (ORG-155). */
  signal?: AbortSignal;
}

/**
 * Runs a shell command in the target root. Exit 0 = pass, any other exit =
 * red. A command that could not run (missing, timed out, killed) is "not
 * verified", never red and never a pass (contract I-2). Throws when the run
 * was stopped: a killed verify is no verdict on anyone's change.
 */
export function createCommandVerifier(options: CommandVerifierOptions = {}): OrgVerifier {
  const run = options.run ?? nodeCommandRunner;
  const timeoutMs = options.timeoutMs ?? 15 * 60_000;
  return {
    async verify(target) {
      const command =
        (target.purpose === "tests" ? options.testCommand : undefined) ??
        options.command ??
        detectVerifyCommand(target.root);
      if (!command) {
        return { output: "No verify command configured or detected; the tree is not verified." };
      }
      const policy = evaluateToolPolicy({
        toolName: BuiltInToolNames.RunTerminalCommand,
        args: { command, cwd: target.root },
        workspaceDirs: [target.root],
      });
      if (policy.action === "deny") {
        return { command, output: `Verify command refused by policy: ${policy.reason}` };
      }
      if (options.signal?.aborted) {
        throw new Error("the department run was stopped");
      }
      const { exitCode, output, reason } = await run(command, target.root, timeoutMs, options.signal);
      if (options.signal?.aborted) {
        throw new Error("the department run was stopped");
      }
      const note = target.note ? `\n\nAbout this checkout (from code): ${target.note}` : "";
      const unran = exitCode === null ? (reason ?? "it did not finish") : whyDidNotRun(exitCode, output);
      if (unran) {
        return { command, output: tail(`Not verified: ${unran}.\n${output}`) + note };
      }
      return {
        command,
        output: tail(output) + (exitCode === 0 ? "" : note),
        oracle: { kind: oracleKindForCommand(command), passed: exitCode === 0, command },
      };
    },
  };
}

/** The tree holds what this write put there, whole or cut short (a full disk). */
function isOwnWrite(now: string | undefined, f: WrittenFile): boolean {
  if (now === f.before) {
    return false;
  }
  return now === f.after || (now !== undefined && f.after !== undefined && f.after.startsWith(now));
}

/** The user's IDE as the landing target: checkpoint API + `mergePatchIntoWorkspace`. */
export function createIdeLander(ide: IDE, workspaceRoot: string, options: { globalDir?: string; setup?: TreeSetupConfig; run?: CommandRunner; signal?: AbortSignal; trees?: TreeKind } = {}): OrgLander {
  const state: AgentWorktreeState = {
    enabled: true,
    sessionId: "org-land",
    workspaceUri: toFileUri(workspaceRoot),
    worktreePath: workspaceRoot,
    worktreeUri: toFileUri(workspaceRoot),
    branch: "",
    createdAt: Date.now(),
  };
  return {
    async checkpoint(description, { paths, tags }) {
      if (typeof ide.createLandingCheckpoint !== "function") {
        return { problem: "this editor cannot take landing checkpoints" };
      }
      try {
        const r = await ide.createLandingCheckpoint({ root: workspaceRoot, description, paths: [...new Set(paths)], tags: ["org", ...(tags ?? [])] });
        return r.id ? { id: r.id } : { problem: r.problem ?? "could not take a workspace checkpoint" };
      } catch (error) {
        return { problem: `could not take a workspace checkpoint (${error instanceof Error ? error.message : String(error)})` };
      }
    },
    apply(patch, files, label) {
      return mergePatchIntoWorkspace(ide, state, patch, files, label);
    },
    async read(rel) {
      try {
        return await ide.readFile(toFileUri(path.join(workspaceRoot, rel)));
      } catch {
        return undefined;
      }
    },
    async write(files) {
      try {
        for (const [rel, text] of files) {
          const uri = toFileUri(path.join(workspaceRoot, rel));
          if (text === undefined) {
            if (await ide.fileExists(uri)) {
              await ide.removeFile?.(uri);
            }
          } else {
            await ide.writeFile(uri, text);
          }
        }
        return { ok: true };
      } catch (error) {
        return { ok: false, message: error instanceof Error ? error.message : String(error) };
      }
    },
    async hash(rel) {
      try {
        return createHash("sha256").update(await fs.promises.readFile(path.join(workspaceRoot, rel))).digest("hex");
      } catch {
        return undefined;
      }
    },
    async writeBytes(files) {
      try {
        for (const [rel, bytes] of files) {
          const at = path.join(workspaceRoot, rel);
          if (bytes === undefined) {
            await fs.promises.rm(at, { force: true });
            continue;
          }
          await fs.promises.mkdir(path.dirname(at), { recursive: true });
          const tmp = `${at}.knox-${process.pid}.tmp`;
          const mode = (await fs.promises.stat(at).catch(() => undefined))?.mode;
          await fs.promises.writeFile(tmp, bytes, mode === undefined ? {} : { mode: mode & 0o777 });
          await renameRetry(tmp, at);
        }
        return { ok: true };
      } catch (error) {
        return { ok: false, message: error instanceof Error ? error.message : String(error) };
      }
    },
    async setModes(modes) {
      try {
        for (const [rel, exec] of modes) {
          const at = path.join(workspaceRoot, rel);
          const mode = (await fs.promises.stat(at)).mode & 0o777;
          await fs.promises.chmod(at, exec ? mode | 0o111 : mode & ~0o111);
        }
        return { ok: true };
      } catch (error) {
        return { ok: false, message: error instanceof Error ? error.message : String(error) };
      }
    },
    async queueTree(label) {
      if (options.trees === "checkpoint") {
        return openCheckpointQueueTree({ ide, workspaceDir: workspaceRoot, ...options }, label);
      }
      return openGitQueueTree(ide, workspaceRoot, label, options);
    },
    async restore(checkpointId, files) {
      if (typeof ide.restoreLandingCheckpoint !== "function") {
        return { ok: false, message: "this editor cannot restore landing checkpoints" };
      }
      const undo: string[] = [];
      const foreign: string[] = [];
      for (const f of files) {
        const now = f.binary ? undefined : await this.read(f.path);
        if (f.binary || isOwnWrite(now, f)) {
          undo.push(f.path);
        } else if (now !== f.before) {
          foreign.push(f.path);
        }
      }
      const left = foreign.length ? `changed since and left alone: ${foreign.join(", ")}` : undefined;
      if (!undo.length) {
        return { ok: !left, message: left };
      }
      try {
        const r = await ide.restoreLandingCheckpoint({ root: workspaceRoot, checkpointId, paths: undo });
        const message = [left, r.message].filter(Boolean).join("; ");
        return { ok: r.success && !left, ...(message ? { message } : {}) };
      } catch (error) {
        return { ok: false, message: error instanceof Error ? error.message : String(error) };
      }
    },
    async target() {
      return { root: workspaceRoot, ide, purpose: "integrated" };
    },
  };
}

/**
 * Git integration tree: a worktree of the user's HEAD seeded with their
 * uncommitted state (same as a ticket worktree), under the org dir, removed
 * by `dispose`.
 */
async function openGitQueueTree(
  ide: IDE,
  workspaceRoot: string,
  label: string,
  options: { globalDir?: string; setup?: TreeSetupConfig; run?: CommandRunner; signal?: AbortSignal },
): Promise<QueueTree> {
  const safe = label.replace(/[^a-zA-Z0-9_-]/g, "_").slice(0, 40);
  const name = `queue-${safe}-${Date.now().toString(36)}-${(++queueTreeCounter).toString(36)}`;
  const worktreePath = path.join(orgWorktreesDir(workspaceRoot, options.globalDir), name);
  const run = options.run ?? nodeCommandRunner;
  const setup = options.setup ?? {};
  // Live until disposed: GC must not take a tree that is being verified (ORG-156).
  liveQueueTrees.add(worktreePath);
  let state: AgentWorktreeState | undefined;
  let linked: string[] = [];
  const dispose = async () => {
    try {
      if (state) {
        unlinkTree(worktreePath, linked);
        await discardAgentWorktree(ide, state).catch(() => undefined);
      }
    } finally {
      liveQueueTrees.delete(worktreePath);
    }
  };
  let problem: string | undefined;
  try {
    state = await enterAgentWorktree(ide, `org-queue-${safe}`, null, { worktreePath, branch: `knox/${name}`, root: workspaceRoot });
    const seed = await seedWorktreeWithLocalChanges(ide, state, name);
    if (seed.warning) {
      // Verifying without the user's edits would prove the wrong tree.
      throw new Error(`integration tree: ${seed.warning}`);
    }
    const prepared = await prepareTree(workspaceRoot, worktreePath, setup, run, options.signal);
    linked = prepared.linked;
    problem = prepared.problem;
  } catch (error) {
    await dispose();
    throw error;
  }
  const entered = state;
  const treeIde = wrapIdeForWorktree(ide, entered);
  /** A change to a manifest needs the setup command again; links cannot provide a new package. */
  const reinstall = async (paths: Iterable<string>) => {
    if (!touchesManifest(paths)) {
      return;
    }
    problem = setup.setup
      ? await runTreeSetup(worktreePath, setup, run, options.signal)
      : "This change edits a dependency manifest, and org.yaml has no `worktree.setup` command to install it in a fresh checkout.";
  };
  return {
    target: {
      root: worktreePath,
      ide: treeIde,
      purpose: "integrated",
      get note() {
        return problem;
      },
    },
    async write(files) {
      for (const [rel, text] of files) {
        const abs = path.join(worktreePath, rel);
        if (text === undefined) {
          fs.rmSync(abs, { force: true });
        } else {
          fs.mkdirSync(path.dirname(abs), { recursive: true });
          fs.writeFileSync(abs, text);
        }
      }
      await reinstall(files.keys());
    },
    async apply(patch, files) {
      // The queue tree's own workspace is the worktree.
      const applied = await mergePatchIntoWorkspace(treeIde, { ...entered, workspaceUri: toFileUri(worktreePath) }, patch, files, name);
      if (applied.status === "applied") {
        await reinstall(files);
      }
      return applied;
    },
    dispose,
  };
}

let queueTreeCounter = 0;
