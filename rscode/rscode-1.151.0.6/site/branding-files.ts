import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";

import { zipSync } from "fflate";

import { archive, collections } from "./src/branding.ts";

// Vite serves these files in development and copies them into the static site.
export function brandingFiles() {
  const root = ".tanstack/public";
  const dir = join(root, "downloads");
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
  const files: Record<string, Uint8Array> = {};
  for (const collection of collections) {
    for (const item of collection.items) {
      for (const [source] of item.files) {
        const name = basename(source);
        const data = readFileSync(join("../port", source));
        files[name] = data;
        writeFileSync(join(dir, name), data);
      }
    }
  }
  writeFileSync(join(dir, archive), zipSync(files, { level: 1 }));
  return root;
}
