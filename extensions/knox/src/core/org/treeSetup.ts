/**
 * Make a fresh checkout runnable (ORG-151).
 *
 * A git worktree holds tracked files only, so a repo whose dependencies are
 * installed in the user's tree fails its own tests in a ticket worktree or a
 * queue tree. Two rules, both code:
 *
 *  1. **Dependency links.** Every `node_modules` next to a tracked
 *     `package.json` is mirrored: a real directory whose entries are symlinks.
 *     Entries, not the directory: a package manager run in the worktree that
 *     replaces or removes `node_modules` removes links, never the user's
 *     packages. An entry that points back into the workspace (npm / pnpm /
 *     yarn workspaces) is pointed at the *worktree's* copy, so tests run the
 *     change and not the user's files. org.yaml `worktree.link` adds whole
 *     paths (a `.venv`, a fixtures directory) as one symlink each.
 *  2. **Setup command.** org.yaml `worktree.setup`, run once per checkout and
 *     again when a queue tree receives a dependency manifest change. It goes
 *     through `evaluateToolPolicy` like the verify command (contract I-4).
 *
 * Linked paths are never part of a change: `capture` excludes them, and they
 * are unlinked before the checkout is cleaned or removed, so nothing can
 * follow a link into the user's tree.
 */

import { execFile } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

import { BuiltInToolNames } from "../tools/builtIn";
import { evaluateToolPolicy } from "../tools/toolPolicy";
import type { CommandRunner } from "./ports";

export interface TreeSetupConfig {
  /** ORG-190: `checkpoint` trees need no repository (org.yaml `worktree.trees`). */
  trees?: "git" | "checkpoint";
  /** Command run in a fresh checkout (org.yaml `worktree.setup`). */
  setup?: string;
  /** Extra workspace-relative paths to symlink (org.yaml `worktree.link`). */
  link?: readonly string[];
  /** Mirror `node_modules`. Default true. */
  linkDependencies?: boolean;
}

export interface PreparedTree {
  /** Workspace-relative paths that are links into the user's tree; never part of a change. */
  linked: string[];
  /** Why the checkout may not be runnable (setup failed or was refused). */
  problem?: string;
}

/** A change to one of these may need an install the links do not give. */
const MANIFEST_RE = /(^|\/)(package\.json|package-lock\.json|npm-shrinkwrap\.json|yarn\.lock|pnpm-lock\.yaml|bun\.lockb?|requirements[^/]*\.txt|pyproject\.toml|poetry\.lock|uv\.lock|Gemfile(\.lock)?|composer\.(json|lock))$/;

export function touchesManifest(paths: Iterable<string>): boolean {
  for (const p of paths) {
    if (MANIFEST_RE.test(p)) {
      return true;
    }
  }
  return false;
}

/** Per-tool caches a test run writes: each checkout gets its own. */
const PRIVATE_ENTRIES = new Set([".cache", ".vite", ".vite-temp", ".vitest", ".tmp", ".package-lock.json", ".yarn-state.yml", ".modules.yaml"]);
const SETUP_TIMEOUT_MS = 10 * 60_000;

const under = (child: string, root: string) => child === root || child.startsWith(root.endsWith(path.sep) ? root : root + path.sep);

function real(p: string): string | undefined {
  try {
    return fs.realpathSync(p);
  } catch {
    return undefined;
  }
}

function lexists(p: string): boolean {
  try {
    fs.lstatSync(p);
    return true;
  } catch {
    return false;
  }
}

function link(target: string, at: string): void {
  let dir = false;
  try {
    dir = fs.statSync(target).isDirectory();
  } catch {
    return; // dangling in the user's tree: nothing to offer
  }
  if (process.platform === "win32" && !dir) {
    fs.copyFileSync(target, at); // file symlinks need a privilege on Windows
    return;
  }
  fs.symlinkSync(target, at, process.platform === "win32" ? "junction" : dir ? "dir" : "file");
}

function mirrorEntries(sourceDir: string, destDir: string, userRoot: string, treeRoot: string): void {
  fs.mkdirSync(destDir, { recursive: true });
  for (const entry of fs.readdirSync(sourceDir, { withFileTypes: true })) {
    const source = path.join(sourceDir, entry.name);
    const dest = path.join(destDir, entry.name);
    if (PRIVATE_ENTRIES.has(entry.name) || lexists(dest)) {
      continue;
    }
    if (entry.name === ".bin" && entry.isDirectory()) {
      fs.mkdirSync(dest, { recursive: true });
      for (const bin of fs.readdirSync(source, { withFileTypes: true })) {
        const from = path.join(source, bin.name);
        const to = path.join(dest, bin.name);
        if (bin.isSymbolicLink()) {
          const raw = fs.readlinkSync(from);
          // Relative links stay relative, so a workspace package's bin is the worktree's.
          if (path.isAbsolute(raw)) {
            link(from, to);
          } else {
            fs.symlinkSync(raw, to);
          }
        } else if (bin.isFile()) {
          fs.copyFileSync(from, to);
          fs.chmodSync(to, fs.statSync(from).mode);
        }
      }
      continue;
    }
    if (entry.isDirectory() && entry.name.startsWith("@")) {
      mirrorEntries(source, dest, userRoot, treeRoot);
      continue;
    }
    if (entry.isSymbolicLink()) {
      const target = real(source);
      if (!target) {
        continue;
      }
      const rel = under(target, userRoot) ? path.relative(userRoot, target) : undefined;
      if (rel !== undefined && !rel.split(path.sep).includes("node_modules")) {
        // A workspace package: the worktree's copy, never the user's.
        link(path.join(treeRoot, rel), dest);
        continue;
      }
    }
    link(source, dest);
  }
}

/** Directories of tracked `package.json` files, shallowest first ("" = root). */
function packageDirs(userRoot: string, treePaths?: readonly string[]): Promise<string[]> {
  const dirsOf = (files: readonly string[]) =>
    [...new Set(files.filter((f) => f && !f.split("/").includes("node_modules")).map((f) => (f.includes("/") ? f.slice(0, f.lastIndexOf("/")) : "")))].sort(
      (a, b) => a.length - b.length || a.localeCompare(b),
    );
  if (treePaths) {
    return Promise.resolve(dirsOf(treePaths.filter((f) => f === "package.json" || f.endsWith("/package.json"))));
  }
  return new Promise((resolve) => {
    execFile("git", ["ls-files", "-z", "--", "package.json", "*/package.json"], { cwd: userRoot, maxBuffer: 64 * 1024 * 1024 }, (error, stdout) => {
      if (error) {
        resolve([]);
        return;
      }
      resolve(dirsOf(String(stdout).split("\0")));
    });
  });
}

/** Paths `git` tracks under `rel` mean it is content, not an install: never linked. */
function isTracked(userRoot: string, rel: string, treePaths?: readonly string[]): Promise<boolean> {
  if (treePaths) {
    return Promise.resolve(treePaths.some((f) => f === rel || f.startsWith(`${rel}/`)));
  }
  return new Promise((resolve) => {
    execFile("git", ["ls-files", "--", `:(literal)${rel}`], { cwd: userRoot, maxBuffer: 64 * 1024 * 1024 }, (error, stdout) => resolve(Boolean(error) || String(stdout).trim() !== ""));
  });
}

/**
 * Link dependencies into the checkout, and run the setup command. Never throws.
 * `treePaths` = what the tree holds (checkpoint trees); absent, git is asked.
 */
export async function prepareTree(userRoot: string, treeRoot: string, config: TreeSetupConfig, run: CommandRunner, signal?: AbortSignal, treePaths?: readonly string[]): Promise<PreparedTree> {
  const linked: string[] = [];
  const problems: string[] = [];
  const user = real(userRoot) ?? userRoot;
  const tree = real(treeRoot) ?? treeRoot;
  if (config.linkDependencies !== false) {
    for (const dir of await packageDirs(user, treePaths)) {
      const rel = dir ? `${dir}/node_modules` : "node_modules";
      const source = path.join(user, rel);
      try {
        // A sparse checkout may not have this package; a symlinked or tracked node_modules is the repo's own business.
        if (!fs.existsSync(path.join(tree, dir)) || !fs.existsSync(source) || !fs.lstatSync(source).isDirectory() || (await isTracked(user, rel, treePaths))) {
          continue;
        }
        mirrorEntries(source, path.join(tree, rel), user, tree);
        linked.push(rel);
      } catch (error) {
        problems.push(`could not link ${rel}: ${error instanceof Error ? error.message : String(error)}`);
      }
    }
  }
  for (const rel of config.link ?? []) {
    const source = path.join(user, rel);
    const dest = path.join(tree, rel);
    try {
      if (!under(path.resolve(source), user) || !fs.existsSync(source) || lexists(dest) || (await isTracked(user, rel, treePaths))) {
        continue;
      }
      fs.mkdirSync(path.dirname(dest), { recursive: true });
      link(source, dest);
      linked.push(rel);
    } catch (error) {
      problems.push(`could not link ${rel}: ${error instanceof Error ? error.message : String(error)}`);
    }
  }
  const failed = await runTreeSetup(tree, config, run, signal);
  if (failed) {
    problems.push(failed);
  }
  return { linked, ...(problems.length ? { problem: problems.join("\n") } : {}) };
}

/** Run org.yaml `worktree.setup`. Returns why it failed, or undefined. */
export async function runTreeSetup(treeRoot: string, config: TreeSetupConfig, run: CommandRunner, signal?: AbortSignal): Promise<string | undefined> {
  if (!config.setup) {
    return undefined;
  }
  const policy = evaluateToolPolicy({
    toolName: BuiltInToolNames.RunTerminalCommand,
    args: { command: config.setup, cwd: treeRoot },
    workspaceDirs: [treeRoot],
  });
  if (policy.action === "deny") {
    return `setup command refused by policy: ${policy.reason}`;
  }
  const r = await run(config.setup, treeRoot, SETUP_TIMEOUT_MS, signal);
  return r.exitCode === 0 ? undefined : `setup command failed (${r.reason ?? `exit ${r.exitCode}`}): ${config.setup}\n${r.output.slice(-2_000)}`;
}

/** Remove the links themselves (never what they point at), before a clean or a remove. */
export function unlinkTree(treeRoot: string, linked: readonly string[]): void {
  for (const rel of linked) {
    const at = path.join(treeRoot, rel);
    try {
      const stat = fs.lstatSync(at);
      if (stat.isSymbolicLink()) {
        fs.unlinkSync(at);
      } else if (stat.isDirectory()) {
        unlinkEntries(at);
      }
    } catch {
      // already gone
    }
  }
}

function unlinkEntries(dir: string): void {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const at = path.join(dir, entry.name);
    if (entry.isSymbolicLink()) {
      fs.unlinkSync(at);
    } else if (entry.isDirectory() && (entry.name.startsWith("@") || entry.name === ".bin")) {
      unlinkEntries(at);
    }
  }
}
