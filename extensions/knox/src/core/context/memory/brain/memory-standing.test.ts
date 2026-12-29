/**
 * Standing context (docs/mem-impl.md, NEW-09).
 */
import fs from "fs";
import os from "os";
import path from "path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { STANDING_MAX, STANDING_TOKENS, standingPreferences } from "./channels/standing.js";

const testDir = path.join(os.tmpdir(), `brain-standing-${Date.now()}`);
const projectA = path.join(testDir, "a");
const projectB = path.join(testDir, "b");

let BrainManager: typeof import("./BrainManager.js").BrainManager;
let BrainStore: typeof import("./BrainStore.js").BrainStore;

beforeAll(async () => {
  fs.mkdirSync(path.join(testDir, "memory"), { recursive: true });
  fs.mkdirSync(projectA, { recursive: true });
  fs.mkdirSync(projectB, { recursive: true });
  process.env.KNOX_GLOBAL_DIR = testDir;
  ({ BrainManager } = await import("./BrainManager.js"));
  ({ BrainStore } = await import("./BrainStore.js"));
  await BrainStore.get();
  await BrainStore.saveConfig("auto_extract_enabled", "false");
  await BrainManager.trackSession("sa", "project a", projectA);
  await BrainManager.trackSession("sb", "project b", projectB);
});

afterAll(async () => {
  await (await import("./store/connection.js")).close();
  fs.rmSync(testDir, { recursive: true, force: true });
});

describe("standing preferences reach a prompt the question does not match", () => {
  it("a user preference is in the turn's context, a fact is not, and a search does not get it", async () => {
    await BrainManager.store({
      category: "preference",
      title: "Spelling",
      content: "Write prose in British English.",
      source_session_id: "sa",
      src: "user",
    } as never);
    await BrainManager.store({
      category: "fact",
      title: "Billing queue",
      content: "The billing worker reads the invoices queue.",
      source_session_id: "sa",
      src: "user",
    } as never);

    const turn = await BrainManager.buildContextDetailed("How do I reverse a linked list?", "sa");
    expect(turn.context).toContain("British English");
    expect(turn.context).toContain("[standing]");
    expect(turn.context).not.toContain("invoices queue");
    expect(turn.items.filter((i) => i.standing)).toHaveLength(1);

    // The other project gets it too: a preference about the user is global.
    const other = await BrainManager.buildContextDetailed("How do I reverse a linked list?", "sb");
    expect(other.context).toContain("British English");

    const { MemoryPipeline } = await import("./MemoryPipeline.js");
    const search = await MemoryPipeline.runPreTurn({ message: "How do I reverse a linked list?", session_id: "sa" });
    expect(search.context?.context ?? "").not.toContain("British English");
  });

  it("is not put in twice when the question does match it", async () => {
    const turn = await BrainManager.buildContextDetailed("Should prose use British English spelling?", "sa");
    expect(turn.context.split("Write prose in British English.").length - 1).toBe(1);
  });

  it("an uncited standing injection is not counted against the memory", async () => {
    const db = await BrainStore.get();
    const row = (await db.get("SELECT id, inject_count FROM brain_semantic WHERE title = 'Spelling'")) as { id: number; inject_count: number };
    await BrainManager.buildContextDetailed("Explain binary search.", "sa");
    const after = (await db.get("SELECT inject_count FROM brain_semantic WHERE id = ?", [row.id])) as { inject_count: number };
    expect(after.inject_count).toBe(row.inject_count);
  });

  it("leaves out tool-written, closed and other-project preferences", async () => {
    const db = await BrainStore.get();
    const scope = async (session: string) =>
      String(((await db.get("SELECT project_id FROM brain_sessions WHERE id = ?", [session])) as { project_id: string }).project_id);
    const plant = (title: string, content: string, extra: Record<string, unknown>) =>
      db.run(
        `INSERT INTO brain_semantic (category, title, content, source_session_id, keywords, importance_score, valid_from, valid_to, tier, src, recorded_at, scope_key, slot_key)
         VALUES ('preference', ?, ?, 'sa', '', 0.5, datetime('now'), ?, 'hot', ?, datetime('now'), ?, ?)`,
        [title, content, extra.valid_to ?? null, extra.src ?? "user", extra.scope ?? "", extra.slot ?? null],
      );
    await plant("From a tool", "Always reply in French.", { src: "tool" });
    await plant("Closed", "Use four spaces.", { valid_to: "2020-01-01 00:00:00" });
    await plant("Package manager", "This project uses pnpm.", { scope: await scope("sa"), slot: "project/package manager" });

    const inA = (await standingPreferences(db, await scope("sa"))).map((m) => m.title);
    const inB = (await standingPreferences(db, await scope("sb"))).map((m) => m.title);
    expect(inA).toEqual(expect.arrayContaining(["Spelling", "Package manager"]));
    expect(inA).not.toContain("From a tool");
    expect(inA).not.toContain("Closed");
    expect(inB).toContain("Spelling");
    expect(inB).not.toContain("Package manager");
  });

  it("is bounded in count and size", async () => {
    const db = await BrainStore.get();
    for (let i = 0; i < 12; i++) {
      await db.run(
        `INSERT INTO brain_semantic (category, title, content, source_session_id, keywords, importance_score, valid_from, tier, src, recorded_at, scope_key)
         VALUES ('preference', ?, ?, 'sa', '', 0.5, datetime('now'), 'hot', 'user', datetime('now'), '')`,
        [`Habit ${i}`, `Habit number ${i} is to keep functions short and named for what they return.`],
      );
    }
    const kept = await standingPreferences(db, "");
    expect(kept.length).toBeLessThanOrEqual(STANDING_MAX);
    const size = kept.reduce((n, m) => n + Math.ceil(`${m.title}: ${m.content}`.length / 4) + 8, 0);
    expect(size).toBeLessThanOrEqual(STANDING_TOKENS);
    expect(kept.map((m) => m.id)).toEqual([...kept.map((m) => m.id)].sort((a, b) => a - b));
  });
});
