/**
 * Checkpoints the Department still needs (ORG-181): the undo of every landing
 * on record and of every land or revert in progress. The host registers this
 * with checkpoint retention; core never imports the host.
 *
 * Read from the org dirs on disk, so it holds with the Department turned off.
 * An unreadable record throws, and retention then deletes nothing.
 */

import fs from "node:fs";
import path from "node:path";

import { ORG_DIR_NAME, orgGlobalRoot } from "./store/orgStore";

export const ORG_CHECKPOINT_PIN_PROVIDER = "org";

const RECORD = /^\d+-CR-\d+\.json$/;
const LANDINGS_DIR = /^landings(-.+)?$/;
const JOURNAL = /^(landing|revert)-journal(-.+)?\.json$/;

/** Ids by file; a record is written once, and its mtime changes when the post-land run is added. */
const cache = new Map<string, { mtimeMs: number; id: string | undefined }>();

function readDir(dir: string): fs.Dirent[] {
  try {
    return fs.readdirSync(dir, { withFileTypes: true });
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") {
      return [];
    }
    throw error;
  }
}

function checkpointIdIn(file: string): string | undefined {
  let mtimeMs: number;
  try {
    mtimeMs = fs.statSync(file).mtimeMs;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") {
      return undefined; // trimmed or settled since the listing
    }
    throw error;
  }
  const known = cache.get(file);
  if (known?.mtimeMs === mtimeMs) {
    return known.id;
  }
  const parsed = JSON.parse(fs.readFileSync(file, "utf8")) as { checkpointId?: unknown };
  const id = typeof parsed.checkpointId === "string" ? parsed.checkpointId : undefined;
  cache.set(file, { mtimeMs, id });
  return id;
}

export function orgReferencedCheckpointIds(globalDir = orgGlobalRoot()): Set<string> {
  const ids = new Set<string>();
  const files: string[] = [];
  const root = path.join(globalDir, ORG_DIR_NAME);
  for (const project of readDir(root).filter((e) => e.isDirectory())) {
    const dir = path.join(root, project.name);
    for (const entry of readDir(dir)) {
      if (entry.isFile() && JOURNAL.test(entry.name)) {
        files.push(path.join(dir, entry.name));
      } else if (entry.isDirectory() && LANDINGS_DIR.test(entry.name)) {
        for (const record of readDir(path.join(dir, entry.name))) {
          if (RECORD.test(record.name)) {
            files.push(path.join(dir, entry.name, record.name));
          }
        }
      }
    }
  }
  for (const file of files) {
    const id = checkpointIdIn(file);
    if (id) {
      ids.add(id);
    }
  }
  const live = new Set(files);
  for (const known of cache.keys()) {
    if (known.startsWith(root + path.sep) && !live.has(known)) {
      cache.delete(known);
    }
  }
  return ids;
}
