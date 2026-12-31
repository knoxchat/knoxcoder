/**
 * Validity anchors (docs/mem-impl.md, NEW-01; KMS Part II, "Anchored facts").
 *
 * A fact about code is true of one version of that code. "fetchWithRetry in
 * src/net/http.ts retries three times" was right when it was written; nothing
 * tied it to the file, so it stayed current after the function changed.
 *
 * A memory that names a file of the workspace is anchored to what it
 * described:
 *
 *   symbol   path#name    hash of the definition of `name` in that file,
 *                         when the memory names something the file defines
 *   file     path         hash of the whole file, otherwise
 *
 * The brain does not watch files. The anchors of the memories about to enter
 * a prompt are compared with the workspace at that moment, which also catches
 * edits made outside the agent (the user, a `git pull`):
 *
 *   same version      nothing
 *   another version   the memory is kept and shown with a note that names
 *                     what changed, so the model checks before relying on it
 *   file is gone      the memory is closed like a superseded fact, with no
 *                     successor
 *
 * The server formula closes a memory on any version change. Here a changed
 * anchor only marks it: most edits to a file leave most facts about it true,
 * and the model that is about to act can read the file. Restating the fact
 * (the same text stored again) re-anchors it to the current version.
 */
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import type { DatabaseConnection } from "../../../util/refreshIndex.js";
import { compoundIdentifiers } from "./identTerms.js";

export type AnchorKind = "file" | "symbol";

export interface MemoryAnchor {
  kind: AnchorKind;
  /** Workspace-relative path, with `#name` for a symbol. */
  ref: string;
  version: string;
}

export interface AnchorCheck {
  /** Anchors whose target is another version now. */
  changed: string[];
  /** Anchors whose file no longer exists. */
  gone: string[];
  /** Every anchor of the memory is gone: the memory was closed. */
  closed: boolean;
}

export const ANCHOR_FILES_MAX = 3;
export const ANCHOR_SYMBOLS_PER_FILE_MAX = 3;
export const ANCHOR_FILE_BYTES_MAX = 1024 * 1024;
const DEFINITION_LINES_MAX = 150;

/** A session's workspace directory as a filesystem path ('' when unknown). */
export function workspaceRoot(dir: string | null | undefined): string {
  const raw = String(dir ?? "").trim();
  if (!raw) return "";
  try {
    return raw.startsWith("file://") ? fileURLToPath(raw) : raw;
  } catch {
    return "";
  }
}

function hashText(text: string): string {
  return createHash("sha1").update(text).digest("hex").slice(0, 20);
}

/** Relative paths a text mentions: at least one directory and an extension. */
export function mentionedPaths(text: string | null | undefined): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const match of String(text ?? "").matchAll(/(?:^|[\s"'`(\[])((?:\.\/)?(?:[\w.@+-]+\/)+[\w.@+-]+\.[A-Za-z0-9]{1,10})(?=$|[\s"'`)\],:;.])/g)) {
    const rel = match[1].replace(/^\.\//, "");
    if (rel.includes("..") || seen.has(rel)) continue;
    seen.add(rel);
    out.push(rel);
  }
  return out;
}

/** Names a text could be about: compound identifiers, snake_case and backticked words. */
export function mentionedNames(text: string | null | undefined): string[] {
  const src = String(text ?? "");
  const names = new Set<string>();
  for (const { identifier } of compoundIdentifiers(src)) names.add(identifier);
  for (const match of src.matchAll(/\b[A-Za-z][A-Za-z0-9]*(?:_[A-Za-z0-9]+)+\b/g)) names.add(match[0]);
  for (const match of src.matchAll(/`([A-Za-z_$][\w$]{2,})`/g)) names.add(match[1]);
  return [...names];
}

function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/**
 * The text of the definition of `name` in `source`, found by a line scanner
 * over the common languages (no parser). Undefined when the file does not
 * define the name. The block runs to the closing brace of the definition, or,
 * without braces, over the lines indented under it.
 */
export function definitionBlock(source: string, name: string): string | undefined {
  const n = escapeRegExp(name);
  const patterns = [
    new RegExp(`\\b(?:function\\*?|def|fn|func|class|struct|interface|type|enum|trait|impl|module|object)\\s+${n}\\b`),
    new RegExp(`\\b(?:const|let|var|val|static|final)\\s+${n}\\s*(?::[^=]+)?=`),
    new RegExp(`^\\s*(?:(?:export|public|private|protected|static|async|override|readonly|abstract|pub(?:\\([a-z]+\\))?)\\s+)*${n}\\s*(?:<[^>]*>)?\\s*\\(`),
    new RegExp(`^\\s*${n}\\s*[:=]\\s*(?:async\\s*)?(?:function\\b|\\([^)]*\\)\\s*(?::[^=]+)?=>|\\w+\\s*=>)`),
  ];
  const lines = source.split(/\r?\n/);
  const start = lines.findIndex((line) => patterns.some((p) => p.test(line)));
  if (start < 0) return undefined;

  const indentOf = (line: string) => line.length - line.trimStart().length;
  const baseIndent = indentOf(lines[start]);
  /** The next non-blank line after `i` is indented under the definition. */
  const bodyContinues = (i: number): boolean => {
    for (let k = i + 1; k < lines.length; k++) {
      if (lines[k].trim() === "") continue;
      return indentOf(lines[k]) > baseIndent;
    }
    return false;
  };
  // A definition line that ends with a colon is laid out by indentation
  // (Python); braces in its body are data, not block delimiters.
  const byIndent = /:\s*(?:#.*)?$/.test(lines[start]);
  let depth = 0;
  let opened = false;
  let end = start;
  for (let i = start; i < lines.length && i - start < DEFINITION_LINES_MAX; i++) {
    const line = lines[i];
    end = i;
    if (byIndent) {
      if (!bodyContinues(i)) break;
      continue;
    }
    for (const ch of line) {
      if (ch === "{") {
        depth++;
        opened = true;
      } else if (ch === "}") {
        depth--;
      }
    }
    if (opened && depth <= 0) break;
    if (!opened) {
      // No brace yet: a one-line statement, or a signature spread over lines.
      if (/;\s*$/.test(line)) break;
      if (!bodyContinues(i) && !/^\s*[)\]{]/.test(lines[i + 1] ?? "")) break;
    }
  }
  return lines.slice(start, end + 1).join("\n").trim();
}

function readWorkspaceFile(root: string, rel: string): string | undefined {
  try {
    const full = path.resolve(root, rel);
    if (full !== root && !full.startsWith(root.endsWith(path.sep) ? root : root + path.sep)) return undefined;
    const stat = fs.statSync(full);
    if (!stat.isFile() || stat.size > ANCHOR_FILE_BYTES_MAX) return undefined;
    return fs.readFileSync(full, "utf8");
  } catch {
    return undefined;
  }
}

/** The anchors a memory's text earns in this workspace. Reads at most ANCHOR_FILES_MAX files. */
export function computeAnchors(text: string, root: string): MemoryAnchor[] {
  if (!root) return [];
  const anchors: MemoryAnchor[] = [];
  const names = mentionedNames(text);
  let files = 0;
  for (const rel of mentionedPaths(text)) {
    if (files >= ANCHOR_FILES_MAX) break;
    const source = readWorkspaceFile(root, rel);
    if (source === undefined) continue;
    files++;
    let symbols = 0;
    for (const name of names) {
      if (symbols >= ANCHOR_SYMBOLS_PER_FILE_MAX) break;
      const block = definitionBlock(source, name);
      if (block === undefined) continue;
      anchors.push({ kind: "symbol", ref: `${rel}#${name}`, version: hashText(block) });
      symbols++;
    }
    if (symbols === 0) {
      anchors.push({ kind: "file", ref: rel, version: hashText(source) });
    }
  }
  return anchors;
}

/** What an anchor's target is now: its version, or `null` when the file is gone. */
export function observeAnchor(anchor: Pick<MemoryAnchor, "kind" | "ref">, root: string): string | null | undefined {
  const [rel, name] = anchor.kind === "symbol" ? anchor.ref.split("#") : [anchor.ref, undefined];
  let exists = false;
  try {
    exists = fs.statSync(path.resolve(root, rel)).isFile();
  } catch {
    exists = false;
  }
  if (!exists) return null;
  const source = readWorkspaceFile(root, rel);
  // Too large to read now: unknown, not changed.
  if (source === undefined) return undefined;
  if (anchor.kind === "file" || !name) return hashText(source);
  const block = definitionBlock(source, name);
  // The file no longer defines the name (renamed, moved, removed): another version.
  return block === undefined ? "" : hashText(block);
}

// ── Store ──────────────────────────────────────────────────────────────────

export async function ensureAnchorTable(db: DatabaseConnection): Promise<void> {
  await db.exec(`
    CREATE TABLE IF NOT EXISTS brain_memory_anchors (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      memory_id INTEGER NOT NULL,
      kind TEXT NOT NULL,
      ref TEXT NOT NULL,
      version TEXT NOT NULL,
      stale_at DATETIME,
      checked_at DATETIME,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      UNIQUE (memory_id, kind, ref)
    )
  `);
  await db.exec("CREATE INDEX IF NOT EXISTS idx_memory_anchors_memory ON brain_memory_anchors(memory_id)");
}

/** Replace a memory's anchors with `anchors` (a fresh observation clears staleness). */
export async function saveAnchors(db: DatabaseConnection, memoryId: number, anchors: readonly MemoryAnchor[]): Promise<void> {
  await db.run("DELETE FROM brain_memory_anchors WHERE memory_id = ?", [memoryId]);
  for (const anchor of anchors) {
    await db.run(
      `INSERT OR REPLACE INTO brain_memory_anchors (memory_id, kind, ref, version, checked_at)
       VALUES (?, ?, ?, ?, datetime('now'))`,
      [memoryId, anchor.kind, anchor.ref, anchor.version],
    );
  }
}

/**
 * Anchor a memory to the workspace of its conversation. Called when the
 * memory is written or restated. Best effort: without a workspace, or when
 * the text names no file that exists, the memory simply has no anchors.
 */
export async function anchorMemory(
  db: DatabaseConnection,
  memoryId: number,
  text: string,
  sessionId: string | null | undefined,
): Promise<MemoryAnchor[]> {
  if (!(memoryId > 0) || !sessionId) return [];
  try {
    if (mentionedPaths(text).length === 0) return [];
    const session = (await db.get("SELECT workspace_directory FROM brain_sessions WHERE id = ?", [sessionId])) as
      | { workspace_directory?: string | null }
      | undefined;
    const root = workspaceRoot(session?.workspace_directory);
    if (!root) return [];
    const anchors = computeAnchors(text, root);
    if (anchors.length > 0) await saveAnchors(db, memoryId, anchors);
    return anchors;
  } catch {
    return [];
  }
}

/**
 * Compare the anchors of `memoryIds` with the workspace. Marks changed
 * anchors stale, clears the mark of an anchor that matches again (a revert),
 * and closes a memory all of whose anchored files are gone.
 */
export async function checkAnchors(
  db: DatabaseConnection,
  memoryIds: readonly number[],
  root: string,
): Promise<Map<number, AnchorCheck>> {
  const result = new Map<number, AnchorCheck>();
  if (!root || memoryIds.length === 0) return result;
  const ids = [...new Set(memoryIds)].filter((id) => id > 0);
  let rows: Array<{ id: number; memory_id: number; kind: AnchorKind; ref: string; version: string; stale_at: string | null }> = [];
  try {
    for (let i = 0; i < ids.length; i += 400) {
      const chunk = ids.slice(i, i + 400);
      rows.push(
        ...((await db.all(
          `SELECT id, memory_id, kind, ref, version, stale_at FROM brain_memory_anchors
            WHERE memory_id IN (${chunk.map(() => "?").join(",")})`,
          chunk,
        )) as typeof rows),
      );
    }
  } catch {
    return result;
  }
  if (rows.length === 0) return result;

  const total = new Map<number, number>();
  for (const row of rows) {
    total.set(row.memory_id, (total.get(row.memory_id) ?? 0) + 1);
    const seen = observeAnchor(row, root);
    if (seen === undefined) continue;
    const entry = result.get(row.memory_id) ?? { changed: [], gone: [], closed: false };
    if (seen === null) {
      entry.gone.push(row.ref);
      result.set(row.memory_id, entry);
      if (!row.stale_at) {
        await db.run("UPDATE brain_memory_anchors SET stale_at = datetime('now'), checked_at = datetime('now') WHERE id = ?", [row.id]);
      }
    } else if (seen !== row.version) {
      entry.changed.push(row.ref);
      result.set(row.memory_id, entry);
      if (!row.stale_at) {
        await db.run("UPDATE brain_memory_anchors SET stale_at = datetime('now'), checked_at = datetime('now') WHERE id = ?", [row.id]);
      }
    } else if (row.stale_at) {
      await db.run("UPDATE brain_memory_anchors SET stale_at = NULL, checked_at = datetime('now') WHERE id = ?", [row.id]);
    }
  }

  for (const [memoryId, entry] of result) {
    if (entry.gone.length === 0 || entry.gone.length < (total.get(memoryId) ?? 0)) continue;
    // Everything the memory was about is gone: closed, with no successor.
    await db.run(
      `UPDATE brain_semantic
          SET valid_to = COALESCE(valid_to, datetime('now')), closed_at = COALESCE(closed_at, datetime('now'))
        WHERE id = ? AND tombstoned_at IS NULL`,
      [memoryId],
    );
    entry.closed = true;
  }
  return result;
}

/** The note shown beside a memory whose anchor changed. */
export function anchorNote(check: AnchorCheck | undefined): string {
  if (!check || check.closed) return "";
  const refs = [...check.changed, ...check.gone];
  if (refs.length === 0) return "";
  const what = refs.slice(0, 3).join(", ");
  return ` (written against an earlier version of ${what}: read it before relying on this note)`;
}

/** Erase: an anchor names a path taken from the memory's text. */
export async function dropAnchors(db: DatabaseConnection, memoryIds: readonly number[]): Promise<void> {
  for (let i = 0; i < memoryIds.length; i += 400) {
    const chunk = memoryIds.slice(i, i + 400);
    try {
      await db.run(`DELETE FROM brain_memory_anchors WHERE memory_id IN (${chunk.map(() => "?").join(",")})`, chunk);
    } catch {
      // A store without the table has no anchors.
    }
  }
}
