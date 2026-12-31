/**
 * Citation verification (docs/mem-impl.md, NEW-19).
 */
import fs from "fs";
import os from "os";
import path from "path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { citeIsSupported } from "./citeCheck.js";

describe("citeIsSupported", () => {
  const title = "Rate limiter";
  const content = "The rate limiter uses a token bucket with a burst of forty requests.";

  it("an answer that uses the memory's words supports the cite", () => {
    expect(citeIsSupported("The limiter is a token bucket [mem:semantic:3], so bursts are fine.", title, content)).toBe(true);
  });

  it("a cite on an unrelated sentence does not", () => {
    expect(citeIsSupported("I renamed the variable as you asked [mem:semantic:3].", title, content)).toBe(false);
    expect(citeIsSupported("[mem:semantic:3]", title, content)).toBe(false);
  });

  it("a short memory needs one shared word", () => {
    expect(citeIsSupported("We use pnpm here [mem:semantic:4].", "", "Use pnpm.")).toBe(true);
    expect(citeIsSupported("Done [mem:semantic:4].", "", "Use pnpm.")).toBe(false);
  });
});

describe("in turn attribution", () => {
  const testDir = path.join(os.tmpdir(), `brain-cite-check-${Date.now()}`);
  let BrainStore: typeof import("./BrainStore.js").BrainStore;
  let record: typeof import("./attribution.js").recordTurnAttribution;

  const plant = async (title: string, content: string) => {
    const db = await BrainStore.get();
    const res = await db.run(
      `INSERT INTO brain_semantic (category, title, content, source_session_id, keywords, importance_score, valid_from, tier, src, recorded_at)
       VALUES ('fact', ?, ?, 'cv', '', 0.5, datetime('now'), 'hot', 'user', datetime('now'))`,
      [title, content],
    );
    return res.lastID!;
  };
  const counts = async (id: number) => {
    const db = await BrainStore.get();
    return (await db.get("SELECT helpful_count AS h, unhelpful_count AS u FROM brain_semantic WHERE id = ?", [id])) as { h: number; u: number };
  };

  beforeAll(async () => {
    fs.mkdirSync(path.join(testDir, "memory"), { recursive: true });
    process.env.KNOX_GLOBAL_DIR = testDir;
    ({ BrainStore } = await import("./BrainStore.js"));
    ({ recordTurnAttribution: record } = await import("./attribution.js"));
    const { BrainManager } = await import("./BrainManager.js");
    await BrainStore.get();
    await BrainStore.saveConfig("auto_extract_enabled", "false");
    await BrainManager.trackSession("cv", "cite check", testDir);
  });

  afterAll(async () => {
    await (await import("./store/connection.js")).close();
    fs.rmSync(testDir, { recursive: true, force: true });
  });

  it("a supported cite in a passing turn is credited; an unsupported one is not", async () => {
    const used = await plant("Rate limiter", "The rate limiter uses a token bucket with a burst of forty requests.");
    const dropped = await plant("Export format", "Exports are written as parquet files partitioned by day.");
    const item = (id: number) => ({ id, kind: "semantic" as const, mem_id: String(id), title: "", score: 0.03 });

    const result = await record(
      {
        message: "how does the limiter work",
        session_id: "cv",
        turn_id: "cv-1",
        turn_succeeded: true,
        assistant_message: `It is a token bucket with a burst of forty [mem:semantic:${used}]. Tests pass [mem:semantic:${dropped}].`,
      } as never,
      [item(used), item(dropped)] as never,
    );
    expect(result.cited).toBe(1);
    expect(result.unsupported_cites).toBe(1);
    expect((await counts(used)).h).toBe(1);
    expect((await counts(dropped)).h).toBe(0);

    const db = await BrainStore.get();
    const row = (await db.get("SELECT cited FROM brain_attribution WHERE turn_id = 'cv-1' AND mem_id = ?", [String(dropped)])) as { cited: number };
    expect(row.cited).toBe(0);
  });
});
