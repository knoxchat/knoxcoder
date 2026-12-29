/**
 * Code-aware entities and edge evidence (docs/mem-impl.md, NEW-05).
 */
import fs from "fs";
import os from "os";
import path from "path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { KnowledgeGraph, scanDefinitions } from "./KnowledgeGraph.js";

const testDir = path.join(os.tmpdir(), `brain-code-entities-${Date.now()}`);

let BrainManager: typeof import("./BrainManager.js").BrainManager;
let BrainStore: typeof import("./BrainStore.js").BrainStore;

beforeAll(async () => {
  fs.mkdirSync(path.join(testDir, "memory"), { recursive: true });
  process.env.KNOX_GLOBAL_DIR = testDir;
  ({ BrainManager } = await import("./BrainManager.js"));
  ({ BrainStore } = await import("./BrainStore.js"));
  await BrainStore.get();
  await BrainStore.saveConfig("auto_extract_enabled", "false");
  await BrainManager.trackSession("ce", "code entities", testDir);
});

afterAll(async () => {
  await (await import("./store/connection.js")).close();
  fs.rmSync(testDir, { recursive: true, force: true });
});

describe("names that code defines", () => {
  it("finds definitions in the common languages, plain names included", () => {
    const code = [
      "export async function fetchWithRetry(url: string) {",
      "def retry(times):",
      "pub fn backoff(attempt: u32) -> u64 {",
      "func (s *Server) Serve(ctx context.Context) error {",
      "export const toCents = (amount: number) => Math.round(amount * 100);",
      "class Ledger extends Base {",
      "export interface RetryPolicy {",
      "pub struct Limiter {",
      "impl Display for Limiter {",
      "type Store struct {",
      "  const local = compute();",
      "if (ready) {",
    ].join("\n");
    const found = scanDefinitions(code).map((d) => `${d.kind}:${d.name}`);
    expect(found).toEqual(
      expect.arrayContaining([
        "function:fetchWithRetry",
        "function:retry",
        "function:backoff",
        "function:Serve",
        "function:toCents",
        "class:Ledger",
        "class:RetryPolicy",
        "class:Limiter",
        "class:Store",
      ]),
    );
    expect(found).not.toContain("function:local");
    expect(found).not.toContain("function:if");
  });

  it("prose does not become function entities, identifiers and backticked calls do", () => {
    const names = (text: string) =>
      KnowledgeGraph.extractEntitiesFromText(text).filter((e) => e.entity_type === "function").map((e) => e.name);
    expect(names("The results (see below) differ, and the note (again) says so. We then call (roughly) the API.")).toEqual([]);
    expect(names("Call fetchWithRetry(url) and then parse_config(path); `retry()` is the entry point.")).toEqual(
      expect.arrayContaining(["fetchWithRetry", "parse_config", "retry"]),
    );
    // A plain name is an entity when code defines it.
    expect(names("fn retry(n: u32) -> u32 {\n    n + 1\n}")).toContain("retry");
  });
});

describe("an edge goes with the memory that showed it", () => {
  it("is deleted when its last evidence is forgotten, and kept while another memory shows it", async () => {
    const db = await BrainStore.get();
    const first = await BrainStore.addEpisodic("ce", "user_message", "user", "QuailRouter forwards to HeronStore on every write.", 10, 0.5, {});
    const second = await BrainStore.addEpisodic("ce", "user_message", "user", "HeronStore is behind QuailRouter in staging as well.", 10, 0.5, {});
    await KnowledgeGraph.extractAndStore("QuailRouter forwards to HeronStore on every write.", { type: "episodic", id: first });
    await KnowledgeGraph.extractAndStore("HeronStore is behind QuailRouter in staging as well.", { type: "episodic", id: second });

    const edges = async () =>
      (await db.all(
        `SELECT e.id FROM brain_graph_edges e
           JOIN brain_entities a ON a.id = e.source_entity_id
           JOIN brain_entities b ON b.id = e.target_entity_id
          WHERE (a.name = 'QuailRouter' AND b.name = 'HeronStore') OR (a.name = 'HeronStore' AND b.name = 'QuailRouter')`,
      )) as Array<{ id: number }>;
    const before = await edges();
    expect(before).toHaveLength(1);
    const evidence = (await db.all("SELECT mem_id FROM brain_edge_evidence WHERE edge_id = ? ORDER BY mem_id", [before[0].id])) as Array<{ mem_id: number }>;
    expect(evidence.map((e) => e.mem_id)).toEqual([first, second]);

    const { eraseMemories } = await import("./store/erasure.js");
    await eraseMemories("episodic", [first], "user forget");
    expect(await edges()).toHaveLength(1);
    await eraseMemories("episodic", [second], "user forget");
    expect(await edges()).toHaveLength(0);
  });
});
