/**
 * ORG-183 … ORG-187 — the knowledge loop on the real Brain, the real recipe
 * store, the real merge queue, and real on-call; only the trees are in memory.
 */
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from "vitest";

import type { IDE } from "..";
import { createMemoryIde, createMemoryLander, createMemoryWorktrees, createPredicateVerifier, USER_ROOT, type Files } from "../eval/org/fixtures";
import { workflowEnvFor, type Department, type SeatRunRequest } from "./department";
import { landingsDir, listLandingRecords, updateLandingRecord, writeLandingRecord, type LandingRecord } from "./landings";
import { citedMemories, createBrainMemoryPort, ticketMemoryQuery, type OrgMemoryPort } from "./memory";
import { enqueueLand, resetMergeQueues } from "./mergeQueue";
import { reportRedTree } from "./oncall";
import { buildOrgChart } from "./orgChart";
import type { SeatOutputName } from "./outputs";
import { OwnershipMap } from "./ownership";
import { pastWorkSection } from "./pastWork";
import { createBrainRecipePort, type OrgRecipePort } from "./recipes";
import { entryKind, runLibrarian } from "./rituals/librarian";
import { runPostmortem } from "./rituals/postmortem";
import { loadBuiltinCharters } from "./roles/charter";
import { runEngineerStage } from "./stages/engineer";
import { upsertChangeRequest } from "./stages/common";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import type { Ticket } from "./types";
import { treeStanding } from "./work";
import { reconcileWork } from "./workReconcile";

const brainDir = path.join(os.tmpdir(), `org-work-${process.pid}-${Date.now()}`);
const WS = "file:///work/app";
const BASE = "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\n";

let BrainManager: typeof import("../context/memory/brain/BrainManager.js").BrainManager;
let BrainStore: typeof import("../context/memory/brain/BrainStore.js").BrainStore;
let RecipeStore: typeof import("../context/memory/recipes/RecipeStore.js").RecipeStore;
let tmp: string;
let store: OrgStore;
let clock = 1_700_000_000_000;
const now = () => ++clock;

beforeAll(async () => {
  fs.mkdirSync(path.join(brainDir, "memory"), { recursive: true });
  process.env.KNOX_GLOBAL_DIR = brainDir;
  ({ BrainManager } = await import("../context/memory/brain/BrainManager.js"));
  ({ BrainStore } = await import("../context/memory/brain/BrainStore.js"));
  ({ RecipeStore } = await import("../context/memory/recipes/RecipeStore.js"));
  await BrainStore.get();
});

afterAll(() => {
  try {
    fs.rmSync(brainDir, { recursive: true, force: true });
  } catch {
    // Windows: the Brain keeps its database open until the process ends.
  }
});

beforeEach(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-work-"));
  store = await openOrgStore({ workspaceDir: USER_ROOT, globalDir: tmp, now });
  resetMergeQueues();
  const db = await BrainStore.get();
  for (const t of ["brain_tags", "brain_attribution", "brain_memory_supersessions", "brain_semantic", "brain_episodic", "brain_sessions", "brain_recipe_steps", "brain_recipes"]) {
    await db.exec(`DELETE FROM ${t}`);
  }
  await BrainStore.saveConfig("memory_scope", "project");
  await BrainManager.dispatch("clear_cache", {}).catch(() => undefined);
});

afterEach(async () => {
  await store.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

interface Entry {
  scope: string;
  text: string;
  cites: string[];
  kind?: "state" | "lesson";
  supersedes?: string;
}

function setup(opts: { memory?: OrgMemoryPort | false } = {}) {
  const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
  if (!built.ok) {
    throw new Error("chart");
  }
  const chart = built.chart;
  const ownership = OwnershipMap.fromChart(chart);
  const user: Files = new Map([["config.json", "lax\n"], ["src/shared.ts", BASE]]);
  const blobs = new Map<string, Buffer>();
  const ide = {
    putLandingBlobs: async ({ contents }: { contents: readonly string[] }) => {
      for (const c of contents) {
        blobs.set(createHash("sha256").update(c).digest("hex"), Buffer.from(c));
      }
    },
    readLandingBlob: async ({ hash }: { hash: string }) => blobs.get(hash),
  } as unknown as IDE;
  const worktrees = createMemoryWorktrees(user);
  const asked: SeatRunRequest<SeatOutputName>[] = [];
  const state = { entries: [] as Entry[], rootCause: "The check did not run in strict mode, so it passed every gate.", red: false };
  const dep: Department = {
    store,
    chart,
    ownership,
    env: workflowEnvFor(chart, ownership),
    runSeat: (async (req: SeatRunRequest<SeatOutputName>) => {
      asked.push(req);
      if (req.output === "memory_entries") {
        return { ok: true, output: { entries: state.entries } };
      }
      if (req.output === "postmortem") {
        return { ok: true, output: { summary: "s", rootCause: state.rootCause, contributingFactors: [], actionItems: [] } };
      }
      if (req.output === "change_request") {
        worktrees.trees.get(req.ticket!.id)!.files.set("src/new.ts", "by the engineer\n");
        return { ok: true, output: { summary: "done", notes: [], scopeRequests: [] } };
      }
      throw new Error("no model here");
    }) as never,
    worktrees,
    verifier: createPredicateVerifier("npm test", async (read) => !state.red && !((await read("config.json"))?.startsWith("strict") && (await read("src/shared.ts"))?.includes("BUG"))),
    lander: createMemoryLander(user, createMemoryIde(USER_ROOT, user)),
    now,
    log: () => {},
    queue: { batchSize: 1, postLandVerify: "never" },
    memory: opts.memory === false ? undefined : (opts.memory ?? createBrainMemoryPort({ workspaceDir: WS })),
    recipes: createBrainRecipePort(WS, { landing: { ide, root: USER_ROOT } }),
  };
  return { dep, user, worktrees, asked, state, blobs };
}

type Setup = ReturnType<typeof setup>;

function ticketRow(n: number, over: Partial<Ticket> = {}): Ticket {
  return {
    schemaVersion: 1, id: `KX-${n}`, type: "feature", title: `Raise the zorblax retry ceiling ${n}`, description: "d",
    acceptance: [{ id: "ac-1", text: "works", met: false }], scope: ["src/**"], priority: "P2", risk: "L1", estimate: 2,
    state: "queued", reporter: "product-manager", assignee: "engineer-1", deps: [], createdAt: now(), updatedAt: now(), ...over,
  };
}

async function land(h: Setup, n: number, edit: (files: Files) => void, over: Partial<Ticket> = {}): Promise<LandingRecord> {
  const ticket = ticketRow(n, over);
  await store.put("ticket", ticket, { actor: "product-manager", reason: "test" });
  const wt = await h.worktrees.open(ticket);
  edit(h.worktrees.trees.get(ticket.id)!.files);
  const oracle = { kind: "test" as const, passed: true, command: "npm test" };
  const cr = await upsertChangeRequest(h.dep, { ticket, author: "engineer-1", worktree: wt, change: await h.worktrees.capture(wt), oracle, actor: "engineer-1" });
  await store.put("review", { schemaVersion: 1, id: await store.nextId("review"), changeRequestId: cr.id, diffHash: cr.headDiffHash, reviewer: "tech-lead", verdict: "approve", findings: [], createdAt: now() }, { actor: "tech-lead", reason: "test" });
  await store.put("testReport", { schemaVersion: 1, id: await store.nextId("testReport"), ticketId: ticket.id, changeRequestId: cr.id, diffHash: cr.headDiffHash, seat: "qa", runs: [{ command: "npm test", oracle }], newTests: [], createdAt: now() }, { actor: "qa", reason: "test" });
  expect(await enqueueLand(h.dep, ticket.id)).toMatchObject({ outcome: "landed" });
  return listLandingRecords(h.dep).find((r) => r.ticketId === ticket.id)!;
}

const bug = (files: Files) => void files.set("src/shared.ts", files.get("src/shared.ts")!.replace("line4", "BUG"));
const record = (h: Setup, ticketId: string) => listLandingRecords(h.dep).find((r) => r.ticketId === ticketId)!;

async function row(id: string) {
  return (await (await BrainStore.get()).get("SELECT * FROM brain_semantic WHERE id = ?", [Number(id)])) as {
    valid_to: string | null; helpful_count: number; unhelpful_count: number; src: string;
  };
}
const recalled = async (h: Setup, query: string) => (await h.dep.memory!.recall({ query, scopes: ["file:src/shared.ts"], limit: 10 })).map((x) => x.id);

async function ledger(ticketId: string, injected: string[], cited: string[]) {
  const id = await store.nextId("ledger");
  await store.put("ledger", { schemaVersion: 1, id, seat: "engineer-1", ticketId, model: "m", tokensIn: 1, tokensOut: 1, wallMs: 1, steps: 1, memory: { injected, cited }, at: now() }, { actor: "engineer-1", reason: "seat session" });
}

async function revertByOnCall(h: Setup) {
  h.user.set("config.json", "strict\n");
  const r = await reportRedTree(h.dep, { trigger: "npm test", source: "user_build" });
  expect(r.outcome).toBe("reverted");
  return r;
}

describe("work record (ORG-183)", () => {
  it("is written by code with the landing and found by the ticket's words", async () => {
    const h = setup();
    const r = await land(h, 1, bug);
    expect(r.work).toMatchObject({
      author: "engineer-1",
      reviewers: ["tech-lead"],
      oracle: { kind: "test", command: "npm test" },
      status: "live",
      steps: { indexed: true, credited: true, recipe: "done" },
    });
    const { RetrievalFusion } = await import("../context/memory/brain/RetrievalFusion.js");
    const { getProjectSessionIds } = await import("../context/memory/brain/projectScope.js");
    const hits = await RetrievalFusion.search({ query: "which ticket raised the zorblax retry ceiling", includeEpisodic: true, limit: 5, workspaceDir: WS, projectSessionIds: await getProjectSessionIds(undefined, WS) } as never);
    const leaf = hits.find((x: { type: string }) => x.type === "episodic") as { data: { content: string } } | undefined;
    expect(leaf?.data.content).toContain("KX-1");
    expect(leaf?.data.content).not.toContain("BUG");
    // Still one leaf for the checkpoint.
    const db = await BrainStore.get();
    expect(await db.get("SELECT COUNT(*) AS n FROM brain_episodic WHERE content LIKE ?", [`checkpoint_id=${r.checkpointId}%`])).toEqual({ n: 1 });
  });

  it("takes over the leaf the checkpoint itself recorded with no chat open", async () => {
    const { indexWorkspaceCheckpointMetadata } = await import("../context/soul/recordSoulEvent.js");
    await indexWorkspaceCheckpointMetadata({ workspaceCheckpointId: "cp-77", label: "land CR-7", files: ["src/a.ts"] });
    const h = setup();
    await h.dep.memory!.indexLanding!({ checkpointId: "cp-77", label: "KX-7 Quicken the frobnicator", files: ["src/a.ts"] });
    const rows = await (await BrainStore.get()).all("SELECT session_id, content FROM brain_episodic WHERE content LIKE 'checkpoint_id=cp-77%'");
    expect(rows).toEqual([expect.objectContaining({ session_id: expect.stringMatching(/^org:/), content: expect.stringContaining("KX-7 Quicken the frobnicator") })]);
  });

  it("reads records from before it, and keeps them out of the loop", async () => {
    const h = setup();
    writeLandingRecord(h.dep, { crId: "CR-9", ticketId: "KX-9", checkpointId: "cp", at: 1, batch: [], files: [{ path: "src/shared.ts", before: "gone", after: "older" }] });
    expect(listLandingRecords(h.dep)).toHaveLength(1);
    expect(await reconcileWork(h.dep, { librarian: true })).toEqual({ offTree: [], backOnTree: [], librarian: [] });
    expect(record(h, "KX-9").work).toBeUndefined();
  });

  it("a stale copy cannot drop what another step wrote, and the file stays private", async () => {
    const h = setup();
    const stale = await land(h, 1, bug);
    updateLandingRecord(h.dep, stale, (r) => ({ ...r, work: { ...r.work!, reason: "x" } }));
    updateLandingRecord(h.dep, stale, (r) => ({ ...r, postLand: { passed: true, at: 1 } }));
    expect(record(h, "KX-1")).toMatchObject({ work: { reason: "x" }, postLand: { passed: true } });
    const file = fs.readdirSync(landingsDir(h.dep))[0];
    if (process.platform !== "win32") {
      expect(fs.statSync(path.join(landingsDir(h.dep), file)).mode & 0o777).toBe(0o600);
    }
  });

  it("finishes the steps of a landing whose Brain was down (I-14)", async () => {
    const down = new Proxy({}, { get: () => async () => Promise.reject(new Error("db locked")) }) as OrgMemoryPort;
    const h = setup({ memory: down });
    const r = await land(h, 1, bug);
    expect(r.work!.steps).toEqual({ recipe: "done" });
    h.dep.memory = createBrainMemoryPort({ workspaceDir: WS });
    await reconcileWork(h.dep);
    expect(record(h, "KX-1").work!.steps).toMatchObject({ indexed: true, credited: true });
  });

  it("lands the same with no Brain at all (I-14)", async () => {
    const h = setup({ memory: false });
    h.dep.recipes = undefined;
    expect((await land(h, 1, bug)).work).toMatchObject({ status: "live", steps: {} });
    await revertByOnCall(h);
    expect(record(h, "KX-1").work!.status).toBe("reverted");
  });
});

describe("attribution (ORG-184)", () => {
  it("cites only what was shown", () => {
    expect(citedMemories("used [mem:semantic:7] and [mem:semantic:99] and [mem:recipe:8]", ["7", "8"])).toEqual(["7"]);
  });

  it("credits a cited memory when its ticket lands, once, and takes it back on a revert", async () => {
    const h = setup();
    const used = (await h.dep.memory!.write!({ title: "Zorblax retries", content: "The zorblax retry ceiling is read from shared.ts once per process.", scopes: ["project"] }))!;
    const shown = (await h.dep.memory!.write!({ title: "Quux logging", content: "Quux logging is configured per worker and never at startup time.", scopes: ["project"] }))!;
    await ledger("KX-1", [used, shown], [used]);
    await ledger("KX-2", [shown], [shown]); // another ticket's session
    const r = await land(h, 1, bug);
    expect(r.work!.memoriesUsed).toEqual({ injected: [used, shown], cited: [used] });
    expect(await row(used)).toMatchObject({ helpful_count: 1, unhelpful_count: 0 });
    expect((await row(shown)).helpful_count).toBe(0);
    expect((await row(shown)).unhelpful_count).toBeCloseTo(0.1);

    updateLandingRecord(h.dep, r, (x) => ({ ...x, work: { ...x.work!, steps: {} } }));
    await reconcileWork(h.dep); // the steps run again: no second credit
    expect((await row(used)).helpful_count).toBe(1);
    expect((await row(shown)).unhelpful_count).toBeCloseTo(0.1);

    const oc = await revertByOnCall(h);
    await reconcileWork(h.dep);
    expect(await row(used)).toMatchObject({ helpful_count: 0, unhelpful_count: 0 });

    // Only a postmortem that names it makes it harmful.
    h.state.rootCause = `The engineer relied on [mem:semantic:${used}], which is out of date; also [mem:semantic:${shown}].`;
    await runPostmortem(h.dep, oc.incident!.id);
    expect((await row(used)).unhelpful_count).toBe(1);
    expect((await row(shown)).unhelpful_count).toBeCloseTo(0.1); // shown but not cited: not offered, not blamed
  });

  it("planning sees similar past work, its status, and its incidents", async () => {
    const h = setup();
    await land(h, 1, bug);
    const oc = await revertByOnCall(h);
    const section = await pastWorkSection(h.dep, "Please raise the zorblax ceiling again");
    expect(section?.body).toContain("KX-1 [cancelled, reverted]");
    expect(section?.body).toContain(oc.incident!.id);
    expect(await pastWorkSection(h.dep, "Translate the onboarding page")).toBeUndefined();
  });
});

describe("state and lesson (ORG-185)", () => {
  const STATE = "The zorblax retry ceiling lives in src/shared.ts on line four";
  const LESSON = "Changing the zorblax ceiling without strict mode hides failures in review";

  async function landWithKnowledge(h: Setup) {
    const r = await land(h, 1, bug);
    h.state.entries = [
      { scope: "file:src/shared.ts", text: STATE, cites: [r.crId], kind: "state" },
      { scope: "file:src/shared.ts", text: LESSON, cites: ["RV-1"], kind: "lesson" },
    ];
    await store.put("review", { schemaVersion: 1, id: "RV-1", changeRequestId: r.crId, diffHash: "b".repeat(64), reviewer: "tech-lead", verdict: "request_changes", findings: [{ file: "src/shared.ts", severity: "major", message: "strict mode" }], createdAt: now() }, { actor: "tech-lead" });
    const filed = await runLibrarian(h.dep, { ticketId: "KX-1", trigger: "landed" });
    expect(filed.stored.map((s) => s.kind)).toEqual(["state", "lesson"]);
    return { state: filed.stored[0].id, lesson: filed.stored[1].id };
  }

  it("code decides the kind, and doubt is state", () => {
    const seen = new Set(["RV-1"]);
    expect(entryKind("landed", "lesson", ["RV-1"], seen)).toBe("lesson");
    expect(entryKind("landed", "lesson", ["CR-1"], seen)).toBe("state");
    expect(entryKind("landed", undefined, ["RV-1"], seen)).toBe("state");
    expect(entryKind("postmortem", "state", ["INC-1"], seen)).toBe("lesson");
  });

  it("a revert closes state and keeps the lesson (I-13)", async () => {
    const h = setup();
    const k = await landWithKnowledge(h);
    expect((await recalled(h, "zorblax ceiling")).sort()).toEqual([k.state, k.lesson].sort());
    const oc = await revertByOnCall(h);
    expect(await recalled(h, "zorblax ceiling")).toEqual([k.lesson]);
    expect(record(h, "KX-1").work).toMatchObject({ status: "reverted", reason: `reverted by ${oc.incident!.id}`, steps: { undone: true } });
    // A rewound Brain is brought back in line by the next run.
    await (await BrainStore.get()).run("UPDATE brain_semantic SET valid_to = NULL, closed_at = NULL WHERE id = ?", [Number(k.state)]);
    await reconcileWork(h.dep);
    expect((await row(k.state)).valid_to).not.toBeNull();
  });

  it("follows the user's restores: back closes, forward reopens exactly those", async () => {
    const h = setup();
    const k = await landWithKnowledge(h);
    const after = h.user.get("src/shared.ts")!;
    h.user.set("src/shared.ts", BASE);
    expect(await reconcileWork(h.dep)).toMatchObject({ offTree: ["CR-1"] });
    expect(await recalled(h, "zorblax ceiling")).toEqual([k.lesson]);
    expect(h.user.get("src/shared.ts")).toBe(BASE); // never re-applied
    h.user.set("src/shared.ts", after);
    expect(await reconcileWork(h.dep)).toMatchObject({ backOnTree: ["CR-1"] });
    expect((await recalled(h, "zorblax ceiling")).sort()).toEqual([k.state, k.lesson].sort());
    expect(record(h, "KX-1").work!.status).toBe("live");
    // The user's own edits say nothing about the landing.
    h.user.set("src/shared.ts", `${after}mine\n`);
    expect(await reconcileWork(h.dep)).toMatchObject({ offTree: [], backOnTree: [] });
  });

  it("does not reopen a row something else closed", async () => {
    const h = setup();
    const k = await landWithKnowledge(h);
    const after = h.user.get("src/shared.ts")!;
    await (await BrainStore.get()).run("UPDATE brain_semantic SET valid_to = '2020-01-01 00:00:00', closed_at = '2020-01-01 00:00:00' WHERE id = ?", [Number(k.state)]);
    h.user.set("src/shared.ts", BASE);
    await reconcileWork(h.dep);
    h.user.set("src/shared.ts", after);
    await reconcileWork(h.dep);
    expect((await row(k.state)).valid_to).toBe("2020-01-01 00:00:00");
  });

  it("never closes a user fact, another ticket's fact, or a row outside the Department's session", async () => {
    const h = setup();
    const k = await landWithKnowledge(h);
    const db = await BrainStore.get();
    const close = (over: string) => db.run(`UPDATE brain_semantic SET ${over} WHERE id = ?`, [Number(k.state)]);
    const undo = () => h.dep.memory!.closeState!({ ids: [k.state], deadTickets: ["KX-1"], reason: "r" });
    await close("src = 'user'");
    expect(await undo()).toEqual([]);
    await BrainManager.trackSession("chat-1", "Chat", WS);
    await close("src = 'assistant', source_session_id = 'chat-1'");
    expect(await undo()).toEqual([]);
    await close(`source_session_id = '${(await import("./memory")).orgBrainSessionId(WS)}'`);
    await db.run("INSERT INTO brain_tags (memory_type, memory_id, tag) VALUES ('semantic', ?, 'scope:ticket:kx-7')", [Number(k.state)]);
    expect(await undo()).toEqual([]);
    expect((await row(k.state)).valid_to).toBeNull();
  });

  it("a later landing can replace a fact; undoing that landing brings it back", async () => {
    const h = setup();
    const k = await landWithKnowledge(h);
    const r2 = await land(h, 2, (f) => void f.set("src/shared.ts", f.get("src/shared.ts")!.replace("line7", "seven")));
    h.state.entries = [{ scope: "file:src/shared.ts", text: "The zorblax retry ceiling moved to src/shared.ts line seven", cites: [r2.crId], kind: "state", supersedes: `[mem:semantic:${k.state}]` }];
    const filed = await runLibrarian(h.dep, { ticketId: "KX-2", trigger: "landed" });
    expect(h.asked.at(-1)!.sections!.find((s) => s.title === "Earlier facts about these files")!.body).toContain(`[mem:semantic:${k.state}]`);
    expect(filed.stored[0].replaces).toBe(k.state);
    expect(await recalled(h, "zorblax retry ceiling")).not.toContain(k.state);

    h.user.set("src/shared.ts", h.user.get("src/shared.ts")!.replace("seven", "line7"));
    await reconcileWork(h.dep);
    const ids = await recalled(h, "zorblax retry ceiling");
    expect(ids).toContain(k.state);
    expect(ids).not.toContain(filed.stored[0].id);
  });

  it("closes what a Librarian files after the landing was undone", async () => {
    const h = setup();
    const r = await land(h, 1, bug);
    await revertByOnCall(h);
    h.state.entries = [{ scope: "file:src/shared.ts", text: STATE, cites: [r.crId] }];
    const filed = await runLibrarian(h.dep, { ticketId: "KX-1", trigger: "landed" });
    expect((await row(filed.stored[0].id)).valid_to).not.toBeNull();
  });

  it("knows where the tree stands, and keeps a landing in doubt", () => {
    const rec = (seq: number, files: LandingRecord["files"]): LandingRecord => ({ version: 1, seq, crId: `CR-${seq}`, ticketId: `KX-${seq}`, checkpointId: "cp", at: seq, batch: [], files });
    const r1 = rec(1, { "a.ts": { beforeSha: "A", afterSha: "B" } });
    const r2 = rec(2, { "a.ts": { beforeSha: "B", afterSha: "C" }, "b.ts": { afterSha: "N" } });
    const at = (a: string | undefined, b: string | undefined) => Object.fromEntries(treeStanding([r1, r2], new Map([["a.ts", a], ["b.ts", b]])));
    expect(at("C", "N")).toEqual({ "CR-1": "there", "CR-2": "there" });
    expect(at("B", undefined)).toEqual({ "CR-1": "there", "CR-2": "gone" });
    expect(at("A", undefined)).toEqual({ "CR-1": "gone", "CR-2": "gone" });
    expect(at("edited", undefined)).toEqual({ "CR-1": "unknown", "CR-2": "unknown" });
    const back = rec(3, { "a.ts": { beforeSha: "B", afterSha: "A" } });
    expect(treeStanding([r1, back], new Map([["a.ts", "A"]])).get("CR-1")).toBe("there");
  });
});

describe("recipes from landings (ORG-186)", () => {
  const recipes = async () => new RecipeStore(await BrainStore.get()).list({ limit: 50 });

  it("captures a candidate that its own bytes back, quarantined when the landing is reverted", async () => {
    const h = setup();
    const r = await land(h, 1, bug);
    const [recipe] = await recipes();
    expect(recipe).toMatchObject({ id: r.work!.recipe!.id, status: "candidate", oracle: { kind: "test", command: "npm test" } });
    expect(recipe.steps).toEqual([expect.objectContaining({ kind: "write_file", path: "src/shared.ts", checkpointId: r.checkpointId })]);
    expect(h.blobs.get(recipe.steps[0].blobHash!)!.toString()).toBe(h.user.get("src/shared.ts"));
    await revertByOnCall(h);
    expect((await recipes())[0].status).toBe("quarantined");
  });

  it("never captures a secret, and says why", async () => {
    const h = setup();
    const captured = await h.dep.recipes!.capture!({
      intent: "Add the zorblax key",
      checkpointId: "cp",
      files: [{ path: "src/key.ts", after: 'export const k = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGH";\n' }],
      oracle: { kind: "test", passed: true, command: "npm test" },
    });
    expect(captured).toEqual({ skipped: "secret_detected" });
    expect(await recipes()).toEqual([]);
    expect(h.blobs.size).toBe(0);
  });

  it("does not count one landing twice after a crash", async () => {
    const h = setup();
    const r = await land(h, 1, bug);
    updateLandingRecord(h.dep, r, (x) => ({ ...x, work: { ...x.work!, steps: { ...x.work!.steps, recipe: "started" } } }));
    await reconcileWork(h.dep);
    expect((await recipes())[0].captureCount).toBe(1);
  });
});

describe("replay in the ticket tree (ORG-187)", () => {
  const ID = { title: "Add the zorblax greeter module", scope: ["src/**"] };
  const create = (f: Files) => void f.set("src/new.ts", "verified bytes\n");

  /** A verified recipe for `ID`, on a tree that is back at its base. */
  async function verified(h: Setup) {
    const r = await land(h, 1, create, ID);
    const rs = new RecipeStore(await BrainStore.get());
    await rs.verify(r.work!.recipe!.id);
    h.user.delete("src/new.ts");
    h.dep.recipeReplay = true;
    return rs;
  }

  async function start(h: Setup, over: Partial<Ticket> = {}) {
    await store.put("ticket", ticketRow(2, { ...ID, state: "ready", ...over }), { actor: "product-manager" });
    return runEngineerStage(h.dep, "KX-2");
  }
  const sessions = (h: Setup) => h.asked.filter((a) => a.output === "change_request").length;

  it("uses no engineer session on a repeat, and review still comes next", async () => {
    const h = setup();
    const rs = await verified(h);
    const r = await start(h);
    expect(r).toMatchObject({ ok: true, sessions: 0, ticket: { state: "in_review", assignee: "engineer-1" } });
    expect(sessions(h)).toBe(0);
    const cr = (await store.get("changeRequest", r.changeRequestId!))!;
    expect(cr).toMatchObject({ author: "engineer-1", recipeId: record(h, "KX-1").work!.recipe!.id, oracles: [{ passed: true }] });
    expect(h.user.has("src/new.ts")).toBe(false); // only the ticket tree
    expect((await rs.get(cr.recipeId!))!.stats).toMatchObject({ ok: 1, replays: 1 });
  });

  it("drift, a red check, another request, and a path outside the scope fall back to the engineer", async () => {
    for (const [why, change, over] of [
      ["drift", (h: Setup) => void h.user.set("src/new.ts", "someone else's\n"), {}],
      ["other words", () => undefined, { title: "Add the zorblax farewell module" }],
      ["scope", () => undefined, { scope: ["lib/**"] }],
      ["blob gone", (h: Setup) => h.blobs.clear(), {}],
    ] as [string, (h: Setup) => void, Partial<Ticket>][]) {
      const h = setup();
      await verified(h);
      change(h);
      await start(h, over);
      expect(sessions(h), why).toBeGreaterThan(0);
      const db = await BrainStore.get();
      await db.exec("DELETE FROM brain_recipe_steps");
      await db.exec("DELETE FROM brain_recipes");
      await store.close();
      fs.rmSync(tmp, { recursive: true, force: true });
      tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-work-"));
      store = await openOrgStore({ workspaceDir: USER_ROOT, globalDir: tmp, now });
      resetMergeQueues();
    }
  });

  it("takes a red replay back before the engineer starts", async () => {
    const h = setup();
    const rs = await verified(h);
    h.state.red = true;
    const seen: (string | undefined)[] = [];
    const runSeat = h.dep.runSeat;
    h.dep.runSeat = (async (req: never) => {
      seen.push(h.worktrees.trees.get("KX-2")!.files.get("src/new.ts"));
      return runSeat(req);
    }) as never;
    await start(h);
    expect(seen[0]).toBeUndefined();
    expect((await rs.list({ limit: 5 }))[0].stats.failedVerify).toBe(1);
  });

  it("is off unless asked for", async () => {
    const h = setup();
    await verified(h);
    h.dep.recipeReplay = undefined;
    await start(h);
    expect(sessions(h)).toBe(1);
  });

  it("matches only the recipe's own request", async () => {
    const h = setup();
    await verified(h);
    const port = h.dep.recipes as OrgRecipePort;
    const [m] = await port.match({ message: ticketMemoryQuery(ticketRow(2, ID)), paths: [] });
    expect(m.reason).toBe("fingerprint_exact");
  });
});
