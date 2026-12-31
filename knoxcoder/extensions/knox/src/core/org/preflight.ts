/**
 * Preflight (ORG-153): can the department land anything here?
 *
 * Before a run spends tokens, code checks the workspace is a git repo root
 * with a commit, then verifies an untouched integration tree: the same
 * checkout, links, setup, and command every gate will use. A command that
 * cannot run stops the run (nothing could ever land). A red baseline is the
 * CEO's call: every ticket must end green, so only a request that fixes the
 * red should start on one.
 */

import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import type { OrgLander, OrgVerifier } from "./ports";

export type PreflightResult =
  | { ok: true; red?: undefined }
  /** `red`: the command ran and failed on the untouched tree; the CEO may start anyway. */
  | { ok: false; reason: string; red: boolean };

export class PreflightError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "PreflightError";
  }
}

function git(cwd: string, args: string[]): Promise<string | undefined> {
  return new Promise((resolve) => {
    execFile("git", args, { cwd, maxBuffer: 256 * 1024 * 1024 }, (error, stdout) => resolve(error ? undefined : String(stdout)));
  });
}

/** Native: on Windows it also undoes 8.3 short names, drive letter case, and `subst`, as git does. */
const realpath = (p: string) => {
  try {
    return fs.realpathSync.native(p);
  } catch {
    return path.resolve(p);
  }
};

/** Repo checks only; undefined = fine. */
export async function repoProblem(root: string): Promise<string | undefined> {
  const top = await git(root, ["rev-parse", "--show-toplevel"]);
  if (top === undefined) {
    return `${root} is not a git repository. The Department works in git worktrees; run \`git init\` and commit first.`;
  }
  if (realpath(top.trim()) !== realpath(root)) {
    return `${root} is inside the git repository ${top.trim()}. Open the repository root as the workspace folder to use the Department.`;
  }
  if ((await git(root, ["rev-parse", "--verify", "-q", "HEAD"])) === undefined) {
    return `${root} has no commit yet. Commit once so worktrees have a base.`;
  }
  return undefined;
}

/** Everything the baseline verify depends on that can change between two runs. */
async function fingerprint(root: string): Promise<string | undefined> {
  const parts = await Promise.all([git(root, ["rev-parse", "HEAD"]), git(root, ["diff", "--binary", "HEAD"]), git(root, ["ls-files", "--others", "--exclude-standard", "-z"])]);
  if (parts.some((p) => p === undefined)) {
    return undefined;
  }
  const hash = createHash("sha256");
  hash.update(parts[0]!).update("\0").update(parts[1]!);
  for (const rel of parts[2]!.split("\0").filter(Boolean).sort()) {
    try {
      const s = fs.statSync(path.join(root, rel));
      hash.update(`\0${rel}:${s.size}:${s.mtimeMs}`);
    } catch {
      hash.update(`\0${rel}`);
    }
  }
  return hash.digest("hex");
}

/** A green baseline for an unchanged tree is not verified twice. Red and unverified are always re-checked. */
const green = new Map<string, string>();

/** @internal Tests. */
export function resetPreflight(): void {
  green.clear();
}

export async function runPreflight(input: { root: string; lander: OrgLander; verifier: OrgVerifier; config?: string; checkpointTrees?: { fingerprint: () => Promise<string> } }): Promise<PreflightResult> {
  // ORG-191: checkpoint trees need a folder, not a repository.
  const problem = input.checkpointTrees ? undefined : await repoProblem(input.root);
  if (problem) {
    return { ok: false, red: false, reason: problem };
  }
  const key = `${realpath(input.root)}\0${input.config ?? ""}`;
  const print = input.checkpointTrees ? await input.checkpointTrees.fingerprint() : await fingerprint(input.root);
  if (print && green.get(key) === print) {
    return { ok: true };
  }
  const tree = await input.lander.queueTree("preflight");
  try {
    const v = await input.verifier.verify(tree.target);
    const tail = v.output.trim().split("\n").slice(-12).join("\n");
    if (!v.oracle) {
      return {
        ok: false,
        red: false,
        reason: `The Department cannot verify this workspace, so nothing could land. ${v.command ? `\`${v.command}\` did not run in a fresh checkout.` : "Set `knoxchat.verifyCommand`."} If it needs an install step, set \`worktree.setup\` in .knoxcoder/org/org.yaml.\n${tail}`,
      };
    }
    if (!v.oracle.passed) {
      return {
        ok: false,
        red: true,
        reason: `\`${v.command}\` already fails in a fresh checkout of this workspace, before any change. If it passes in your own tree, the checkout is missing something: set \`worktree.setup\` or \`worktree.link\` in .knoxcoder/org/org.yaml, or \`knoxchat.verifyCommand\`.\n${tail}`,
      };
    }
    if (print) {
      green.set(key, print);
    }
    return { ok: true };
  } finally {
    await tree.dispose().catch(() => undefined);
  }
}
