/**
 * Which files of a folder belong to a tree (ORG-188): everything the folder's
 * own ignore files do not exclude, so a folder with git and one without give
 * the same tree. Nested `.gitignore` files apply from the innermost out, a
 * negation there wins, and an excluded directory is never entered.
 *
 * Only `.gitignore` and `.git/info/exclude` count, as files; `git` is not run.
 * A folder with no root `.gitignore` gets a short list of caches and installs.
 */

import fs from "node:fs";
import path from "node:path";

import ignore, { type Ignore } from "ignore";

/** Never part of a tree, whatever the ignore files say. */
const NEVER = new Set([".git", "node_modules", ".knox", ".knox-debug", ".DS_Store"]);

const WITHOUT_GITIGNORE = ["__pycache__/", ".pytest_cache/", ".mypy_cache/", ".venv/", "venv/", "target/", "dist/", "build/", "out/", "coverage/", ".next/", ".turbo/", ".gradle/", "*.log", "*.pyc"];

interface Layer {
  /** Posix dir relative to the root ("" = root). */
  dir: string;
  rules: Ignore;
}

function rulesIn(file: string): Ignore | undefined {
  let text: string;
  try {
    text = fs.readFileSync(file, "utf8");
  } catch {
    return undefined;
  }
  return text.trim() ? ignore({ ignorecase: false }).add(text) : undefined;
}

export interface TreeLayers {
  layers: readonly Layer[];
}

export function isNeverInTree(name: string): boolean {
  return NEVER.has(name);
}

export function rootLayers(root: string): TreeLayers {
  const layers: Layer[] = [];
  const exclude = rulesIn(path.join(root, ".git", "info", "exclude"));
  if (exclude) {
    layers.push({ dir: "", rules: exclude });
  }
  const own = rulesIn(path.join(root, ".gitignore"));
  layers.push({ dir: "", rules: own ?? (fs.existsSync(path.join(root, ".gitignore")) ? ignore() : ignore().add(WITHOUT_GITIGNORE)) });
  return { layers };
}

/** Layers for a directory below the root: the parent's, plus its own `.gitignore`. */
export function childLayers(parent: TreeLayers, root: string, dir: string): TreeLayers {
  const rules = rulesIn(path.join(root, dir, ".gitignore"));
  return rules ? { layers: [...parent.layers, { dir, rules }] } : parent;
}

export function isIgnored(layers: TreeLayers, rel: string, isDirectory: boolean): boolean {
  for (let i = layers.layers.length - 1; i >= 0; i--) {
    const { dir, rules } = layers.layers[i];
    const below = dir ? rel.slice(dir.length + 1) : rel;
    const verdict = rules.test(isDirectory ? `${below}/` : below);
    if (verdict.ignored) {
      return true;
    }
    if (verdict.unignored) {
      return false;
    }
  }
  return false;
}
