/**
 * Learning-loop repairs (docs/mem-impl.md, FIX-33 … FIX-39).
 */
import fs from "fs";
import os from "os";
import path from "path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { inferTurnOutcome } from "./attribution.js";
import { buildCalibrationSamples, UNCITED_SAMPLE_WEIGHT } from "./calibration.js";
import { buildFsrsEvents } from "./refit.js";

const testDir = path.join(os.tmpdir(), `brain-fix-learning-${Date.now()}`);

let BrainManager: typeof import("./BrainManager.js").BrainManager;
let BrainStore: typeof import("./BrainStore.js").BrainStore;
let MemoryPipeline: typeof import("./MemoryPipeline.js").MemoryPipeline;

beforeAll(async () => {
  fs.mkdirSync(path.join(testDir, "memory"), { recursive: true });
  process.env.KNOX_GLOBAL_DIR = testDir;
  ({ BrainManager } = await import("./BrainManager.js"));
  ({ BrainStore } = await import("./BrainStore.js"));
  ({ MemoryPipeline } = await import("./MemoryPipeline.js"));
  await BrainStore.get();
  await BrainStore.saveConfig("auto_extract_enabled", "false");
  await BrainStore.saveConfig("enable_knowledge_extraction", "false");
  await BrainStore.saveConfig("llm_post_action_memory_enabled", "false");
});

afterAll(async () => {
  await (await import("./store/connection.js")).close();
  fs.rmSync(testDir, { recursive: true, force: true });
});

describe("FIX-33 the forgetting clock restarts on a credited use", () => {
  it("a helpful use sets the last useful access; a second one a minute later adds almost nothing", async () => {
    await BrainManager.trackSession("learn-a", "A", testDir);
    const id = await BrainManager.store({
      category: "fact",
      title: "okapi cache key",
      content: "okapi cache keys are prefixed with the tenant id",
      keywords: "okapi, cache",
      session_id: "learn-a",
    });
    const db = await BrainStore.get();
    // Learned 30 days ago and not used since.
    await db.run(
      "UPDATE brain_semantic SET created_at = datetime('now', '-30 days'), last_accessed_at = datetime('now', '-30 days') WHERE id = ?",
      [id],
    );
    const before = (await db.get("SELECT stability, last_accessed_at FROM brain_semantic WHERE id = ?", [id])) as {
      stability: number;
      last_accessed_at: string;
    };

    const now = Date.now();
    await BrainStore.applyMemoryFsrs("semantic", id, "helpful", now);
    const first = (await db.get("SELECT stability, last_accessed_at FROM brain_semantic WHERE id = ?", [id])) as {
      stability: number;
      last_accessed_at: string;
    };
    expect(first.stability).toBeGreaterThan(before.stability * 1.5);
    expect(first.last_accessed_at).not.toBe(before.last_accessed_at);
    expect(Math.abs(new Date(`${first.last_accessed_at}Z`).getTime() - now)).toBeLessThan(5_000);

    await BrainStore.applyMemoryFsrs("semantic", id, "helpful", now + 60_000);
    const second = (await db.get("SELECT stability FROM brain_semantic WHERE id = ?", [id])) as { stability: number };
    // R is about 1 one minute after a credited use: the spacing effect.
    expect(second.stability / first.stability).toBeLessThan(1.01);
  });

  it("an episodic turn keeps its own last useful access", async () => {
    await BrainManager.recordMessage("learn-a", "user", "the okapi importer needs the --batch flag for large tenants");
    const db = await BrainStore.get();
    const turn = (await db.get(
      "SELECT id, last_accessed_at FROM brain_episodic WHERE content LIKE '%okapi importer%' ORDER BY id DESC LIMIT 1",
    )) as { id: number; last_accessed_at: string | null };
    expect(turn.last_accessed_at).toBeNull();
    await BrainStore.applyMemoryFsrs("episodic", turn.id, "helpful");
    const after = (await db.get("SELECT last_accessed_at FROM brain_episodic WHERE id = ?", [turn.id])) as {
      last_accessed_at: string | null;
    };
    expect(after.last_accessed_at).not.toBeNull();
    // A harmful use does not restart the clock.
    await db.run("UPDATE brain_episodic SET last_accessed_at = '2020-01-01 00:00:00' WHERE id = ?", [turn.id]);
    await BrainStore.applyMemoryFsrs("episodic", turn.id, "harmful");
    const harmed = (await db.get("SELECT last_accessed_at FROM brain_episodic WHERE id = ?", [turn.id])) as {
      last_accessed_at: string;
    };
    expect(harmed.last_accessed_at).toBe("2020-01-01 00:00:00");
  });
});

describe("FIX-34 what settles a turn", () => {
  it("a failed read or a cancelled tool does not fail the turn", () => {
    expect(inferTurnOutcome({ toolSummary: "- builtin_read_file fail\n- builtin_edit_file ok" })).toBe("unknown");
    expect(inferTurnOutcome({ toolSummary: "- builtin_run_terminal_command fail" })).toBe("unknown");
  });

  it("a verification tool decides, and the last run wins", () => {
    expect(inferTurnOutcome({ toolSummary: "- builtin_build fail" })).toBe("failed");
    expect(inferTurnOutcome({ toolSummary: "- builtin_build fail\n- builtin_edit_file ok\n- builtin_build ok" })).toBe("succeeded");
    expect(inferTurnOutcome({ toolSummary: "- builtin_build ok\n- builtin_generate_tests fail" })).toBe("failed");
  });

  it("prose is read by its last verdict, and the tool outranks it", () => {
    expect(inferTurnOutcome({ assistantMessage: "The tests failed on the first run. I fixed the import and now all tests pass." })).toBe("succeeded");
    expect(inferTurnOutcome({ assistantMessage: "All tests passed before; after the rebase the build failed." })).toBe("failed");
    expect(inferTurnOutcome({ assistantMessage: "tests passed", toolSummary: "- builtin_build fail" })).toBe("failed");
    expect(inferTurnOutcome({ assistantMessage: "Renamed the helper." })).toBe("unknown");
    expect(inferTurnOutcome({ turnSucceeded: true, toolSummary: "- builtin_build fail" })).toBe("succeeded");
  });
});

function row(over: Record<string, unknown>) {
  return {
    id: 1,
    turn_id: "t",
    session_id: "s",
    mem_type: "semantic",
    mem_id: "1",
    injected: 1,
    cited: 0,
    helpful: null,
    channel: "lexical",
    score: 0.02,
    source: "turn",
    propensity: null,
    scope_key: "",
    features: null,
    created_at: null,
    ...over,
  } as never;
}

describe("FIX-35 uncited is weak evidence, not a failure", () => {
  it("calibration weighs an uncited injection at ω", () => {
    const samples = buildCalibrationSamples([
      row({ id: 1, turn_id: "a", cited: 1, helpful: 1 }),
      row({ id: 2, turn_id: "b", cited: 1, helpful: 0 }),
      row({ id: 3, turn_id: "c", cited: 0, helpful: null }),
    ]);
    expect(samples.map((s) => [s.y, s.w])).toEqual([
      [1, 1],
      [0, 1],
      [0, UNCITED_SAMPLE_WEIGHT],
    ]);
  });

  it("the forgetting fit scores uses only", () => {
    const day = 86_400_000;
    const at = (n: number) => new Date(Date.UTC(2026, 0, 1) + n * day).toISOString();
    const events = buildFsrsEvents([
      row({ id: 1, turn_id: "a", cited: 1, helpful: 1, created_at: at(0) }),
      row({ id: 2, turn_id: "b", cited: 0, helpful: null, created_at: at(5) }),
      row({ id: 3, turn_id: "c", cited: 1, helpful: 1, created_at: at(9) }),
      row({ id: 4, turn_id: "d", cited: 1, helpful: 0, created_at: at(20) }),
    ]);
    const scored = events.filter((e) => e.w > 0).map((e) => e.outcome);
    expect(scored).toEqual(["helpful", "harmful"]);
    expect(events.find((e) => e.outcome === "unused")?.w).toBe(0);
  });

  it("a map with too few helpful injections is not used", async () => {
    const { refitCalibration, loadCalibration, CALIBRATION_MIN_POSITIVES } = await import("./calibration.js");
    const db = await BrainStore.get();
    await db.exec("DELETE FROM brain_attribution");
    // 60 injections, 3 of them cited and helpful: a model that rarely cites.
    for (let i = 0; i < 60; i++) {
      await db.run(
        "INSERT INTO brain_attribution (turn_id, session_id, mem_type, mem_id, injected, cited, helpful, score) VALUES (?, 'learn-a', 'semantic', ?, 1, ?, ?, ?)",
        [`cal-${i}`, String(i + 1), i < 3 ? 1 : 0, i < 3 ? 1 : null, 0.01 + i * 0.0001],
      );
    }
    const refit = await refitCalibration(db as never);
    expect(refit.global_n).toBe(0);
    expect((await loadCalibration(db as never, "", 200)).mode).toBe("cold");

    for (let i = 0; i < CALIBRATION_MIN_POSITIVES; i++) {
      await db.run(
        "INSERT INTO brain_attribution (turn_id, session_id, mem_type, mem_id, injected, cited, helpful, score) VALUES (?, 'learn-a', 'semantic', ?, 1, 1, 1, ?)",
        [`cal-pos-${i}`, String(i + 100), 0.03],
      );
    }
    expect((await refitCalibration(db as never)).global_n).toBeGreaterThan(0);
    await db.exec("DELETE FROM brain_attribution");
    await db.exec("DELETE FROM brain_calibration");
  });
});

describe("FIX-36 / FIX-07 who is charged for an uncited injection", () => {
  const item = (id: number, over: Record<string, unknown> = {}) =>
    ({ id, kind: "semantic", title: `m${id}`, reason: "test", score: 0.02, ...over }) as never;

  async function unhelpful(id: number): Promise<number> {
    const db = await BrainStore.get();
    return ((await db.get("SELECT unhelpful_count AS u FROM brain_semantic WHERE id = ?", [id])) as { u: number }).u;
  }

  it("not a pinned memory, and nobody when there was no answer", async () => {
    const { recordTurnAttribution } = await import("./attribution.js");
    const store = (title: string) =>
      BrainManager.store({ category: "fact", title, content: `${title} content for the charge test`, keywords: title, session_id: "learn-a" });
    const plain = await store("tapir plain");
    const pinned = await store("tapir pinned");
    const silent = await store("tapir silent");

    await recordTurnAttribution(
      { message: "", session_id: "learn-a", turn_id: "charge-1", assistant_message: "Done, see the diff." } as never,
      [item(plain), item(pinned, { pinned: true })],
    );
    expect(await unhelpful(plain)).toBeCloseTo(0.1, 8);
    expect(await unhelpful(pinned)).toBe(0);

    // The provider was down: no answer, so the injection says nothing.
    await recordTurnAttribution(
      { message: "", session_id: "learn-a", turn_id: "charge-2", assistant_message: "" } as never,
      [item(silent)],
    );
    expect(await unhelpful(silent)).toBe(0);
  });

  it("a subagent's build does not replace what the parent's answer was shown", async () => {
    MemoryPipeline.resetInjectStateForTests();
    await BrainManager.trackSession("learn-parent", "P", testDir);
    await BrainManager.trackSession("learn-other", "O", testDir);
    await MemoryPipeline.runPreTurn({ message: "what prefixes okapi cache keys", session_id: "learn-parent", turn_id: "parent-turn" });
    const parent = MemoryPipeline.getLastInject();
    expect(parent?.turn_id).toBe("parent-turn");

    // Same session id, as runSubagent builds it.
    await MemoryPipeline.runPreTurn({ message: "list the tapir notes", session_id: "learn-parent", ephemeral: true });
    expect(MemoryPipeline.getLastInject()?.turn_id).toBe("parent-turn");

    // Another chat builds in between; the parent's record is its own.
    await MemoryPipeline.runPreTurn({ message: "tapir silent", session_id: "learn-other", turn_id: "other-turn" });
    const attributed = await MemoryPipeline.attributeTurn({
      message: "answer",
      session_id: "learn-parent",
      assistant_message: "Tenant id.",
    });
    expect(attributed.turn_id).toBe("parent-turn");

    // Settled once: a later answer without a fresh build has nothing to be charged against.
    const again = await MemoryPipeline.attributeTurn({ message: "more", session_id: "learn-parent", assistant_message: "More." });
    expect(again.turn_id).not.toBe("parent-turn");
    expect(again.injected).toBe(0);

    // FIX-06: a build nobody waited for is forgotten.
    MemoryPipeline.discardInject("learn-other");
    const other = await MemoryPipeline.attributeTurn({ message: "x", session_id: "learn-other", assistant_message: "x" });
    expect(other.injected).toBe(0);
  });
});

describe("FIX-05 the off switch", () => {
  it("stops recording, post-turn writes and the model's tool", async () => {
    const { runPostTurnWrite } = await import("./postTurnWrite.js");
    const { memoryImpl } = await import("../../../tools/implementations/memory.js");
    const db = await BrainStore.get();
    const count = async () =>
      ((await db.get("SELECT COUNT(*) AS n FROM brain_episodic")) as { n: number }).n +
      ((await db.get("SELECT COUNT(*) AS n FROM brain_semantic")) as { n: number }).n;
    const before = await count();
    const prev = process.env.KNOX_BRAIN_ENABLED;
    process.env.KNOX_BRAIN_ENABLED = "0";
    try {
      expect(await BrainManager.recordMessage("learn-a", "user", "the off switch test message about wombats")).toBe(0);
      const write = await runPostTurnWrite({
        sessionId: "learn-a",
        userMessage: "remember that the quoll service owns billing exports and reconciliation",
        assistantMessage: "Noted: the quoll service owns billing exports and reconciliation for every tenant.",
      } as never);
      expect(write.skipped).toBe(true);
      const tool = await memoryImpl(
        { action: "store", category: "fact", title: "off switch", content: "must not be stored while off" },
        { ide: {} as never, llm: undefined } as never,
      );
      expect(String(tool[0]?.content)).toMatch(/turned off/i);
      expect(await count()).toBe(before);
    } finally {
      if (prev === undefined) delete process.env.KNOX_BRAIN_ENABLED;
      else process.env.KNOX_BRAIN_ENABLED = prev;
    }
  });
});

describe("FIX-28 an earlier conversation of the project can be recalled", () => {
  it("finds a turn of another session in the same project, not one of another project", async () => {
    const { RetrievalFusion } = await import("./RetrievalFusion.js");
    const { resolveProjectScope } = await import("./projectScope.js");
    const projectA = path.join(testDir, "proj-a");
    const projectB = path.join(testDir, "proj-b");
    await BrainStore.saveConfig("memory_scope", "project");
    await BrainManager.trackSession("ep-old", "old", projectA);
    await BrainManager.trackSession("ep-now", "now", projectA);
    await BrainManager.trackSession("ep-far", "far", projectB);
    await BrainManager.recordMessage("ep-old", "user", "the cassowary exporter deadlocks unless batch size stays under 500");
    await BrainManager.recordMessage("ep-far", "user", "the cassowary exporter in this other repo uses batch size 9000");

    const scope = await resolveProjectScope("ep-now", projectA);
    const hits = await RetrievalFusion.search({
      query: "cassowary exporter batch size",
      originalQuery: "what batch size does the cassowary exporter need",
      sessionId: "ep-now",
      projectSessionIds: scope.sessionIds,
      recordInject: false,
    });
    const sessions = hits.filter((h) => h.type === "episodic").map((h) => (h.data as { session_id: string }).session_id);
    expect(sessions).toContain("ep-old");
    expect(sessions).not.toContain("ep-far");
  });
});

describe("FIX-30 a question about the past with no date", () => {
  it("finds the superseded value in a store that is minutes old", async () => {
    const { RetrievalFusion } = await import("./RetrievalFusion.js");
    const { detectAsOfIntent } = await import("./RetrievalQuery.js");
    const { AS_OF_HISTORY } = await import("./store/validity.js");
    await BrainStore.saveConfig("memory_scope", "global");
    await BrainManager.trackSession("asof", "asof", path.join(testDir, "proj-asof"));
    const old = await BrainStore.storeSemanticDeduped({
      category: "decision", title: "Narwhal queue backend", content: "The narwhal queue runs on RabbitMQ.", keywords: "narwhal, queue", session_id: "asof", src: "user",
    });
    const next = await BrainStore.storeSemanticDeduped({
      category: "decision", title: "Narwhal queue backend", content: "The narwhal queue runs on NATS now.", keywords: "narwhal, queue", session_id: "asof", src: "user",
    });
    expect(next.verdict?.action).toBe("SUPERSEDE");

    const intent = detectAsOfIntent("what did we use before for the narwhal queue");
    expect(intent?.asOf).toBe(AS_OF_HISTORY);

    const ids = async (asOf?: string) =>
      (await RetrievalFusion.search({ query: "narwhal queue backend", sessionId: "asof", asOf, queryTime: asOf, recordInject: false }))
        .filter((h) => h.type === "semantic")
        .map((h) => h.id);
    expect(await ids()).toEqual([next.id]);
    const history = await ids(intent!.asOf);
    expect(history).toContain(old.id);
    expect(history).toContain(next.id);
  });
});

describe("FIX-09 what a memory tool returns can be cited and is attributed", () => {
  it("uses the block's cite tokens and joins the turn's injection record", async () => {
    const { memoryImpl } = await import("../../../tools/implementations/memory.js");
    MemoryPipeline.resetInjectStateForTests();
    await BrainStore.saveConfig("memory_scope", "global");
    await BrainManager.trackSession("tool-s", "tool", path.join(testDir, "proj-tool"));
    const id = await BrainManager.store({
      category: "fact",
      title: "pangolin retry budget",
      content: "pangolin client retries four times with jitter before it gives up",
      keywords: "pangolin, retry",
      session_id: "tool-s",
    });
    const out = await memoryImpl(
      { action: "search", query: "pangolin retry", session_id: "tool-s" },
      { ide: {} as never, llm: undefined } as never,
    );
    const text = String(out[0]?.content);
    expect(text).toContain(`[mem:semantic:${id}]`);
    expect(text).not.toMatch(/\[#\d+\]/);

    // The answer cites the note the tool found: it is credited like an injected one.
    const attributed = await MemoryPipeline.attributeTurn({
      message: "answer",
      session_id: "tool-s",
      assistant_message: `It retries four times [mem:semantic:${id}].`,
      turn_succeeded: true,
    });
    expect(attributed.injected).toBe(1);
    expect(attributed.applied.helpful).toBe(1);
  });
});

describe("FIX-29 one bounded priming factor", () => {
  it("task replaces topic instead of stacking, and nothing is scaled down", async () => {
    const { applyTopicBias, applyTaskBias, TOPIC_SAME_BOOST, TASK_SAME_BOOST, TOPIC_OTHER_PENALTY, PRIMING_ETA, assignScoreRanks } =
      await import("./RetrievalFusion.js");
    const hit = (id: number, over: Record<string, unknown>) =>
      ({ id, type: "semantic", score: 1, scores: { fts5: 1, trigram: 0, graph: 0, recency: 0, importance: 0 }, data: { id, source_session_id: "s", ...over } }) as never;
    const both = hit(1, { topic_id: 7, task_id: "t1" });
    const topicOnly = hit(2, { topic_id: 7, task_id: "t0" });
    const other = hit(3, { topic_id: 9, task_id: "t0" });
    let ranked = applyTopicBias([both, topicOnly, other], { currentTopicId: 7, sessionId: "s" });
    ranked = applyTaskBias(ranked, { currentTaskId: "t1" });
    const score = (id: number) => (ranked.find((r) => r.id === id) as { score: number }).score;
    expect(score(1)).toBeCloseTo(1 + TASK_SAME_BOOST, 10);
    expect(score(2)).toBeCloseTo(1 + TOPIC_SAME_BOOST, 10);
    expect(score(3)).toBe(1);
    expect(TOPIC_OTHER_PENALTY).toBe(0);
    expect(Math.max(TASK_SAME_BOOST, TOPIC_SAME_BOOST)).toBeLessThanOrEqual(PRIMING_ETA);

    // A tie that runs into the channel's limit carries no information.
    const tied = assignScoreRanks(
      [{ key: "a", score: 3 }, { key: "b", score: 1 }, { key: "c", score: 1 }, { key: "d", score: 1 }],
      4,
    );
    expect([...tied.keys()]).toEqual(["a"]);
    expect(assignScoreRanks([{ key: "a", score: 3 }, { key: "b", score: 2 }], 2).size).toBe(2);
  });
});

describe("FIX-36 the settle window", () => {
  it("a message the next day does not accept yesterday's answer, but a correction still lands", async () => {
    const { finalizePreviousAttribution } = await import("./attribution.js");
    const db = await BrainStore.get();
    await BrainManager.trackSession("settle", "settle", testDir);
    const id = await BrainManager.store({
      category: "fact", title: "wallaroo port", content: "wallaroo listens on port 9100", keywords: "wallaroo", session_id: "settle",
    });
    const seed = async (turn: string, age: string) =>
      db.run(
        `INSERT INTO brain_attribution (turn_id, session_id, mem_type, mem_id, injected, cited, helpful, created_at)
         VALUES (?, 'settle', 'semantic', ?, 1, 1, NULL, datetime('now', ?))`,
        [turn, String(id), age],
      );
    const helpful = async () =>
      ((await db.get("SELECT helpful_count AS h, unhelpful_count AS u FROM brain_semantic WHERE id = ?", [id])) as { h: number; u: number });

    await seed("settle-old", "-2 days");
    await finalizePreviousAttribution({ session_id: "settle", user_message: "ok, now add a healthcheck" });
    expect((await helpful()).h).toBe(0);

    // Inside the window the next message accepts it.
    await seed("settle-new", "-5 minutes");
    await finalizePreviousAttribution({ session_id: "settle", user_message: "ok, now add a healthcheck" });
    expect((await helpful()).h).toBe(1);

    // A correction is taken whenever it comes.
    await seed("settle-late", "-3 days");
    await db.run("UPDATE brain_attribution SET created_at = datetime('now', '-3 days') WHERE turn_id = 'settle-late'");
    await db.run("DELETE FROM brain_attribution WHERE turn_id IN ('settle-old', 'settle-new')");
    await finalizePreviousAttribution({ session_id: "settle", user_message: "that's wrong, it is 9200" });
    expect((await helpful()).u).toBeGreaterThanOrEqual(1);
  });
});

describe("FIX-39 'not relevant' counts in utility", () => {
  it("adds one unhelpful use and leaves stability alone", async () => {
    const id = await BrainManager.store({
      category: "fact", title: "numbat cache ttl", content: "numbat cache entries live for 90 seconds", keywords: "numbat", session_id: "learn-a",
    });
    const db = await BrainStore.get();
    const read = async () =>
      (await db.get("SELECT unhelpful_count AS u, stability AS s FROM brain_semantic WHERE id = ?", [id])) as { u: number; s: number };
    const before = await read();
    expect(await BrainStore.recordMismatch(id, null)).toBe(true);
    const after = await read();
    expect(after.u).toBe(before.u + 1);
    expect(after.s).toBe(before.s);
  });
});

describe("FIX-35 the forgetting replay starts from each memory's own S₀", () => {
  it("scores the same use differently for a 1-day and a 60-day memory", async () => {
    const { fsrsReplayLoss } = await import("./refit.js");
    const events = [
      { days: -1, y: 1, outcome: "unused", w: 0, memory: "semantic:1" },
      { days: 20, y: 1, outcome: "helpful", w: 1, memory: "semantic:1" },
    ] as never;
    const p = { F: 19 / 81, c: 0.5, a: Math.exp(1.5), b: 0.2, g: 1, d0: 5 };
    const short = fsrsReplayLoss(events, p, "all", new Map([["semantic:1", 1]]));
    const long = fsrsReplayLoss(events, p, "all", new Map([["semantic:1", 60]]));
    // After 20 days a 60-day memory is still likely recalled; a 1-day one is not.
    expect(long.loss).toBeLessThan(short.loss);
    expect(fsrsReplayLoss(events, p, "all").loss).not.toBe(short.loss);
  });
});
