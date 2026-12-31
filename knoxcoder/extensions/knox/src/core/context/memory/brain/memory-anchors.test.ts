/**
 * Validity anchors (docs/mem-impl.md, NEW-01).
 */
import fs from "fs";
import os from "os";
import path from "path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { computeAnchors, definitionBlock, mentionedNames, mentionedPaths } from "./anchors.js";

const testDir = path.join(os.tmpdir(), `brain-anchors-${Date.now()}`);
const workspace = path.join(testDir, "ws");

let BrainManager: typeof import("./BrainManager.js").BrainManager;
let BrainStore: typeof import("./BrainStore.js").BrainStore;
let MemoryPipeline: typeof import("./MemoryPipeline.js").MemoryPipeline;

function write(rel: string, text: string): void {
  const full = path.join(workspace, rel);
  fs.mkdirSync(path.dirname(full), { recursive: true });
  fs.writeFileSync(full, text);
}

const HTTP_TS = `import { sleep } from "./sleep";

export async function fetchWithRetry(url: string): Promise<Response> {
  for (let attempt = 0; attempt < 3; attempt++) {
    const res = await fetch(url);
    if (res.ok) {
      return res;
    }
    await sleep(200 * 2 ** attempt);
  }
  throw new Error("gave up");
}

export function buildHeaders(token: string) {
  return { authorization: token };
}
`;

beforeAll(async () => {
  fs.mkdirSync(path.join(testDir, "memory"), { recursive: true });
  process.env.KNOX_GLOBAL_DIR = testDir;
  ({ BrainManager } = await import("./BrainManager.js"));
  ({ BrainStore } = await import("./BrainStore.js"));
  ({ MemoryPipeline } = await import("./MemoryPipeline.js"));
  await BrainStore.get();
  await BrainStore.saveConfig("auto_extract_enabled", "false");
  await BrainStore.saveConfig("enable_knowledge_extraction", "false");
  write("src/net/http.ts", HTTP_TS);
  await BrainManager.trackSession("anchor-s", "anchors", workspace);
});

afterAll(async () => {
  await (await import("./store/connection.js")).close();
  fs.rmSync(testDir, { recursive: true, force: true });
});

describe("finding what a memory is about", () => {
  it("reads paths and names from the text", () => {
    const text = "fetchWithRetry in src/net/http.ts retries three times; see also `buildHeaders` and parse_config_file.";
    expect(mentionedPaths(text)).toEqual(["src/net/http.ts"]);
    expect(mentionedNames(text)).toEqual(expect.arrayContaining(["fetchWithRetry", "buildHeaders", "parse_config_file"]));
    expect(mentionedPaths("go up ../secrets/key.pem and http://example.com/a/b.html")).toEqual([]);
  });

  it("cuts a definition out of TypeScript, Python and Rust", () => {
    const ts = definitionBlock(HTTP_TS, "fetchWithRetry")!;
    expect(ts.startsWith("export async function fetchWithRetry")).toBe(true);
    expect(ts.trimEnd().endsWith("}")).toBe(true);
    expect(ts).toContain('throw new Error("gave up")');
    expect(ts).not.toContain("buildHeaders");

    const py = "import os\n\ndef load_env(path):\n    data = {}\n    for line in open(path):\n        data[line] = 1\n    return data\n\ndef other():\n    return 2\n";
    const block = definitionBlock(py, "load_env")!;
    expect(block).toContain("return data");
    expect(block).not.toContain("other");

    const rs = "pub fn retry(n: u32) -> u32 {\n    n + 1\n}\n\nfn helper() {}\n";
    expect(definitionBlock(rs, "retry")).toBe("pub fn retry(n: u32) -> u32 {\n    n + 1\n}");

    const arrow = "export const toCents = (amount: number) => Math.round(amount * 100);\nconst x = 1;\n";
    expect(definitionBlock(arrow, "toCents")).toBe("export const toCents = (amount: number) => Math.round(amount * 100);");
    expect(definitionBlock(HTTP_TS, "notDefinedHere")).toBeUndefined();
  });

  it("anchors to the definition when the file defines a named thing, else to the file", () => {
    const symbol = computeAnchors("fetchWithRetry in src/net/http.ts retries three times.", workspace);
    expect(symbol.map((a) => [a.kind, a.ref])).toEqual([["symbol", "src/net/http.ts#fetchWithRetry"]]);
    const file = computeAnchors("src/net/http.ts holds every outbound call.", workspace);
    expect(file.map((a) => [a.kind, a.ref])).toEqual([["file", "src/net/http.ts"]]);
    expect(computeAnchors("src/missing/file.ts does things.", workspace)).toEqual([]);
  });
});

describe("a memory about code follows the code", () => {
  async function anchorsOf(id: number) {
    const db = await BrainStore.get();
    return (await db.all("SELECT kind, ref, version, stale_at FROM brain_memory_anchors WHERE memory_id = ?", [id])) as Array<{
      kind: string;
      ref: string;
      version: string;
      stale_at: string | null;
    }>;
  }

  async function block(message: string): Promise<string> {
    const result = await MemoryPipeline.runPreTurn({ message, session_id: "anchor-s", ephemeral: true });
    return result.context?.context ?? "";
  }

  it("is anchored when stored, unchanged while the definition is, noted after it changes, fresh again when restated", async () => {
    const stored = await BrainStore.storeSemanticDeduped({
      category: "fact",
      title: "fetchWithRetry attempts",
      content: "fetchWithRetry in src/net/http.ts retries three times with exponential delays.",
      keywords: "fetchWithRetry, retry",
      session_id: "anchor-s",
      src: "user",
    });
    const before = await anchorsOf(stored.id);
    expect(before.map((a) => a.ref)).toEqual(["src/net/http.ts#fetchWithRetry"]);

    const question = "how many times does fetchWithRetry retry";
    const clean = await block(question);
    expect(clean).toContain(`[mem:semantic:${stored.id}]`);
    expect(clean).not.toContain("earlier version");

    // An edit elsewhere in the file does not touch this definition.
    write("src/net/http.ts", HTTP_TS.replace("return { authorization: token };", "return { authorization: `Bearer ${token}` };"));
    expect(await block(question)).not.toContain("earlier version");

    // The function itself changes.
    write("src/net/http.ts", HTTP_TS.replace("attempt < 3", "attempt < 5"));
    const stale = await block(question);
    expect(stale).toContain(`[mem:semantic:${stored.id}]`);
    expect(stale).toContain("written against an earlier version of src/net/http.ts#fetchWithRetry");
    expect((await anchorsOf(stored.id))[0].stale_at).not.toBeNull();

    // The same fact stored again is an observation of the code as it is now.
    await BrainStore.storeSemanticDeduped({
      category: "fact",
      title: "fetchWithRetry attempts",
      content: "fetchWithRetry in src/net/http.ts retries three times with exponential delays.",
      keywords: "fetchWithRetry, retry",
      session_id: "anchor-s",
      src: "user",
    });
    const fresh = await anchorsOf(stored.id);
    expect(fresh[0].stale_at).toBeNull();
    expect(fresh[0].version).not.toBe(before[0].version);
    expect(await block(question)).not.toContain("earlier version");
  });

  it("is closed when the file it was about is gone, and its anchors go with an erase", async () => {
    write("src/legacy/report.ts", "export function buildLegacyReport() {\n  return 1;\n}\n");
    const stored = await BrainStore.storeSemanticDeduped({
      category: "fact",
      title: "Legacy report builder",
      content: "buildLegacyReport in src/legacy/report.ts still feeds the finance export.",
      keywords: "buildLegacyReport, finance",
      session_id: "anchor-s",
      src: "user",
    });
    expect(await anchorsOf(stored.id)).toHaveLength(1);
    expect(await block("what feeds the finance export, buildLegacyReport?")).toContain(`[mem:semantic:${stored.id}]`);

    fs.rmSync(path.join(workspace, "src/legacy/report.ts"));
    expect(await block("what feeds the finance export, buildLegacyReport?")).not.toContain(`[mem:semantic:${stored.id}]`);
    const db = await BrainStore.get();
    const row = (await db.get("SELECT valid_to, closed_at, tombstoned_at, content FROM brain_semantic WHERE id = ?", [stored.id])) as {
      valid_to: string | null;
      closed_at: string | null;
      tombstoned_at: string | null;
      content: string;
    };
    // Closed like a superseded fact: still in history, not erased.
    expect(row.valid_to).not.toBeNull();
    expect(row.closed_at).not.toBeNull();
    expect(row.tombstoned_at).toBeNull();
    expect(row.content).toContain("buildLegacyReport");

    const { eraseMemories } = await import("./store/erasure.js");
    await eraseMemories("semantic", [stored.id], "test");
    expect(await anchorsOf(stored.id)).toHaveLength(0);
  });

  it("a memory that names no file of the workspace has no anchors and is never noted", async () => {
    const stored = await BrainStore.storeSemanticDeduped({
      category: "preference",
      title: "Package manager",
      content: "Use pnpm in this repository, never npm.",
      keywords: "pnpm",
      session_id: "anchor-s",
      src: "user",
    });
    expect(await anchorsOf(stored.id)).toHaveLength(0);
  });
});
