/**
 * The change text of a checkpoint tree (ORG-189): a unified diff with
 * `diff --git` headers, so review, security rules, and hashing read it like a
 * git diff. A file that is not valid UTF-8 text is shown by the hashes of its
 * bytes, so the change's hash still covers it exactly.
 */

import { structuredPatch } from "diff";

import type { TreeChange, TreeStore } from "./treeStore";

/** Edits a line diff may take before the file is shown as replaced. */
const MAX_EDITS = 3_000;

/** The text of `bytes`, or undefined when text would not give the same bytes back. */
export function exactText(bytes: Buffer): string | undefined {
  if (bytes.includes(0)) {
    return undefined;
  }
  const text = bytes.toString("utf8");
  return Buffer.from(text, "utf8").equals(bytes) ? text : undefined;
}

const range = (start: number, lines: number) => (lines === 1 ? `${start}` : `${start},${lines}`);

function hunks(before: string, after: string): string[] {
  const patch = structuredPatch("a", "b", before, after, undefined, undefined, { context: 3, maxEditLength: MAX_EDITS });
  if (patch) {
    return patch.hunks.flatMap((h) => [`@@ -${range(h.oldStart, h.oldLines)} +${range(h.newStart, h.newLines)} @@`, ...h.lines]);
  }
  const body = (sign: string, text: string) => {
    if (!text) {
      return [];
    }
    const lines = text.split("\n");
    const open = lines.pop() !== "";
    const all = open ? text.split("\n") : lines;
    return [...all.map((l) => sign + l), ...(open ? ["\\ No newline at end of file"] : [])];
  };
  const count = (text: string) => (text === "" ? 0 : text.split("\n").length - (text.endsWith("\n") ? 1 : 0));
  const b = count(before);
  const a = count(after);
  return [`@@ -${range(b ? 1 : 0, b)} +${range(a ? 1 : 0, a)} @@`, ...body("-", before), ...body("+", after)];
}

export async function treePatch(store: TreeStore, changes: readonly TreeChange[]): Promise<string> {
  const out: string[] = [];
  for (const { path: p, before, after } of changes) {
    const mode = (e: { exec?: true }) => (e.exec ? "100755" : "100644");
    out.push(`diff --git a/${p} b/${p}`);
    if (!before) {
      out.push(`new file mode ${mode(after!)}`);
    } else if (!after) {
      out.push(`deleted file mode ${mode(before)}`);
    } else if (Boolean(before.exec) !== Boolean(after.exec)) {
      out.push(`old mode ${mode(before)}`, `new mode ${mode(after)}`);
    }
    if (before?.sha === after?.sha) {
      continue;
    }
    const b = before ? await store.read(before.sha) : undefined;
    const a = after ? await store.read(after.sha) : undefined;
    const bt = b ? exactText(b) : "";
    const at = a ? exactText(a) : "";
    if (bt === undefined || at === undefined) {
      out.push(`Binary files ${before ? `a/${p}` : "/dev/null"} and ${after ? `b/${p}` : "/dev/null"} differ`, `sha256 ${before?.sha ?? "-"} -> ${after?.sha ?? "-"}`);
      continue;
    }
    const body = hunks(bt, at);
    if (body.length) {
      out.push(`--- ${before ? `a/${p}` : "/dev/null"}`, `+++ ${after ? `b/${p}` : "/dev/null"}`, ...body);
    }
  }
  return out.length ? `${out.join("\n")}\n` : "";
}
