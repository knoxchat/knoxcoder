/**
 * Slots (docs/mem-impl.md, NEW-03).
 */
import fs from "fs";
import os from "os";
import path from "path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { detectSlot, parseSlot, slotKey } from "./slots.js";

const testDir = path.join(os.tmpdir(), `brain-slots-${Date.now()}`);

let BrainManager: typeof import("./BrainManager.js").BrainManager;
let BrainStore: typeof import("./BrainStore.js").BrainStore;

async function row(id: number): Promise<any> {
  const db = await BrainStore.get();
  return db.get("SELECT * FROM brain_semantic WHERE id = ?", [id]);
}

beforeAll(async () => {
  fs.mkdirSync(path.join(testDir, "memory"), { recursive: true });
  process.env.KNOX_GLOBAL_DIR = testDir;
  ({ BrainManager } = await import("./BrainManager.js"));
  ({ BrainStore } = await import("./BrainStore.js"));
  await BrainStore.get();
  await BrainStore.saveConfig("auto_extract_enabled", "false");
  await BrainStore.saveConfig("enable_knowledge_extraction", "false");
  await BrainManager.trackSession("sl-a", "A", path.join(testDir, "a"));
  await BrainManager.trackSession("sl-b", "B", path.join(testDir, "b"));
});

afterAll(async () => {
  await (await import("./store/connection.js")).close();
  fs.rmSync(testDir, { recursive: true, force: true });
});

describe("finding the slot of a fact", () => {
  it("names well-known single-valued coding attributes when a choice is stated", () => {
    expect(slotKey(detectSlot("decision", "Package manager", "This repository uses npm."))).toBe("project/package manager");
    expect(slotKey(detectSlot("preference", "Tooling", "We moved to pnpm last sprint."))).toBe("project/package manager");
    expect(slotKey(detectSlot("preference", "yarn not npm here", "always yarn add"))).toBe("project/package manager");
    expect(slotKey(detectSlot("decision", "Tests", "Unit tests use vitest."))).toBe("project/test framework");
    expect(slotKey(detectSlot("preference", "Style", "Indent with tabs."))).toBe("project/indent style");
    expect(slotKey(detectSlot("preference", "Language", "Please reply in Chinese."))).toBe("user/reply language");
  });

  it("stays silent for a fact that only mentions a tool, and for other categories", () => {
    expect(detectSlot("fact", "Audit", "npm audit found three issues in the lockfile.")).toBeNull();
    expect(detectSlot("decision", "Cache", "Product listings are cached in Redis for 60 seconds.")).toBeNull();
    expect(detectSlot("error_fix", "Install failure", "The fix was to use pnpm install --frozen-lockfile.")).toBeNull();
  });

  it("reads a slot a model wrote and rejects a malformed one", () => {
    expect(slotKey(parseSlot({ subject: "User", attribute: "City of residence", single: true }))).toBe("user/city of residence");
    expect(parseSlot({ subject: "", attribute: "x" })).toBeNull();
    expect(parseSlot("project/package manager")).toBeNull();
    expect(parseSlot({ subject: "project", attribute: "libraries", single: false })?.single).toBe(false);
  });
});

describe("a new value of a single-valued slot replaces the old one", () => {
  it("supersedes across wording and category, inside one project", async () => {
    const npm = await BrainStore.storeSemanticDeduped({
      category: "decision", title: "Installing dependencies", content: "This repository uses npm.", keywords: "npm", session_id: "sl-a", src: "user",
    });
    const otherProject = await BrainStore.storeSemanticDeduped({
      category: "decision", title: "Installing dependencies", content: "This repository uses npm.", keywords: "npm", session_id: "sl-b", src: "user",
    });
    // Shares almost no words with the first, and is filed under another category.
    const pnpm = await BrainStore.storeSemanticDeduped({
      category: "project_context", title: "Tooling change", content: "We moved to pnpm last sprint.", keywords: "pnpm", session_id: "sl-a", src: "user",
    });
    expect(pnpm.verdict?.action).toBe("SUPERSEDE");
    expect((await row(npm.id)).valid_to).not.toBeNull();
    expect((await row(pnpm.id)).slot_key).toBe("project/package manager");
    // The other project's choice is its own.
    expect((await row(otherProject.id)).valid_to).toBeNull();

    const db = await BrainStore.get();
    const link = (await db.get("SELECT new_id FROM brain_memory_supersessions WHERE old_id = ?", [npm.id])) as { new_id: number };
    expect(link.new_id).toBe(pnpm.id);
  });

  it("a tool or web page cannot replace the user's value", async () => {
    const stated = await BrainStore.storeSemanticDeduped({
      category: "preference", title: "Tests", content: "Unit tests use vitest.", keywords: "vitest", session_id: "sl-a", src: "user",
    });
    const scraped = await BrainStore.storeSemanticDeduped({
      category: "project_context", title: "Old README", content: "Tests run with jest only.", keywords: "jest", session_id: "sl-a", src: "external",
    });
    expect(scraped.verdict?.action).toBe("ADD");
    expect(scraped.verdict?.trustBlocked).toBe(true);
    expect((await row(stated.id)).valid_to).toBeNull();
  });

  it("values of a multi-valued slot coexist, and a slot named by the writer is used", async () => {
    const libs = { subject: "project", attribute: "http client libraries", single: false };
    const a = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "HTTP client", content: "The API client uses undici.", keywords: "undici", session_id: "sl-a", src: "user", slot: libs,
    });
    const b = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "Browser HTTP", content: "The web app uses ky for requests.", keywords: "ky", session_id: "sl-a", src: "user", slot: libs,
    });
    expect(b.verdict?.action).toBe("ADD");
    expect((await row(a.id)).valid_to).toBeNull();

    const city = { subject: "user", attribute: "city of residence", single: true };
    const oslo = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "Where I live", content: "I live in Oslo.", keywords: "oslo", session_id: "sl-a", src: "user", slot: city,
    });
    const berlin = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "Relocation", content: "Moved to Berlin in March.", keywords: "berlin", session_id: "sl-a", src: "user", slot: city,
    });
    expect(berlin.verdict?.action).toBe("SUPERSEDE");
    expect((await row(oslo.id)).valid_to).not.toBeNull();
  });

  it("the same value stated again is the same fact", async () => {
    const again = await BrainStore.storeSemanticDeduped({
      category: "project_context", title: "Tooling change", content: "We moved to pnpm last sprint.", keywords: "pnpm", session_id: "sl-a", src: "user",
    });
    expect(again.verdict?.action).toBe("NOOP");
  });
});
