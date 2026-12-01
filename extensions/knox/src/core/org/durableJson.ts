import fs from "node:fs";

import { renameRetrySync } from "../util/renameRetry";

/** fsynced, then renamed into place (0600). */
export function writeJsonDurable(file: string, value: unknown): void {
  const tmp = `${file}.tmp`;
  const fd = fs.openSync(tmp, "w", 0o600);
  try {
    fs.writeSync(fd, JSON.stringify(value));
    fs.fsyncSync(fd);
  } finally {
    fs.closeSync(fd);
  }
  renameRetrySync(tmp, file);
}
