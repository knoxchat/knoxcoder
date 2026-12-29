/**
 * Timeline channel (docs/mem-impl.md, NEW-10).
 */
import fs from "fs";
import os from "os";
import path from "path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { asksForTimeline, recentConversations } from "./channels/timeline.js";

const testDir = path.join(os.tmpdir(), `brain-timeline-${Date.now()}`);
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
  const db = await BrainStore.get();
  await BrainStore.saveConfig("auto_extract_enabled", "false");
  const session = async (id: string, title: string, dir: string, at: string, summary: string | null, turns: string[]) => {
    await BrainManager.trackSession(id, title, dir);
    for (const t of turns) await BrainStore.addEpisodic(id, "user_message", "user", t, 10, 0.5, {});
    await db.run("UPDATE brain_sessions SET updated_at = ?, summary = ?, message_count = ? WHERE id = ?", [at, summary, turns.length, id]);
  };
  await session("a-old", "Importer cleanup", projectA, "2026-12-01 10:00:00", "Removed the legacy CSV importer.", ["drop the csv importer"]);
  await session("a-mid", "Rate limiter", projectA, "2026-12-10 10:00:00", "Moved the rate limiter to a token bucket; tests for burst still failing.", ["switch limiter"]);
  await session("a-new", "Flaky upload test", projectA, "2026-12-20 10:00:00", null, ["the upload test fails one run in five", "try pinning the clock"]);
  await session("b-new", "Other project", projectB, "2026-12-25 10:00:00", "Renamed the billing tables.", ["rename tables"]);
  await session("a-empty", "Empty", projectA, "2026-12-26 10:00:00", null, []);
  await BrainManager.trackSession("a-now", "Current", projectA);
});

afterAll(async () => {
  await (await import("./store/connection.js")).close();
  fs.rmSync(testDir, { recursive: true, force: true });
});

describe("asksForTimeline", () => {
  it("recognises questions about what happened before", () => {
    for (const q of [
      "Where did we leave off?",
      "what were we working on last time",
      "Let's pick up where we stopped",
      "continue from yesterday",
      "What did we decide in the previous session?",
      "继续上次的工作",
      "我们昨天做了什么",
    ]) {
      expect(asksForTimeline(q), q).toBe(true);
    }
  });

  it("leaves ordinary questions alone", () => {
    for (const q of ["How does the rate limiter work?", "Fix the upload test", "Pick a name for the last column", ""]) {
      expect(asksForTimeline(q), q).toBe(false);
    }
  });
});

describe("recentConversations", () => {
  it("returns this project's latest conversations, summary first, else the user's last messages", async () => {
    const db = await BrainStore.get();
    const { getProjectSessionIds } = await import("./projectScope.js");
    const entries = await recentConversations(db, "a-now", await getProjectSessionIds("a-now"));
    expect(entries.map((e) => e.session_id)).toEqual(["a-new", "a-mid"]);
    expect(entries[0].from).toBe("turns");
    expect(entries[0].text).toBe("- the upload test fails one run in five\n- try pinning the clock");
    expect(entries[1].from).toBe("summary");
  });
});

describe("the prompt for a question that names no topic", () => {
  it("holds the earlier conversations of this project and not another project's", async () => {
    const built = await BrainManager.buildContextDetailed("Where did we leave off?", "a-now");
    expect(built.context).toContain("Earlier conversations in this project");
    expect(built.context).toContain("try pinning the clock");
    expect(built.context).toContain("token bucket");
    expect(built.context).not.toContain("billing tables");
    expect(built.context.indexOf("Flaky upload test")).toBeLessThan(built.context.indexOf("Rate limiter"));
  });

  it("an ordinary question does not get them", async () => {
    const built = await BrainManager.buildContextDetailed("Explain binary search.", "a-now");
    expect(built.context).not.toContain("Earlier conversations in this project");
  });
});
