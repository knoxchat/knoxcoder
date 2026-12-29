import fs from "node:fs";
import os from "node:os";
import path from "node:path";

/**
 * Point `getKnoxGlobalPath()` at a throwaway directory for every test worker
 * that did not choose one itself, so no suite reads or writes the developer's
 * real `~/.knoxcoder` (brain.sqlite, sessions, config). The live configs do
 * not load this file: they need the real sign-in.
 */
if (!process.env.KNOX_GLOBAL_DIR) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "knox-test-global-"));
  process.env.KNOX_GLOBAL_DIR = dir;
  process.on("exit", () => {
    try {
      fs.rmSync(dir, { recursive: true, force: true });
    } catch {
      // Best effort: a locked sqlite file on Windows stays in the temp dir.
    }
  });
}
