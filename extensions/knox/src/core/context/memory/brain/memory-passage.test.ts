/**
 * Passages (docs/mem-impl.md, NEW-13).
 */
import fs from "fs";
import os from "os";
import path from "path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { PASSAGE_MAX_CHARS, bestPassage, passageUnits } from "./passage.js";

const filler = (topic: string, n: number) =>
  Array.from({ length: n }, (_, i) => `Paragraph ${i} covers the ${topic} checklist item and who signs it off each quarter.`).join("\n\n");

const runbook = [
  filler("release", 10),
  "## Database failover\n\nPromote the replica with `pgctl promote`, then repoint the pgbouncer alias before restarting the workers.",
  filler("onboarding", 10),
].join("\n\n");

describe("bestPassage", () => {
  it("keeps a short memory whole", () => {
    expect(bestPassage("The API listens on port 8080.", "api port")).toBeNull();
  });

  it("returns the paragraphs that hold the question's words, within the size, with cut marks", () => {
    const p = bestPassage(runbook, "how do I promote the replica during failover")!;
    expect(p).not.toBeNull();
    expect(p.text).toContain("pgctl promote");
    expect(p.text).toContain("Database failover");
    expect(p.text.length).toBeLessThanOrEqual(PASSAGE_MAX_CHARS + 4);
    expect(p.text.startsWith("… ")).toBe(true);
    expect(p.text.endsWith(" …")).toBe(true);
    expect(p.of).toBe(runbook.length);
    expect(p.hits).toBeGreaterThanOrEqual(3);
  });

  it("falls back to the opening when nothing matches", () => {
    const p = bestPassage(runbook, "zebra crossing")!;
    expect(p.text.startsWith("Paragraph 0")).toBe(true);
    expect(p.hits).toBe(0);
  });

  it("cuts one very long paragraph at line or sentence ends", () => {
    const long = Array.from({ length: 80 }, (_, i) => `Sentence ${i} is here.`).join(" ");
    const units = passageUnits(long);
    expect(units.length).toBeGreaterThan(1);
    expect(units.every((u) => u.length <= PASSAGE_MAX_CHARS)).toBe(true);
    expect(units.join(" ").replace(/\s+/g, " ")).toBe(long);
  });
});

describe("in the prompt", () => {
  const testDir = path.join(os.tmpdir(), `brain-passage-${Date.now()}`);
  let BrainManager: typeof import("./BrainManager.js").BrainManager;

  beforeAll(async () => {
    fs.mkdirSync(path.join(testDir, "memory"), { recursive: true });
    process.env.KNOX_GLOBAL_DIR = testDir;
    ({ BrainManager } = await import("./BrainManager.js"));
    const { BrainStore } = await import("./BrainStore.js");
    await BrainStore.get();
    await BrainStore.saveConfig("auto_extract_enabled", "false");
    await BrainManager.trackSession("pg", "passages", testDir);
    await BrainManager.store({ category: "fact", title: "Operations runbook", content: runbook, session_id: "pg", src: "user" } as never);
    await BrainManager.store({ category: "workflow", title: "Failover drill steps", content: `To promote the replica during a database failover drill, do every step.\n\n${filler("failover drill", 22)}`, session_id: "pg", src: "user" } as never);
  });

  afterAll(async () => {
    await (await import("./store/connection.js")).close();
    fs.rmSync(testDir, { recursive: true, force: true });
  });

  it("a long fact gives its passage, a workflow stays whole", async () => {
    const built = await BrainManager.buildContextDetailed("promote the replica during database failover", "pg");
    expect(built.context).toContain("pgctl promote");
    expect(built.context).toContain(`[passage of a ${runbook.length}-character memory]`);
    expect(built.context).not.toContain("Paragraph 5 covers the onboarding");
    // Every step of the workflow is there.
    expect(built.context).toContain("Paragraph 21 covers the failover drill");
  });
});
