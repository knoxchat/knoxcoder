/**
 * Answers the user threw away (docs/mem-impl.md, NEW-18).
 */
import fs from "fs";
import os from "os";
import path from "path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

const testDir = path.join(os.tmpdir(), `brain-turn-void-${Date.now()}`);

let BrainManager: typeof import("./BrainManager.js").BrainManager;
let BrainStore: typeof import("./BrainStore.js").BrainStore;
let finalize: typeof import("./attribution.js").finalizePreviousAttribution;
let voids: typeof import("./turnVoid.js");

async function setup(session: string): Promise<{ id: number; counts: () => Promise<{ h: number; u: number }> }> {
  const db = await BrainStore.get();
  await BrainManager.trackSession(session, session, testDir);
  // Planted directly: near-identical facts would be merged by the write path.
  const planted = await db.run(
    `INSERT INTO brain_semantic (category, title, content, source_session_id, keywords, importance_score, valid_from, tier, src, recorded_at)
     VALUES ('fact', ?, ?, ?, '', 0.5, datetime('now'), 'hot', 'user', datetime('now'))`,
    [`${session} port`, `${session} service listens on port 9100`, session],
  );
  const id = planted.lastID!;
  await db.run(
    `INSERT INTO brain_attribution (turn_id, session_id, mem_type, mem_id, injected, cited, helpful, created_at)
     VALUES (?, ?, 'semantic', ?, 1, 1, NULL, datetime('now', '-2 minutes'))`,
    [`${session}-t1`, session, String(id)],
  );
  return {
    id,
    counts: async () =>
      (await db.get("SELECT helpful_count AS h, unhelpful_count AS u FROM brain_semantic WHERE id = ?", [id])) as { h: number; u: number },
  };
}

const say = (session: string, text: string) => BrainStore.addEpisodic(session, "user_message", "user", text, 10, 0.5, {});

beforeAll(async () => {
  fs.mkdirSync(path.join(testDir, "memory"), { recursive: true });
  process.env.KNOX_GLOBAL_DIR = testDir;
  ({ BrainManager } = await import("./BrainManager.js"));
  ({ BrainStore } = await import("./BrainStore.js"));
  ({ finalizePreviousAttribution: finalize } = await import("./attribution.js"));
  voids = await import("./turnVoid.js");
  await BrainStore.get();
  await BrainStore.saveConfig("auto_extract_enabled", "false");
});

afterAll(async () => {
  await (await import("./store/connection.js")).close();
  fs.rmSync(testDir, { recursive: true, force: true });
});

describe("the next message credits a cited memory only when the answer was kept", () => {
  it("an ordinary next message credits it", async () => {
    const m = await setup("kept");
    await say("kept", "add a healthcheck to the service");
    await say("kept", "ok, now add metrics as well");
    await finalize({ session_id: "kept", user_message: "ok, now add metrics as well" });
    expect(await m.counts()).toEqual({ h: 1, u: 0 });
  });

  it("a checkpoint restore voids the turn: no credit and no penalty", async () => {
    const m = await setup("restored");
    const db = await BrainStore.get();
    expect(await voids.voidLatestTurn(db, "restored", "checkpoint_restore")).toBe("restored-t1");
    await say("restored", "add a healthcheck to the service");
    await say("restored", "try a different approach please");
    await finalize({ session_id: "restored", user_message: "try a different approach please" });
    expect(await m.counts()).toEqual({ h: 0, u: 0 });
  });

  it("the same message sent again is a regenerate and voids the turn", async () => {
    const m = await setup("again");
    await say("again", "add a healthcheck to the service");
    await say("again", "add a healthcheck   to the service");
    await finalize({ session_id: "again", user_message: "add a healthcheck to the service" });
    const db = await BrainStore.get();
    expect(await m.counts()).toEqual({ h: 0, u: 0 });
    expect(await voids.turnVoidReason(db, "again-t1")).toBe("regenerated");
  });

  it("a correction in words still counts against a voided turn's memory", async () => {
    const m = await setup("wrong");
    const db = await BrainStore.get();
    await voids.voidLatestTurn(db, "wrong", "checkpoint_restore");
    await say("wrong", "that's wrong, the wrong service listens on port 9200");
    await finalize({ session_id: "wrong", user_message: "that's wrong, the wrong service listens on port 9200" });
    expect((await m.counts()).u).toBe(1);
  });

  it("there is nothing to void without an attributed turn, and deleting the conversation removes the record", async () => {
    const db = await BrainStore.get();
    await BrainManager.trackSession("empty", "empty", testDir);
    expect(await voids.voidLatestTurn(db, "empty", "checkpoint_restore")).toBeNull();
    expect(await voids.voidLatestTurn(db, "", "checkpoint_restore")).toBeNull();
    await BrainManager.deleteSession("restored");
    expect(await voids.turnVoidReason(db, "restored-t1")).toBeNull();
  });
});
