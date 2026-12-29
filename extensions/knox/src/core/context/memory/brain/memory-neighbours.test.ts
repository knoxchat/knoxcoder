/**
 * Adjacent turns (docs/mem-impl.md, NEW-08).
 */
import fs from "fs";
import os from "os";
import path from "path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { NEIGHBOUR_HITS, NEIGHBOUR_SNIPPET_CHARS, neighbourLines, neighbourSnippet, turnNeighbours } from "./neighbours.js";

const testDir = path.join(os.tmpdir(), `brain-neighbours-${Date.now()}`);

let BrainManager: typeof import("./BrainManager.js").BrainManager;
let BrainStore: typeof import("./BrainStore.js").BrainStore;

const add = (session: string, role: string, content: string, type = role === "user" ? "user_message" : "assistant_message") =>
  BrainStore.addEpisodic(session, type as never, role as never, content, 10, 0.6, {});

beforeAll(async () => {
  fs.mkdirSync(path.join(testDir, "memory"), { recursive: true });
  process.env.KNOX_GLOBAL_DIR = testDir;
  ({ BrainManager } = await import("./BrainManager.js"));
  ({ BrainStore } = await import("./BrainStore.js"));
  await BrainStore.get();
  await BrainStore.saveConfig("auto_extract_enabled", "false");
  await BrainManager.trackSession("old", "earlier conversation", testDir);
  await BrainManager.trackSession("now", "current conversation", testDir);
});

afterAll(async () => {
  await (await import("./store/connection.js")).close();
  fs.rmSync(testDir, { recursive: true, force: true });
});

describe("turnNeighbours", () => {
  it("returns the user or assistant turn on each side, skipping tool events and other conversations", async () => {
    const db = await BrainStore.get();
    const before = await add("old", "assistant", "Earlier I listed the three importers.");
    const hit = await add("old", "user", "Why does the zebrafish importer skip blank rows?");
    await add("old", "tool", "read_file importer.ts", "tool_result");
    await add("now", "user", "A turn of another conversation in between.");
    const after = await add("old", "assistant", "Because the header detector treats an empty line as the end of the table.");

    const map = await turnNeighbours(db, [{ id: hit, session_id: "old" }]);
    expect(map.get(hit)?.before?.id).toBe(before);
    expect(map.get(hit)?.after?.id).toBe(after);
    const lines = neighbourLines(map.get(hit));
    expect(lines).toContain("(turn before, assistant) Earlier I listed");
    expect(lines).toContain("(turn after, assistant) Because the header detector");
  });

  it("does not repeat a turn that is itself recalled, skips erased turns, and stops after the best hits", async () => {
    const db = await BrainStore.get();
    const q = await add("old", "user", "What is the pangolin cache lifetime?");
    const a = await add("old", "assistant", "Ninety seconds, set in cache.toml.");
    const both = await turnNeighbours(db, [{ id: q, session_id: "old" }, { id: a, session_id: "old" }]);
    expect(both.get(q)?.after).toBeUndefined();
    expect(both.get(a)?.before).toBeUndefined();

    await db.run("UPDATE brain_episodic SET tombstoned_at = datetime('now') WHERE id = ?", [a]);
    expect((await turnNeighbours(db, [{ id: q, session_id: "old" }])).get(q)?.after).toBeUndefined();

    const many: Array<{ id: number; session_id: string }> = [];
    for (let i = 0; i < NEIGHBOUR_HITS + 2; i++) {
      many.push({ id: await add("old", "user", `Question ${i} about the okapi queue.`), session_id: "old" });
      await add("old", "assistant", `Answer ${i} about the okapi queue.`);
    }
    const map = await turnNeighbours(db, many);
    expect([...map.keys()].every((id) => many.slice(0, NEIGHBOUR_HITS).some((h) => h.id === id))).toBe(true);
  });

  it("shortens a long neighbour", () => {
    expect(neighbourSnippet("x ".repeat(500)).length).toBeLessThanOrEqual(NEIGHBOUR_SNIPPET_CHARS);
  });
});

describe("a recalled question brings its answer into the prompt", () => {
  it("the next turn shares no word with the question and is still there", async () => {
    await add("old", "user", "Why does the axolotl exporter drop trailing commas?");
    await add("old", "assistant", "It normalises every line through the strict tokenizer before writing.");
    const built = await BrainManager.buildContextDetailed("axolotl exporter trailing commas", "now");
    expect(built.context).toContain("axolotl exporter");
    expect(built.context).toContain("strict tokenizer");
    expect(built.context).toContain("(turn after, assistant)");
  });
});
