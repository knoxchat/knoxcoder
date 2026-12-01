/**
 * Rename over a file that may be open. On Windows that fails (EPERM, EACCES,
 * EBUSY) while another thread, process, or virus scanner holds either file,
 * usually for a few milliseconds, so it is tried again for about a second.
 * Elsewhere these codes are a real answer, and the first one is thrown.
 */
import fs from "node:fs";
import fsp from "node:fs/promises";

const WAITS_MS = [5, 10, 20, 40, 80, 160, 320, 400];

function held(error: unknown): boolean {
  const code = (error as NodeJS.ErrnoException).code;
  return process.platform === "win32" && (code === "EPERM" || code === "EACCES" || code === "EBUSY");
}

export async function renameRetry(from: string, to: string): Promise<void> {
  for (let i = 0; ; i++) {
    try {
      return await fsp.rename(from, to);
    } catch (error) {
      if (i >= WAITS_MS.length || !held(error)) {
        throw error;
      }
      await new Promise((r) => setTimeout(r, WAITS_MS[i]));
    }
  }
}

export function renameRetrySync(from: string, to: string): void {
  for (let i = 0; ; i++) {
    try {
      fs.renameSync(from, to);
      return;
    } catch (error) {
      if (i >= WAITS_MS.length || !held(error)) {
        throw error;
      }
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, WAITS_MS[i]);
    }
  }
}
