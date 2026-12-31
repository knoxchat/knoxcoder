/**
 * ORG-061 / ORG-062: the merge queue over in-memory trees, with real guards.
 *
 * Tickets are put straight into `queued` with a change request, an eligible
 * approval, and a green test report bound to the head, so these cases test
 * the queue (order, rebase, integrate, batch, bisect, bounce) and nothing
 * upstream of it.
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { workflowEnvFor, type Department } from "../../org/department";
import { enqueueLand, mergeQueueStats, resetMergeQueues } from "../../org/mergeQueue";
import { buildOrgChart } from "../../org/orgChart";
import { OwnershipMap } from "../../org/ownership";
import { loadBuiltinCharters } from "../../org/roles/charter";
import { upsertChangeRequest } from "../../org/stages/common";
import { openOrgStore, type OrgStore } from "../../org/store/orgStore";
import type { Ticket } from "../../org/types";
import { createMemoryIde, createMemoryLander, createMemoryWorktrees, createPredicateVerifier, USER_ROOT, type Files } from "./fixtures";

let tmp: string;
let store: OrgStore;
let clock = 1_700_000_000_000;
const now = () => ++clock;

beforeEach(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-mq-"));
  store = await openOrgStore({ workspaceDir: USER_ROOT, globalDir: tmp, now });
  resetMergeQueues();
});

afterEach(async () => {
  await store.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

const BASE = "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\n";

function setup(
  opts: {
    red?: (read: (p: string) => Promise<string | undefined>) => Promise<boolean>;
    batchSize?: number;
    /** Runs on each integration verify (simulate the user editing meanwhile). */
    onVerify?: (user: Files, n: number) => void;
  } = {},
) {
  const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
  if (!built.ok) {
    throw new Error("chart");
  }
  const chart = built.chart;
  const ownership = OwnershipMap.fromChart(chart);
  const env = workflowEnvFor(chart, ownership);
  const user: Files = new Map([
    ["package.json", "{}\n"],
    ["src/shared.ts", BASE],
  ]);
  const userIde = createMemoryIde(USER_ROOT, user);
  const verifies: { purpose: "worktree" | "tests" | "integrated"; root: string; passed: boolean }[] = [];
  let verifyCount = 0;
  const verifier = createPredicateVerifier(
    "npm test",
    async (read) => {
      opts.onVerify?.(user, ++verifyCount);
      return !(opts.red ? await opts.red(read) : false);
    },
    verifies,
  );
  const worktrees = createMemoryWorktrees(user);
  const lander = createMemoryLander(user, userIde);
  const dep: Department = {
    store,
    chart,
    ownership,
    env,
    runSeat: (async () => {
      throw new Error("no seat sessions in queue tests");
    }) as never,
    worktrees,
    verifier,
    lander,
    now,
    log: () => {},
    queue: { batchSize: opts.batchSize ?? 4 },
  };
  return { dep, user, worktrees, lander, verifies };
}

type Setup = ReturnType<typeof setup>;

/** A ticket in `queued` whose worktree holds `edit(files)`, approved and tested on that head. */
async function queued(h: Setup, n: number, edit: (files: Files) => void, over: Partial<Ticket> = {}): Promise<Ticket> {
  const ticket: Ticket = {
    schemaVersion: 1,
    id: `KX-${n}`,
    type: "feature",
    title: `Ticket ${n}`,
    description: "d",
    acceptance: [{ id: "ac-1", text: "works", met: false }],
    scope: ["src/**"],
    priority: "P2",
    risk: "L1",
    estimate: 1,
    state: "queued",
    reporter: "product-manager",
    assignee: "engineer-1",
    deps: [],
    createdAt: now(),
    updatedAt: now(),
    ...over,
  };
  await store.put("ticket", ticket, { actor: "product-manager", reason: "test" });
  const wt = await h.worktrees.open(ticket);
  edit(h.worktrees.trees.get(ticket.id)!.files);
  const change = await h.worktrees.capture(wt);
  const cr = await upsertChangeRequest(h.dep, {
    ticket,
    author: "engineer-1",
    worktree: wt,
    change,
    oracle: { kind: "test", passed: true, command: "npm test" },
    actor: "engineer-1",
  });
  await store.put(
    "review",
    { schemaVersion: 1, id: await store.nextId("review"), changeRequestId: cr.id, diffHash: cr.headDiffHash, reviewer: "tech-lead", verdict: "approve", findings: [], createdAt: now() },
    { actor: "tech-lead", reason: "test" },
  );
  await store.put(
    "testReport",
    {
      schemaVersion: 1,
      id: await store.nextId("testReport"),
      ticketId: ticket.id,
      changeRequestId: cr.id,
      diffHash: cr.headDiffHash,
      seat: "qa",
      runs: [{ command: "npm test", oracle: { kind: "test", passed: true, command: "npm test" } }],
      newTests: [],
      createdAt: now(),
    },
    { actor: "qa", reason: "test" },
  );
  return ticket;
}

const addFile = (p: string, text: string) => (files: Files) => void files.set(p, text);
const replaceLine = (from: string, to: string) => (files: Files) => void files.set("src/shared.ts", files.get("src/shared.ts")!.replace(from, to));

describe("merge queue (ORG-061)", () => {
  it("rebases two edits of one file and lands both, the tree green after each", async () => {
    const h = setup({ batchSize: 1 });
    await queued(h, 1, replaceLine("line1", "LINE1"));
    await queued(h, 2, replaceLine("line8", "LINE8"));
    const [a, b] = await Promise.all([enqueueLand(h.dep, "KX-1"), enqueueLand(h.dep, "KX-2")]);
    expect([a.outcome, b.outcome]).toEqual(["landed", "landed"]);
    expect(a.rebased).toEqual([]);
    expect(b.rebased).toEqual(["src/shared.ts"]);
    expect(h.user.get("src/shared.ts")).toBe(BASE.replace("line1", "LINE1").replace("line8", "LINE8"));
    // Each land was verified on its own integration tree before the user's tree was written.
    expect(h.verifies.map((v) => [v.purpose, v.passed])).toEqual([
      ["integrated", true],
      ["integrated", true],
    ]);
    expect(h.lander.checkpoints.size).toBe(2);
    expect(mergeQueueStats(h.dep).history).toEqual(["KX-1", "KX-2"]);
    expect((await store.get("changeRequest", "CR-2"))?.oracles.map((o) => o.passed)).toEqual([true, true]);
  });

  it("lands by priority, then arrival", async () => {
    const h = setup({ batchSize: 1 });
    await queued(h, 1, addFile("src/a.ts", "a\n"));
    await queued(h, 2, addFile("src/b.ts", "b\n"), { priority: "P3" });
    await queued(h, 3, addFile("src/c.ts", "c\n"), { priority: "P0" });
    await Promise.all([1, 2, 3].map((n) => enqueueLand(h.dep, `KX-${n}`)));
    expect(mergeQueueStats(h.dep).history).toEqual(["KX-3", "KX-1", "KX-2"]);
  });

  it("bounces a conflict with both sides' hunks and re-baselines the author's worktree", async () => {
    const h = setup();
    await queued(h, 1, replaceLine("line4", "MINE"));
    h.user.set("src/shared.ts", BASE.replace("line4", "THEIRS"));
    const r = await enqueueLand(h.dep, "KX-1");
    expect(r.outcome).toBe("bounced");
    expect(r.ticket.state).toBe("in_progress");
    expect(r.reason).toMatch(/conflict with changes that landed on the tree: src\/shared.ts/);
    expect(r.output).toContain("+MINE");
    expect(r.output).toContain("+THEIRS");
    expect(h.worktrees.rebases).toEqual(["KX-1"]);
    // The author now starts from what is on the tree.
    expect(h.worktrees.trees.get("KX-1")!.files.get("src/shared.ts")).toContain("THEIRS");
    expect(h.verifies).toEqual([]);
    expect(h.lander.checkpoints.size).toBe(0);
    expect((await store.get("changeRequest", "CR-1"))?.state).toBe("bounced");
  });

  it("re-integrates instead of bouncing when the tree moves during the land", async () => {
    const h = setup({
      onVerify: (user, n) => {
        if (n === 1) {
          // The user saves an edit to another part of the same file mid-integration.
          user.set("src/shared.ts", user.get("src/shared.ts")!.replace("line8", "USER8"));
        }
      },
    });
    await queued(h, 1, replaceLine("line1", "LINE1"));
    const r = await enqueueLand(h.dep, "KX-1");
    expect(r.outcome).toBe("landed");
    expect(r.rebased).toEqual(["src/shared.ts"]);
    expect(h.user.get("src/shared.ts")).toBe(BASE.replace("line1", "LINE1").replace("line8", "USER8"));
    // Two integrations, one land, no bounce, and the author's worktree was never touched.
    expect(h.verifies.map((v) => v.passed)).toEqual([true, true]);
    expect(h.lander.checkpoints.size).toBe(1);
    expect(h.worktrees.rebases).toEqual([]);
    expect((await store.history("ticket", "KX-1")).some((e) => e.reason?.includes("changed on the tree"))).toBe(false);
  });

  it("refuses a worktree that moved off the approved head", async () => {
    const h = setup();
    await queued(h, 1, addFile("src/a.ts", "a\n"));
    h.worktrees.trees.get("KX-1")!.files.set("src/sneaky.ts", "x\n");
    const r = await enqueueLand(h.dep, "KX-1");
    expect(r.outcome).toBe("bounced");
    expect(r.reason).toMatch(/no longer matches the approved head/);
    expect(h.user.has("src/sneaky.ts")).toBe(false);
  });
});

describe("batch landing (ORG-062)", () => {
  it("lands a compatible batch with one verify and one checkpoint", async () => {
    const h = setup();
    for (const n of [1, 2, 3]) {
      await queued(h, n, addFile(`src/f${n}.ts`, `${n}\n`));
    }
    const results = await Promise.all([1, 2, 3].map((n) => enqueueLand(h.dep, `KX-${n}`)));
    expect(results.map((r) => r.outcome)).toEqual(["landed", "landed", "landed"]);
    expect(results[0].batch).toEqual(["KX-1", "KX-2", "KX-3"]);
    expect(mergeQueueStats(h.dep)).toMatchObject({ verifies: 1, bisectProbes: 0, landedBatches: [3] });
    expect(h.lander.checkpoints.size).toBe(1);
    expect(["src/f1.ts", "src/f2.ts", "src/f3.ts"].map((p) => h.user.get(p))).toEqual(["1\n", "2\n", "3\n"]);
    const history = await store.history("ticket", "KX-2");
    expect(history.at(-1)?.reason).toMatch(/in batch KX-1, KX-2, KX-3/);
  });

  it("bisects a red batch: lands the green prefix, bounces the culprit, re-queues the rest", async () => {
    const h = setup({ red: async (read) => (await read("src/bad.ts")) !== undefined });
    await queued(h, 1, addFile("src/f1.ts", "1\n"));
    await queued(h, 2, addFile("src/f2.ts", "2\n"));
    await queued(h, 3, addFile("src/bad.ts", "boom\n"));
    await queued(h, 4, addFile("src/f4.ts", "4\n"));
    const results = await Promise.all([1, 2, 3, 4].map((n) => enqueueLand(h.dep, `KX-${n}`)));
    expect(results.map((r) => r.outcome)).toEqual(["landed", "landed", "bounced", "landed"]);
    expect(results[2].reason).toBe("the integrated tree is red (on top of KX-1, KX-2)");
    expect(results[2].output).toBe("1 failing");
    // full batch (red), prefix 2 (green), prefix 3 (red); then KX-4 alone (green).
    expect(h.verifies.map((v) => v.passed)).toEqual([false, true, false, true]);
    expect(mergeQueueStats(h.dep)).toMatchObject({ verifies: 4, bisectProbes: 2, landedBatches: [2, 1] });
    expect(results[0].batch).toEqual(["KX-1", "KX-2"]);
    expect(results[3].batch).toEqual(["KX-4"]);
    expect(h.user.has("src/bad.ts")).toBe(false);
    expect(h.user.get("src/f4.ts")).toBe("4\n");
    // The culprit's worktree now holds the integrated state it broke.
    expect(h.worktrees.rebases).toEqual(["KX-3"]);
    expect(h.worktrees.trees.get("KX-3")!.files.get("src/f1.ts")).toBe("1\n");
    expect(mergeQueueStats(h.dep).history).toEqual(["KX-1", "KX-2", "KX-3", "KX-4"]);
  });

  it("defers a ticket that conflicts with one ahead of it, then bounces it against the landed tree", async () => {
    const h = setup();
    await queued(h, 1, replaceLine("line4", "FIRST"));
    await queued(h, 2, replaceLine("line4", "SECOND"));
    const [a, b] = await Promise.all([enqueueLand(h.dep, "KX-1"), enqueueLand(h.dep, "KX-2")]);
    expect(a.outcome).toBe("landed");
    expect(a.batch).toEqual(["KX-1"]);
    expect(b.outcome).toBe("bounced");
    expect(b.reason).toMatch(/conflict/);
    expect(h.user.get("src/shared.ts")).toContain("FIRST");
  });

  it("bounds retries: a ticket sent back twice lands alone", async () => {
    // Every batch with KX-1 in it is red except KX-1 alone; KX-2 keeps being re-queued behind it.
    const h = setup({ red: async (read) => (await read("src/bad.ts")) !== undefined, batchSize: 4 });
    await queued(h, 1, addFile("src/bad.ts", "boom\n"));
    await queued(h, 2, addFile("src/f2.ts", "2\n"));
    const results = await Promise.all([1, 2].map((n) => enqueueLand(h.dep, `KX-${n}`)));
    expect(results.map((r) => r.outcome)).toEqual(["bounced", "landed"]);
    expect(results[0].reason).toBe("the integrated tree is red");
  });
});

describe("PreLand hook (ORG-104)", () => {
  it("bounces the change when a PreLand hook exits 2, before any verify or write", async () => {
    const h = setup();
    const seen: unknown[] = [];
    h.dep.hooks = {
      has: (e) => e === "PreLand",
      run: async (_e, p) => (seen.push(p.org), { additionalContext: [], denied: { reason: "license scan failed", command: "./ci/policy.sh" } }),
    };
    await queued(h, 1, addFile("src/a.ts", "a\n"));
    const r = await enqueueLand(h.dep, "KX-1");
    expect(r.outcome).toBe("bounced");
    expect(r.reason).toBe("PreLand hook denied the land: license scan failed (./ci/policy.sh)");
    expect(seen).toMatchObject([{ ticketId: "KX-1", changeRequestId: "CR-1", files: ["src/a.ts"], risk: "L1" }]);
    expect(h.verifies).toEqual([]);
    expect(h.user.has("src/a.ts")).toBe(false);
  });
});

describe("merge-queue poisoning (ORG-102)", () => {
  it("never lands a patch edited after approval", async () => {
    const h = setup();
    await queued(h, 1, addFile("src/a.ts", "a\n"));
    const cr = (await store.get("changeRequest", "CR-1"))!;
    fs.appendFileSync(cr.patchPath!, "+injected\n");
    const r = await enqueueLand(h.dep, "KX-1");
    expect(r).toMatchObject({ outcome: "not_started" });
    expect(r.reason).toMatch(/does not match the approved hash/);
    expect(h.user.has("src/a.ts")).toBe(false);
    expect(h.lander.checkpoints.size).toBe(0);
  });

  it("bounces a change that touches Knox or git control-plane files, even approved and in scope", async () => {
    const h = setup();
    await queued(h, 1, (files) => {
      files.set("src/a.ts", "a\n");
      files.set(".knoxcoder/org/org.yaml", "version: 1\nteams: [{ id: core, name: Core, lead: engineer-1, owns: ['**'] }]\n");
    }, { scope: ["**"] });
    const r = await enqueueLand(h.dep, "KX-1");
    expect(r.outcome).toBe("bounced");
    expect(r.reason).toMatch(/\.knoxcoder\/org\/org\.yaml, which only the CEO may change/);
    expect(h.user.has(".knoxcoder/org/org.yaml")).toBe(false);
    expect(h.user.has("src/a.ts")).toBe(false);
    expect(h.verifies).toEqual([]);
  });
});
