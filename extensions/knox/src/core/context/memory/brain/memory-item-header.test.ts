/**
 * Item headers (docs/mem-impl.md, NEW-14).
 */
import fs from "fs";
import os from "os";
import path from "path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { itemHeader } from "./itemHeader.js";

describe("itemHeader", () => {
  const base = { src: "assistant", valid_from: "2026-12-01 10:00:00", recorded_at: "2026-12-01 10:00:00", created_at: "2026-12-01 10:00:00", slot_key: null };

  it("adds nothing to an assistant-written, undated, slotless memory", () => {
    expect(itemHeader(base as never)).toBe("");
  });

  it("names the user, a start that precedes the record, and the slot", () => {
    expect(itemHeader({ ...base, src: "user" } as never)).toBe(" (stated by the user)");
    expect(itemHeader({ ...base, valid_from: "2026-03-01 00:00:00" } as never)).toBe(" (since 2026-03-01)");
    expect(itemHeader({ ...base, src: "user", valid_from: "2026-03-01 00:00:00", slot_key: "project/package manager" } as never)).toBe(
      " (stated by the user; since 2026-03-01; about project/package manager)",
    );
    // Recorded a few minutes after it began is not a stated start.
    expect(itemHeader({ ...base, recorded_at: "2026-12-01 10:05:00" } as never)).toBe("");
  });
});

describe("in the prompt", () => {
  const testDir = path.join(os.tmpdir(), `brain-item-header-${Date.now()}`);
  let BrainManager: typeof import("./BrainManager.js").BrainManager;

  beforeAll(async () => {
    fs.mkdirSync(path.join(testDir, "memory"), { recursive: true });
    process.env.KNOX_GLOBAL_DIR = testDir;
    ({ BrainManager } = await import("./BrainManager.js"));
    const { BrainStore } = await import("./BrainStore.js");
    await BrainStore.get();
    await BrainStore.saveConfig("auto_extract_enabled", "false");
    await BrainManager.trackSession("ih", "headers", testDir);
    await BrainManager.store({ category: "decision", title: "Package manager", content: "This project uses pnpm as its package manager.", session_id: "ih", src: "user", slot: { subject: "project", attribute: "package manager", single: true } } as never);
    await BrainManager.store({ category: "fact", title: "Heron exporter", content: "The heron exporter writes parquet files.", session_id: "ih", src: "assistant" } as never);
  });

  afterAll(async () => {
    await (await import("./store/connection.js")).close();
    fs.rmSync(testDir, { recursive: true, force: true });
  });

  it("the user's slotted decision carries its header, the assistant's fact does not", async () => {
    const a = await BrainManager.buildContextDetailed("which package manager does this project use", "ih");
    expect(a.context).toMatch(/uses pnpm as its package manager\. \(stated by the user; about project\/package manager\)/);
    const b = await BrainManager.buildContextDetailed("what does the heron exporter write", "ih");
    expect(b.context).toContain("The heron exporter writes parquet files.");
    expect(b.context).not.toContain("parquet files. (");
  });
});
