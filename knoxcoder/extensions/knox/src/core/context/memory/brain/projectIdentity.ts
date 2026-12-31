/**
 * Stable project identity (docs/mem-impl.md, NEW-24).
 *
 * A project was the hash of its folder path. Renaming the folder, moving it,
 * or cloning the repository again somewhere else made a new project, and
 * everything remembered about the old one stopped being recalled.
 *
 * A project is now also known by its repository: the `origin` URL in
 * `.git/config`, normalised and hashed. The first identity seen for a
 * project stays its id (so existing stores keep theirs), and later
 * identities are recorded as aliases of it:
 *
 *   folder moved            same repository, new path   → the old id
 *   repository added later  same path, new repository   → the old id
 *   second clone            same repository, other path → the same project
 *
 * The last is deliberate: two checkouts of one repository by one user are
 * one project. A folder without a repository, or without an origin, is
 * identified by its path as before.
 *
 * Nothing is written into the user's folder and nothing leaves the machine:
 * the URL is read from the file git already keeps, credentials are dropped
 * before hashing, and only the hash is stored.
 */
import crypto from "crypto";
import fs from "fs";
import path from "path";

import type { DatabaseConnection } from "../../../util/refreshIndex.js";

function hash32(text: string): string {
  return crypto.createHash("sha256").update(text).digest("hex").slice(0, 32);
}

/** The id a folder path gives on its own (the only identity before NEW-24). */
export function pathProjectId(workspaceDir: string): string {
  return workspaceDir ? hash32(workspaceDir) : "";
}

/** `host/owner/repo`, lower-case host, no scheme, user, password, port, or `.git`. */
export function normalizeRemoteUrl(url: string): string {
  let text = String(url ?? "").trim();
  if (!text) return "";
  const scp = /^(?:[^@/\s]+@)?([^:/\s]+):(?!\/\/)(.+)$/.exec(text);
  if (scp && !/^[a-z][a-z0-9+.-]*:\/\//i.test(text)) {
    text = `${scp[1]}/${scp[2]}`;
  } else {
    text = text.replace(/^[a-z][a-z0-9+.-]*:\/\//i, "").replace(/^[^@/]*@/, "");
  }
  const slash = text.indexOf("/");
  if (slash <= 0) return "";
  const host = text.slice(0, slash).replace(/:\d+$/, "").toLowerCase();
  const rest = text
    .slice(slash + 1)
    .replace(/[?#].*$/, "")
    .replace(/\/+$/, "")
    .replace(/\.git$/i, "");
  return host && rest ? `${host}/${rest}` : "";
}

/** The git directory that holds `config` for a worktree root, following a `.git` file. */
function gitConfigPath(workspaceDir: string): string | null {
  try {
    const dotGit = path.join(workspaceDir, ".git");
    const stat = fs.statSync(dotGit);
    if (stat.isDirectory()) return path.join(dotGit, "config");
    // A linked worktree or submodule: ".git" is a file "gitdir: <path>".
    const pointer = /^gitdir:\s*(.+)$/m.exec(fs.readFileSync(dotGit, "utf8"));
    if (!pointer) return null;
    const gitDir = path.resolve(workspaceDir, pointer[1].trim());
    try {
      const common = fs.readFileSync(path.join(gitDir, "commondir"), "utf8").trim();
      if (common) return path.join(path.resolve(gitDir, common), "config");
    } catch {
      // No commondir: the pointed directory holds the config itself.
    }
    return path.join(gitDir, "config");
  } catch {
    return null;
  }
}

/** The `origin` URL of the repository at `workspaceDir`, or "". */
export function readOriginUrl(workspaceDir: string): string {
  const configPath = workspaceDir ? gitConfigPath(workspaceDir) : null;
  if (!configPath) return "";
  let text = "";
  try {
    const stat = fs.statSync(configPath);
    if (stat.size > 1024 * 1024) return "";
    text = fs.readFileSync(configPath, "utf8");
  } catch {
    return "";
  }
  let inOrigin = false;
  for (const line of text.split(/\r?\n/)) {
    const section = /^\s*\[(.+)\]\s*$/.exec(line);
    if (section) {
      inOrigin = /^remote\s+"origin"$/i.test(section[1].trim());
      continue;
    }
    if (!inOrigin) continue;
    const url = /^\s*url\s*=\s*(.+?)\s*$/.exec(line);
    if (url) return url[1];
  }
  return "";
}

/** The id the folder's repository gives, or "" when it has none. */
export function repoProjectId(workspaceDir: string): string {
  const normalized = normalizeRemoteUrl(readOriginUrl(workspaceDir));
  return normalized ? hash32(`repo:${normalized}`) : "";
}

export async function ensureProjectAliasTable(db: DatabaseConnection): Promise<void> {
  await db.exec(`
    CREATE TABLE IF NOT EXISTS brain_project_aliases (
      alias TEXT PRIMARY KEY,
      project_id TEXT NOT NULL,
      kind TEXT NOT NULL,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP
    )
  `);
}

async function aliasOf(db: DatabaseConnection, alias: string): Promise<string> {
  if (!alias) return "";
  try {
    const row = (await db.get("SELECT project_id FROM brain_project_aliases WHERE alias = ?", [alias])) as
      | { project_id?: string }
      | undefined;
    return row?.project_id ?? "";
  } catch {
    return "";
  }
}

async function addAlias(db: DatabaseConnection, alias: string, projectId: string, kind: "path" | "repo"): Promise<void> {
  if (!alias || !projectId || alias === projectId) return;
  try {
    await db.run("INSERT OR IGNORE INTO brain_project_aliases (alias, project_id, kind) VALUES (?, ?, ?)", [
      alias,
      projectId,
      kind,
    ]);
  } catch {
    // Without the table the path id is the identity, as before.
  }
}

/**
 * The project id for a folder: the id first given to this folder or to its
 * repository. Records what it learns, so the next lookup by either finds it.
 */
export async function resolveProjectId(
  db: DatabaseConnection,
  workspaceDir: string,
  /** Tests pass the repository id; default reads `.git/config`. */
  repoId: string = repoProjectId(workspaceDir),
): Promise<string> {
  const pathId = pathProjectId(workspaceDir);
  if (!pathId) return "";

  const byRepo = await aliasOf(db, repoId);
  if (byRepo) {
    // Known repository at a path not seen before: the folder moved or was cloned again.
    await addAlias(db, pathId, byRepo, "path");
    return byRepo;
  }
  const byPath = await aliasOf(db, pathId);
  const canonical = byPath || pathId;
  // First sight of this repository: it names the project this path already is.
  if (repoId) await addAlias(db, repoId, canonical, "repo");
  return canonical;
}
