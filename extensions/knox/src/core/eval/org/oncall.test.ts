/**
 * ORG-111 / ORG-112 / ORG-113: an injected regression on the user's tree is
 * detected, bisected to the landing that caused it, reverted under a
 * checkpoint, and handed to a fix ticket; the postmortem resolves the
 * incident once the fix lands. In-memory trees, real store, real guards.
 *
 * The regression is latent: `src/shared.ts` gains a `BUG` line that the
 * verify command only rejects once `config.json` turns strict (the user's
 * edit, or a check that tightened after the land). That is the case the
 * merge queue cannot see and on-call exists for.
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { workflowEnvFor, type Department } from "../../org/department";
import { bisectLandings, listLandingRecords, MAX_LANDING_RECORDS, revertLandings, writeLandingRecord, type LandingRecord } from "../../org/landings";
import { enqueueLand, mergeQueueStats, resetMergeQueues } from "../../org/mergeQueue";
import { reportRedTree } from "../../org/oncall";
import { recoverReverts } from "../../org/revertRecovery";
import { hasRevertJournal, revertJournalPath } from "../../org/revertJournal";
import { buildOrgChart } from "../../org/orgChart";
import { OwnershipMap } from "../../org/ownership";
import { loadBuiltinCharters } from "../../org/roles/charter";
import { resolveIncidents, runPostmortem } from "../../org/rituals/postmortem";
import { upsertChangeRequest } from "../../org/stages/common";
import { openOrgStore, type OrgStore } from "../../org/store/orgStore";
import type { Ticket } from "../../org/types";
import { createMemoryIde, createMemoryLander, createMemoryWorktrees, createPredicateVerifier, USER_ROOT, type Files } from "./fixtures";

let tmp: string;
let store: OrgStore;
let clock = 1_700_000_000_000;
const now = () => ++clock;

beforeEach(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-oncall-"));
  store = await openOrgStore({ workspaceDir: USER_ROOT, globalDir: tmp, now });
  resetMergeQueues();
});

afterEach(async () => {
  await store.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

const BASE = "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\n";

function setup(opts: { onVerify?: (user: Files, n: number, purpose: string) => void; postLandVerify?: "risky" | "always" | "never" } = {}) {
  const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
  if (!built.ok) {
    throw new Error("chart");
  }
  const chart = built.chart;
  const ownership = OwnershipMap.fromChart(chart);
  const env = workflowEnvFor(chart, ownership);
  const user: Files = new Map([
    ["package.json", "{}\n"],
    ["config.json", "lax\n"],
    ["src/shared.ts", BASE],
  ]);
  const userIde = createMemoryIde(USER_ROOT, user);
  const verifies: { purpose: "worktree" | "tests" | "integrated"; root: string; passed: boolean }[] = [];
  let n = 0;
  const verifier = createPredicateVerifier(
    "npm test",
    async (read, target) => {
      opts.onVerify?.(user, ++n, target.purpose);
      const strict = (await read("config.json"))?.startsWith("strict");
      const broken = (await read("config.json"))?.startsWith("broken");
      return !broken && !(strict && (await read("src/shared.ts"))?.includes("BUG"));
    },
    verifies,
  );
  const worktrees = createMemoryWorktrees(user);
  const lander = createMemoryLander(user, userIde);
  const seatCalls: string[] = [];
  const dep: Department = {
    store,
    chart,
    ownership,
    env,
    runSeat: (async (req: { seatId: string; output: string }) => {
      seatCalls.push(`${req.seatId}:${req.output}`);
      if (req.output === "postmortem") {
        return {
          ok: true,
          output: {
            summary: "A latent regression reached the tree.",
            rootCause: "The verify command did not run in strict mode, so the BUG line passed every gate.",
            contributingFactors: [
              { text: "QA added no test for strict mode", cites: ["P3"] },
              { text: "Invented factor", cites: ["Z9"] },
            ],
            actionItems: [
              { title: "Run the verify command in strict mode", description: "", acceptance: ["strict verify in CI"], scope: ["package.json"], cites: ["T1"] },
              { title: "Uncited item", description: "", acceptance: ["x"], scope: ["src/**"], cites: ["nope"] },
            ],
          },
          steps: 1,
        };
      }
      throw new Error("no model in on-call tests");
    }) as never,
    worktrees,
    verifier,
    lander,
    now,
    log: () => {},
    queue: { batchSize: 1, postLandVerify: opts.postLandVerify },
  };
  return { dep, user, worktrees, lander, verifies, seatCalls };
}

type Setup = ReturnType<typeof setup>;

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
    estimate: 2,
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
  for (const reviewer of ticket.risk === "L3" ? ["tech-lead", "security"] : ["tech-lead"]) {
    await store.put(
      "review",
      { schemaVersion: 1, id: await store.nextId("review"), changeRequestId: cr.id, diffHash: cr.headDiffHash, reviewer, verdict: "approve", findings: [], createdAt: now() },
      { actor: reviewer, reason: "test" },
    );
  }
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

const injectBug = (files: Files) => void files.set("src/shared.ts", files.get("src/shared.ts")!.replace("line4", "BUG"));
const addFile = (p: string, text: string) => (files: Files) => void files.set(p, text);

describe("landing records and bisect (ORG-111)", () => {
  const rec = (seq: number, files: LandingRecord["files"]): LandingRecord => ({ version: 1, seq, crId: `CR-${seq}`, ticketId: `KX-${seq}`, checkpointId: `cp-${seq}`, at: seq, batch: [`KX-${seq}`], files });

  it("undoes a landing on a tree that moved since, by 3-way merge", () => {
    const r = rec(1, { "a.ts": { before: "1\n2\n3\n4\n5\n", after: "1\nTWO\n3\n4\n5\n" } });
    const out = revertLandings([r], new Map([["a.ts", "1\nTWO\n3\n4\nFIVE\n"]]));
    expect(out).toEqual({ ok: true, files: new Map([["a.ts", "1\n2\n3\n4\nFIVE\n"]]) });
  });

  it("undoes newest first, restores deleted files and removes added ones", () => {
    const r1 = rec(1, { "a.ts": { before: "x\n", after: "y\n" }, "gone.ts": { before: "g\n", after: undefined } });
    const r2 = rec(2, { "a.ts": { before: "y\n", after: "z\n" }, "new.ts": { before: undefined, after: "n\n" } });
    const out = revertLandings([r1, r2], new Map<string, string | undefined>([["a.ts", "z\n"], ["gone.ts", undefined], ["new.ts", "n\n"]]));
    expect(out.ok && Object.fromEntries(out.files)).toEqual({ "a.ts": "x\n", "gone.ts": "g\n", "new.ts": undefined });
  });

  it("keeps the newest MAX_LANDING_RECORDS records", () => {
    const dep = { store } as Pick<Department, "store">;
    for (let i = 0; i < MAX_LANDING_RECORDS + 5; i++) {
      writeLandingRecord(dep, { crId: `CR-${i + 1}`, ticketId: `KX-${i + 1}`, checkpointId: "cp", at: i, batch: [], files: [{ path: "a.ts", before: "a", after: "b" }] });
    }
    const kept = listLandingRecords(dep);
    expect(kept).toHaveLength(MAX_LANDING_RECORDS);
    expect(kept[0].seq).toBe(6);
  });

  it("refuses a file the record could not keep", () => {
    const r = rec(1, { "img.png": { omitted: true, beforeSha: "a", afterSha: "b" } });
    expect(revertLandings([r], new Map([["img.png", "?"]]))).toMatchObject({ ok: false, path: "img.png" });
  });

  it("finds the first red landing in ⌈log2 n⌉ + 1 probes, and says when landings are not the cause", async () => {
    for (let culprit = 0; culprit < 8; culprit++) {
      const probed: number[] = [];
      const r = await bisectLandings(8, async (k) => (probed.push(k), k > culprit ? "red" : "green"));
      expect(r).toEqual({ kind: "culprit", index: culprit, probes: probed.length });
      expect(probed.length).toBeLessThanOrEqual(4);
    }
    expect(await bisectLandings(3, async () => "red")).toEqual({ kind: "not_landings", probes: 1 });
    expect((await bisectLandings(3, async (k) => (k === 0 ? "green" : "unknown"))).kind).toBe("inconclusive");
  });
});

describe("on-call (ORG-111) with the L3 canary (ORG-113)", () => {
  it("an L3 land runs full tests on the queue tree and verifies the user's tree; red bisects, reverts the culprit, files the fix", async () => {
    const h = setup({
      // The user tightens the config while KX-2 (L3) integrates: the queue tree is a copy taken before.
      onVerify: (user, n) => {
        if (n === 2) {
          user.set("config.json", "strict\n");
        }
      },
    });
    await queued(h, 1, injectBug);
    expect((await enqueueLand(h.dep, "KX-1")).outcome).toBe("landed");
    await queued(h, 2, addFile("src/feature.ts", "export const f = 1;\n"), { risk: "L3", priority: "P1" });
    const r = await enqueueLand(h.dep, "KX-2");
    expect(r.outcome).toBe("landed");

    // ORG-113: integration verify + full tests on the queue tree, then the user's tree; all recorded.
    expect(h.verifies.slice(1, 4).map((v) => [v.purpose, v.root === USER_ROOT, v.passed])).toEqual([
      ["integrated", false, true],
      ["tests", false, true],
      ["integrated", true, false],
    ]);
    expect((await store.get("changeRequest", "CR-2"))?.oracles.map((o) => o.passed)).toEqual([true, true, true, false]);
    expect(mergeQueueStats(h.dep)).toMatchObject({ canaries: 1, postLandVerifies: 1 });

    // ORG-111: on-call found KX-1 (not the L3 change that happened to land last).
    const oc = r.incident!;
    const incident0 = oc.incident!;
    expect(oc.outcome).toBe("reverted");
    expect(oc.culprit).toBe("KX-1");
    expect(incident0).toMatchObject({ state: "mitigated", culprit: "KX-1", severity: "SEV1", suspects: ["KX-1", "KX-2"] });
    expect(incident0.revertCheckpointId).toBeDefined();
    expect(h.user.get("src/shared.ts")).toBe(BASE);
    expect(h.user.get("src/feature.ts")).toBe("export const f = 1;\n");
    expect(h.verifies.at(-1)).toMatchObject({ root: USER_ROOT, passed: true });
    expect((await store.get("ticket", "KX-1"))?.state).toBe("cancelled");
    expect((await store.get("ticket", "KX-2"))?.state).toBe("landed");
    // Every probe ran on a throwaway tree, disposed.
    expect(h.lander.queueTrees.every((t) => t.disposed)).toBe(true);
    expect(h.lander.restores).toEqual([]);

    const fix = oc.fixTicket!;
    expect(fix).toMatchObject({ type: "bug", state: "ready", assignee: "engineer-1", priority: "P1", risk: "L1", reporter: "sre" });
    expect(fix.acceptance.map((a) => a.text)).toEqual(["works", expect.stringMatching(/new test reproduces the IN-1 regression/)]);
    expect(incident0.fixTicket).toBe(fix.id);
    expect((await store.list("memo")).rows.some((m) => m.to.kind === "seat" && m.to.seat === "ceo" && m.subject === "IN-1: reverted KX-1")).toBe(true);
    // A revert is recorded as a revert in the scorecard sense too: the culprit is named.
    expect(listLandingRecords(h.dep).map((l) => [l.ticketId, l.postLand?.passed])).toEqual([
      ["KX-1", undefined],
      ["KX-2", false],
    ]);

    // ORG-112: the postmortem keeps only cited factors and items, files the item, and waits for the fix.
    const pm = await runPostmortem(h.dep, incident0.id);
    expect(pm.dropped.map((d) => d.reason)).toEqual(["cites no fact", "cites no fact"]);
    expect(pm.actionItems.map((t) => [t.title, t.state, t.type])).toEqual([["Run the verify command in strict mode", "triaged", "chore"]]);
    expect(pm.incident?.postmortem?.actionItems).toEqual([fix.id, pm.actionItems[0].id]);
    expect(pm.incident?.state).toBe("mitigated");
    expect(pm.resolved).toBe(false);
    const doc = (await store.get("memo", pm.memoId!))!.body;
    expect(doc).toContain("## Timeline");
    expect(doc).toContain("review of CR-1 by the tech-lead: approve");
    expect(doc).toContain("QA added no test for strict mode (P3)");
    expect(doc).not.toContain("Invented factor");
    expect((await runPostmortem(h.dep, incident0.id)).skipped).toMatch(/already has a postmortem/);

    // The fix lands: the incident resolves.
    await store.put("ticket", { ...fix, state: "landed", updatedAt: now() }, { actor: "release", reason: "test" });
    expect(await resolveIncidents(h.dep)).toEqual(["IN-1"]);
    expect((await store.get("incident", "IN-1"))?.state).toBe("resolved");
  });

  it("a red user build is reproduced, bisected, and reverted through the tree lock", async () => {
    const h = setup({ postLandVerify: "never" });
    await queued(h, 1, addFile("src/a.ts", "a\n"));
    await queued(h, 2, injectBug);
    await queued(h, 3, addFile("src/c.ts", "c\n"));
    for (const id of ["KX-1", "KX-2", "KX-3"]) {
      expect((await enqueueLand(h.dep, id)).outcome).toBe("landed");
    }
    h.user.set("config.json", "strict\n");
    const oc = await reportRedTree(h.dep, { trigger: "npm run build failed in the terminal", source: "user_build", output: "error: BUG" });
    expect(oc).toMatchObject({ outcome: "reverted", culprit: "KX-2" });
    expect(oc.probes).toBeLessThanOrEqual(5);
    expect(h.user.get("src/shared.ts")).toBe(BASE);
    expect([h.user.get("src/a.ts"), h.user.get("src/c.ts")]).toEqual(["a\n", "c\n"]);
    expect(oc.incident?.severity).toBe("SEV2");
  });

  it("does not revert anything when the red is not a landing, or not reproduced", async () => {
    const h = setup({ postLandVerify: "never" });
    await queued(h, 1, addFile("src/a.ts", "a\n"));
    await enqueueLand(h.dep, "KX-1");
    // A red user build the department's verify does not reproduce is not an incident.
    const green = await reportRedTree(h.dep, { trigger: "terminal build failed", source: "user_build" });
    expect(green.outcome).toBe("not_reproduced");
    expect(green.incident).toBeUndefined();
    expect((await store.list("incident")).rows).toHaveLength(0);
    h.user.set("config.json", "broken\n");
    const notOurs = await reportRedTree(h.dep, { trigger: "terminal build failed again", source: "user_build" });
    expect(notOurs.outcome).toBe("not_landings");
    expect(notOurs.incident?.state).toBe("open");
    const again = await reportRedTree(h.dep, { trigger: "and again", source: "user_build" });
    // One open incident, joined rather than duplicated.
    expect(again.incident?.id).toBe(notOurs.incident?.id);
    expect((await store.list("incident")).rows).toHaveLength(1);
    expect(h.user.get("src/a.ts")).toBe("a\n");
    expect((await store.get("ticket", "KX-1"))?.state).toBe("landed");
    expect(h.lander.checkpoints.size).toBe(1); // only the land's own
  });

  it("refuses to revert when undoing the culprit alone stays red", async () => {
    const h = setup({ postLandVerify: "never" });
    await queued(h, 1, injectBug);
    await enqueueLand(h.dep, "KX-1");
    // KX-2 builds on the bug line: undoing KX-1 alone leaves KX-2's BUG2.
    await queued(h, 2, (f) => void f.set("src/shared.ts", f.get("src/shared.ts")!.replace("BUG", "BUG BUG2")));
    await enqueueLand(h.dep, "KX-2");
    h.user.set("config.json", "strict\n");
    const oc = await reportRedTree(h.dep, { trigger: "build red", source: "user_build" });
    expect(oc.outcome).toBe("revert_refused");
    expect(oc.culprit).toBe("KX-1");
    expect(h.user.get("src/shared.ts")).toContain("BUG");
    expect((await store.get("ticket", "KX-1"))?.state).toBe("landed");
  });
});

describe("interrupted revert (ORG-163)", () => {
  const NEW_FILE = "export const n = 1;\n";

  /** KX-1 (two files) lands, the tree goes red, and the process dies at `die` during the on-call revert. */
  async function crashed(die: "after_first_file" | "before_write" | "in_verify" | "before_fix") {
    let dying = false;
    const h = setup({
      onVerify: (user, _n, purpose) => {
        // The user's tree is verified once the BUG line is gone from it: that is the verify after the revert.
        if (dying && die === "in_verify" && purpose === "integrated" && user.get("src/shared.ts") === BASE) {
          throw new Error("killed");
        }
      },
    });
    await queued(h, 1, (files) => {
      injectBug(files);
      files.set("src/new.ts", NEW_FILE);
    });
    expect((await enqueueLand(h.dep, "KX-1")).outcome).toBe("landed");
    h.user.set("config.json", "strict\n");
    const write = h.lander.write.bind(h.lander);
    const put = store.put.bind(store);
    dying = true;
    if (die === "after_first_file" || die === "before_write") {
      h.lander.write = async (changes) => {
        if (die === "after_first_file") {
          await write(new Map([...changes].filter(([p]) => p === "src/shared.ts")));
        }
        throw new Error("killed");
      };
    }
    if (die === "before_fix") {
      store.put = (async (kind: string, row: { type?: string }, meta: never) => {
        if (kind === "ticket" && row.type === "bug") {
          throw new Error("killed");
        }
        return put(kind as never, row as never, meta);
      }) as never;
    }
    await expect(reportRedTree(h.dep, { trigger: "npm test", source: "user_build" })).rejects.toThrow("killed");
    h.lander.write = write;
    store.put = put;
    dying = false;
    expect(hasRevertJournal(h.dep)).toBe(true);
    return h;
  }

  async function expectFinished(h: Setup): Promise<void> {
    expect(await recoverReverts(h.dep)).toMatchObject([{ outcome: "finished", ticketId: "KX-1" }]);
    expect(h.user.get("src/shared.ts")).toBe(BASE);
    expect(h.user.has("src/new.ts")).toBe(false);
    const incidents = (await store.list("incident")).rows;
    expect(incidents).toHaveLength(1);
    expect(incidents[0]).toMatchObject({ state: "mitigated", culprit: "KX-1", revertCheckpointId: expect.any(String) });
    expect((await store.get("ticket", "KX-1"))?.state).toBe("cancelled");
    const fixes = (await store.list("ticket")).rows.filter((t) => t.type === "bug");
    expect(fixes.map((t) => t.id)).toEqual([incidents[0].fixTicket]);
    expect(fixes[0].scope).toEqual(expect.arrayContaining(["src/shared.ts", "src/new.ts"]));
    expect((await store.list("memo")).rows.filter((m) => m.subject === "IN-1: reverted KX-1")).toHaveLength(1);
    expect(hasRevertJournal(h.dep)).toBe(false);
    expect(await recoverReverts(h.dep)).toEqual([]);
  }

  it("half written: the rest is written, verified, and recorded; nothing lands or reverts before that", async () => {
    const h = await crashed("after_first_file");
    expect(h.user.get("src/new.ts")).toBe(NEW_FILE);
    await queued(h, 2, addFile("src/feature.ts", "export const f = 1;\n"));
    expect(await enqueueLand(h.dep, "KX-2")).toMatchObject({ outcome: "not_started", reason: expect.stringContaining("interrupted revert") });
    expect(await reportRedTree(h.dep, { trigger: "npm test", source: "user_build" })).toMatchObject({ outcome: "inconclusive" });
    await expectFinished(h);
  });

  it("every file written, died in the verify: the rows are written from a fresh verify", async () => {
    await expectFinished(await crashed("in_verify"));
  });

  it("died between the incident and the fix ticket: only the missing rows are written", async () => {
    const h = await crashed("before_fix");
    const at = (await store.get("incident", "IN-1"))!.timeline.filter((t) => t.summary.startsWith("reverted")).length;
    await expectFinished(h);
    expect((await store.get("incident", "IN-1"))!.timeline.filter((t) => t.summary.startsWith("reverted"))).toHaveLength(at);
  });

  it("red after the crash is recorded as red: the incident stays open", async () => {
    const h = await crashed("after_first_file");
    h.user.set("config.json", "broken\n");
    expect(await recoverReverts(h.dep)).toMatchObject([{ outcome: "finished" }]);
    expect(await store.get("incident", "IN-1")).toMatchObject({ state: "open", revertCheckpointId: expect.any(String) });
  });

  it("nothing written: it is not started behind the user's back, and the CEO is told", async () => {
    const h = await crashed("before_write");
    const before = new Map(h.user);
    expect(await recoverReverts(h.dep)).toMatchObject([{ outcome: "not_started" }]);
    expect(h.user).toEqual(before);
    expect((await store.get("ticket", "KX-1"))?.state).toBe("landed");
    expect((await store.list("memo")).rows.some((m) => m.subject === "Interrupted revert: KX-1")).toBe(true);
    // On-call can take it from the start again.
    expect(await reportRedTree(h.dep, { trigger: "npm test", source: "user_build" })).toMatchObject({ outcome: "reverted", culprit: "KX-1" });
  });

  it("a file the user edited since: nothing is touched, and the CEO is told", async () => {
    const h = await crashed("after_first_file");
    h.user.set("src/new.ts", "mine\n");
    expect(await recoverReverts(h.dep)).toMatchObject([{ outcome: "left", reason: expect.stringContaining("src/new.ts changed since") }]);
    expect(h.user.get("src/new.ts")).toBe("mine\n");
    expect((await store.list("memo")).rows.some((m) => m.subject === "Interrupted revert: KX-1")).toBe(true);
    expect(hasRevertJournal(h.dep)).toBe(false);
  });

  it("an unreadable journal is reported, never guessed at", async () => {
    const h = await crashed("after_first_file");
    const before = new Map(h.user);
    fs.writeFileSync(revertJournalPath(h.dep), "{");
    expect(await recoverReverts(h.dep)).toMatchObject([{ outcome: "left" }]);
    expect(h.user).toEqual(before);
  });
});
