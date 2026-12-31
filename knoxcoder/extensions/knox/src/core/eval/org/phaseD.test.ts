/**
 * ORG-193 … ORG-196 on the Department's real host ports, with git trees and
 * checkpoint trees alike. ORG-198: on-call and linked repos on checkpoint trees.
 */
import fs from "node:fs";
import path from "node:path";

import { afterEach, describe, expect, it } from "vitest";

import { artifactDetail } from "../../org/board";
import { writeCodeHandoff } from "../../org/handoff";
import { gcDepartment } from "../../org/gc";
import { listLandingRecords, updateLandingRecord } from "../../org/landings";
import { enqueueLand, resetMergeQueues } from "../../org/mergeQueue";
import { reportRedTree } from "../../org/oncall";
import { resetPreflight } from "../../org/preflight";
import { undoEpic } from "../../org/epicUndo";
import { hasRevertJournal, revertJournalPath } from "../../org/revertJournal";
import { recoverReverts } from "../../org/revertRecovery";
import { readRounds } from "../../org/rounds";
import { runEngineerStage } from "../../org/stages/engineer";
import { runReviewStage } from "../../org/stages/review";
import { upsertChangeRequest } from "../../org/stages/common";
import { formatWhyFile, whyFile } from "../../org/whyFile";
import type { OrgStore } from "../../org/store/orgStore";
import type { Ticket } from "../../org/types";
import type { Department } from "../../org/department";
import { makeRepo, openHost, seatModel, type HostRepo } from "./hostFixtures";

let repo: HostRepo;
let stores: OrgStore[] = [];
afterEach(async () => {
  await Promise.all(stores.map((s) => s.close().catch(() => undefined)));
  stores = [];
  resetPreflight();
  resetMergeQueues();
  fs.rmSync(repo.tmp, { recursive: true, force: true });
});

const KINDS = ["git", "checkpoint"] as const;
type Kind = (typeof KINDS)[number];

async function host(kind: Kind, extra: Record<string, string> = {}) {
  repo = makeRepo(extra, { git: kind === "git" });
  return open(kind);
}
async function open(kind: Kind) {
  const h = await openHost(repo, seatModel({}), { org: { version: 1, worktree: { trees: kind } } });
  stores.push(h.store);
  return h;
}

const row = (id: string, over: Partial<Ticket> = {}): Ticket => ({
  schemaVersion: 1, id, epicId: "EP-1", type: "feature", title: `Work ${id}`, description: "d", acceptance: [{ id: "ac-1", text: "works", met: false }], scope: ["**"], priority: "P2", risk: "L1", estimate: 2,
  state: "ready", reporter: "product-manager", assignee: "engineer-1", deps: [], createdAt: 1, updatedAt: 1, ...over,
});

async function epic(store: OrgStore) {
  await store.put("epic", { schemaVersion: 1, id: "EP-1", title: "Epic", intent: "do it", state: "open", createdAt: 1, updatedAt: 1 }, { actor: "ceo" });
}

/** Each engineer session runs the next edit; every request is recorded. */
function scripted(dep: Department, edits: ((at: string) => void)[], verdicts: ("approve" | "request_changes")[] = []) {
  const asked: { seatId: string; output: string; sections: { title: string; body: string }[] }[] = [];
  dep.runSeat = (async (req: { seatId: string; output: string; worktree?: { path: string }; sections?: { title: string; body: string }[] }) => {
    asked.push({ seatId: req.seatId, output: req.output, sections: req.sections ?? [] });
    if (req.output === "change_request") {
      edits.shift()?.(req.worktree!.path);
      return { ok: true, output: { summary: "done", notes: [], scopeRequests: [] }, usage: { tokensIn: 1, tokensOut: 1 } };
    }
    if (req.output === "review") {
      const verdict = verdicts.shift() ?? "approve";
      return { ok: true, output: { verdict, summary: "", findings: verdict === "approve" ? [] : [{ file: "src/greet.js", severity: "major", message: "again" }] } };
    }
    return { ok: false, error: "no script" };
  }) as never;
  return asked;
}

const append = (rel: string, text: string) => (at: string) => fs.appendFileSync(path.join(at, rel), text);
const write = (rel: string, text: string, mode?: number) => (at: string) => {
  fs.writeFileSync(path.join(at, rel), text);
  if (mode) {
    fs.chmodSync(path.join(at, rel), mode);
  }
};
const trees = (store: OrgStore) => path.join(path.dirname(store.info.path), "trees");

async function land(h: { dep: Department; store: OrgStore }, id: string, edit: (at: string) => void, over: Partial<Ticket> = {}) {
  const ticket = row(id, { state: "queued", ...over });
  await h.store.put("ticket", ticket, { actor: "product-manager" });
  const wt = await h.dep.worktrees.open(ticket);
  edit(wt.path);
  const oracle = { kind: "test" as const, passed: true, command: "npm test" };
  const cr = await upsertChangeRequest(h.dep, { ticket, author: "engineer-1", worktree: wt, change: await h.dep.worktrees.capture(wt), oracle, actor: "engineer-1" });
  await h.store.put("review", { schemaVersion: 1, id: await h.store.nextId("review"), changeRequestId: cr.id, diffHash: cr.headDiffHash, reviewer: "tech-lead", verdict: "approve", findings: [], createdAt: 1 }, { actor: "tech-lead" });
  await h.store.put("testReport", { schemaVersion: 1, id: await h.store.nextId("testReport"), ticketId: id, changeRequestId: cr.id, diffHash: cr.headDiffHash, seat: "qa", runs: [{ command: "npm test", oracle }], newTests: [], createdAt: 1 }, { actor: "qa" });
  expect(await enqueueLand(h.dep, id)).toMatchObject({ outcome: "landed" });
}

describe.each(KINDS)("rounds (ORG-193) on %s trees", (kind) => {
  it("keeps one per head, names it on the change and the handoff, and shows the reviewer what moved", async () => {
    const h = await host(kind);
    await h.store.put("ticket", row("KX-1"), { actor: "product-manager" });
    const asked = scripted(h.dep, [append("src/greet.js", "// one\n"), append("src/greet.js", "// two\n")], ["request_changes", "approve"]);
    expect((await runEngineerStage(h.dep, "KX-1")).ok).toBe(true);
    expect((await runReviewStage(h.dep, "KX-1")).verdict).toBe("request_changes");
    expect((await runEngineerStage(h.dep, "KX-1")).ok).toBe(true);
    expect((await runReviewStage(h.dep, "KX-1")).verdict).toBe("approve");

    expect(readRounds(trees(h.store), "KX-1").map((r) => [r.n, r.seat, r.oracle?.passed])).toEqual([[1, "engineer-1", true], [2, "engineer-1", true]]);
    expect((await h.store.list("changeRequest")).rows[0].round).toBe(2);
    const reviews = asked.filter((a) => a.output === "review");
    expect(reviews[0].sections.some((s) => s.title.startsWith("Since the last review"))).toBe(false);
    const delta = reviews[1].sections.find((s) => s.title === "Since the last review (round 1 to 2)")!.body;
    expect(delta).toContain("+// two");
    expect(delta).not.toContain("+// one");
    expect((await writeCodeHandoff(h.dep, { ticketId: "KX-1", reason: "killed" }))).toMatchObject({ round: 2, stateOfWork: expect.stringContaining("(round 2)") });

    const detail = await artifactDetail({ store: h.store, chart: h.dep.chart, ownership: h.dep.ownership, env: h.dep.env, warnings: [] } as never, "KX-1");
    expect(detail?.kind === "ticket" && detail.history?.rounds.map((r) => [r.n, r.files, r.reviews])).toEqual([[1, 1, ["RV-1 request_changes"]], [2, 1, ["RV-2 approve"]]]);
    const whole = await h.dep.rounds!.diff("KX-1", 0, 2);
    expect(whole).toContain("+// one\n+// two");
    expect(await h.dep.rounds!.diff("KX-1", 2, 1)).toContain("-// two");
    expect(await h.dep.rounds!.diff("KX-1", 1, 9)).toBeUndefined();
  }, 60_000);

  it("puts the last round back when the checkout is lost, on a tree that moved, modes included", async () => {
    const h = await host(kind);
    await h.store.put("ticket", row("KX-1"), { actor: "product-manager" });
    scripted(h.dep, [(at) => (append("src/greet.js", "// mine\n")(at), write("run.sh", "#!/bin/sh\n", 0o755)(at))]);
    await runEngineerStage(h.dep, "KX-1");
    const lost = (await h.dep.worktrees.open(row("KX-1"))).path;
    await h.dep.worktrees.release("KX-1");
    expect(fs.existsSync(lost)).toBe(false);
    repo.write("src/greet.js", `// theirs\n${repo.read("src/greet.js")}`);
    await h.store.close();
    stores = [];

    const again = await open(kind);
    await again.store.put("ticket", { ...(await again.store.get("ticket", "KX-1"))!, state: "changes_requested" }, { actor: "tech-lead" });
    let seen = "";
    let mode = 0;
    scripted(again.dep, [(at) => {
      seen = fs.readFileSync(path.join(at, "src/greet.js"), "utf8");
      mode = fs.statSync(path.join(at, "run.sh")).mode & 0o111;
      append("src/greet.js", "// more\n")(at);
    }]);
    expect((await runEngineerStage(again.dep, "KX-1")).ok).toBe(true);
    expect(seen).toMatch(/^\/\/ theirs\n[\s\S]*\/\/ mine\n$/);
    if (process.platform !== "win32") {
      expect(mode).not.toBe(0);
    }
  }, 60_000);

  it("is never a gate, and is trimmed: three rounds of a landed ticket, none of a cancelled one", async () => {
    const h = await host(kind);
    const save = h.dep.rounds!.save;
    h.dep.rounds!.save = async () => {
      throw new Error("disk full");
    };
    await land(h, "KX-9", append("src/greet.js", "// nine\n"));
    h.dep.rounds!.save = save;
    for (const id of ["KX-1", "KX-2"]) {
      const t = row(id, { state: "in_progress" });
      await h.store.put("ticket", t, { actor: "product-manager" });
      const wt = await h.dep.worktrees.open(t);
      for (let i = 0; i < 5; i++) {
        write("n.txt", `${id} ${i}\n`)(wt.path);
        await upsertChangeRequest(h.dep, { ticket: t, author: "engineer-1", worktree: wt, change: await h.dep.worktrees.capture(wt), actor: "engineer-1" });
      }
    }
    const cr = (await h.store.list("changeRequest")).rows.find((c) => c.ticketId === "KX-1")!;
    await h.store.put("changeRequest", { ...cr, state: "landed" }, { actor: "release" });
    await h.store.put("ticket", row("KX-1", { state: "done" }), { actor: "release" });
    await h.store.put("ticket", row("KX-2", { state: "cancelled" }), { actor: "ceo" });
    await gcDepartment(h.dep);
    expect(readRounds(trees(h.store), "KX-1").map((r) => r.n)).toEqual([3, 4, 5]);
    expect(readRounds(trees(h.store), "KX-2")).toEqual([]);
    // What is kept can still be read after the GC.
    expect(await h.dep.rounds!.diff("KX-1", 3, 5)).toContain("+KX-1 4");
  }, 60_000);

  it("an unreadable lane makes GC keep everything", async () => {
    const h = await host(kind);
    const t = row("KX-1", { state: "in_progress" });
    await h.store.put("ticket", t, { actor: "product-manager" });
    const wt = await h.dep.worktrees.open(t);
    write("n.txt", "x\n")(wt.path);
    await upsertChangeRequest(h.dep, { ticket: t, author: "engineer-1", worktree: wt, change: await h.dep.worktrees.capture(wt), actor: "engineer-1" });
    const sha = readRounds(trees(h.store), "KX-1")[0].files["n.txt"].after!.sha;
    fs.writeFileSync(path.join(trees(h.store), "lanes/KX-5.json"), "{");
    await h.dep.worktrees.gc(h.store);
    expect(fs.existsSync(path.join(trees(h.store), "objects", sha.slice(0, 2), sha))).toBe(true);
  }, 60_000);
});

describe("start over (ORG-196)", () => {
  const red = write("test.js", "console.error('1 failing'); process.exit(1);\n");
  const L2 = { risk: "L2" as const };

  it("forks an L2 ticket once from a clean checkout; the green attempt goes to review", async () => {
    const h = await host("checkpoint");
    await h.store.put("ticket", row("KX-1", L2), { actor: "product-manager" });
    let clean = false;
    const asked = scripted(h.dep, [red, (at) => append("test.js", "// still\n")(at), (at) => {
      clean = !fs.readFileSync(path.join(at, "test.js"), "utf8").includes("process.exit(1);\n// still");
      append("src/greet.js", "// other way\n")(at);
    }]);
    const r = await runEngineerStage(h.dep, "KX-1");
    expect(r).toMatchObject({ ok: true, sessions: 3 });
    expect(clean).toBe(true);
    expect(asked[2].sections.find((s) => s.title === "An earlier attempt did not work")!.body).toContain("test.js");
    const cr = (await h.store.list("changeRequest")).rows[0];
    expect(cr).toMatchObject({ attempt: 2, round: 3 });
    expect(Object.keys(cr.diffstat)).toEqual(["src/greet.js"]);
    expect(readRounds(trees(h.store), "KX-1").map((x) => [x.oracle?.passed, x.attempt])).toEqual([[false, undefined], [false, undefined], [true, 2]]);
  }, 60_000);

  it("not for L1, not twice, and not over the budget", async () => {
    const h = await host("checkpoint");
    await h.store.put("ticket", row("KX-1"), { actor: "product-manager" });
    let asked = scripted(h.dep, [red, append("test.js", "// 2\n"), append("test.js", "// 3\n")]);
    expect(await runEngineerStage(h.dep, "KX-1")).toMatchObject({ ok: false, sessions: 2 });

    await h.store.put("ticket", row("KX-2", L2), { actor: "product-manager" });
    asked = scripted(h.dep, [red, append("test.js", "// 2\n"), red, append("test.js", "// 4\n"), append("test.js", "// 5\n")]);
    expect(await runEngineerStage(h.dep, "KX-2")).toMatchObject({ ok: false, sessions: 4 });
    expect(await runEngineerStage(h.dep, "KX-2")).toMatchObject({ ok: false, sessions: 2 });
    expect(asked).toHaveLength(6);

    await h.store.put("epic", { schemaVersion: 1, id: "EP-1", title: "E", intent: "i", state: "open", budget: { tokens: 10 }, createdAt: 1, updatedAt: 1 }, { actor: "ceo" });
    await h.store.put("ledger", { schemaVersion: 1, id: await h.store.nextId("ledger"), seat: "engineer-1", epicId: "EP-1", model: "m", tokensIn: 20, tokensOut: 0, wallMs: 1, steps: 1, at: 1 }, { actor: "engineer-1" });
    await h.store.put("ticket", row("KX-3", L2), { actor: "product-manager" });
    scripted(h.dep, [red, append("test.js", "// 2\n"), append("test.js", "// 3\n")]);
    expect(await runEngineerStage(h.dep, "KX-3")).toMatchObject({ sessions: 2 });
  }, 60_000);
});

describe.each(KINDS)("undo epic (ORG-195) on %s trees", (kind) => {
  async function two() {
    const h = await host(kind, { "src/a.js": "1\n2\n3\n4\n5\n6\n7\n8\n" });
    await epic(h.store);
    await land(h, "KX-1", (at) => write("src/a.js", "ONE\n2\n3\n4\n5\n6\n7\n8\n")(at));
    await land(h, "KX-2", (at) => (write("src/a.js", "ONE\n2\n3\nFOUR\n5\n6\n7\n8\n")(at), write("src/new.js", "new\n")(at)));
    return h;
  }

  it("takes every landing off, keeps the user's later edits, and is one checkpoint", async () => {
    const h = await two();
    repo.write("src/a.js", "ONE\n2\n3\nFOUR\n5\n6\n7\nMINE\n");
    const r = await undoEpic(h.dep, "EP-1");
    expect(r).toMatchObject({ ok: true, reverted: ["KX-1", "KX-2"], checkpoints: [expect.any(String)] });
    expect(repo.read("src/a.js")).toBe("1\n2\n3\n4\n5\n6\n7\nMINE\n");
    expect(fs.existsSync(path.join(repo.root, "src/new.js"))).toBe(false);
    expect((await h.store.list("ticket")).rows.map((t) => t.state)).toEqual(["cancelled", "cancelled"]);
    expect((await h.store.get("epic", "EP-1"))?.state).toBe("cancelled");
    expect((await h.store.list("incident")).rows.map((i) => [i.culprit, i.state, i.revertCheckpointId]).sort()).toEqual([["KX-1", "resolved", r.checkpoints[0]], ["KX-2", "resolved", r.checkpoints[0]]]);
    expect(listLandingRecords(h.dep).map((x) => x.work?.status)).toEqual(["reverted", "reverted"]);
    expect(hasRevertJournal(h.dep)).toBe(false);
    expect(await undoEpic(h.dep, "EP-1")).toMatchObject({ ok: false, reason: "EP-1 has nothing on the tree" });
  }, 60_000);

  it("a conflict, a red tree, or work in flight stops it with nothing changed", async () => {
    const h = await two();
    const tree = "ONE\n2\n3\nhand edit\n5\n6\n7\n8\n";
    repo.write("src/a.js", tree);
    expect(await undoEpic(h.dep, "EP-1")).toMatchObject({ ok: false, reason: expect.stringContaining("src/a.js") });
    expect(repo.read("src/a.js")).toBe(tree);
    repo.write("src/a.js", "ONE\n2\n3\nFOUR\n5\n6\n7\n8\n");
    const test = repo.read("test.js");
    repo.write("test.js", "if (!require('fs').existsSync('src/new.js')) process.exit(1);\n");
    expect(await undoEpic(h.dep, "EP-1")).toMatchObject({ ok: false, reason: expect.stringContaining("is red") });
    repo.write("test.js", test);
    await h.store.put("ticket", row("KX-3", { state: "in_review" }), { actor: "product-manager" });
    expect(await undoEpic(h.dep, "EP-1")).toMatchObject({ ok: false, reason: expect.stringContaining("KX-3 is still in work") });
    expect(fs.existsSync(path.join(repo.root, "src/new.js"))).toBe(true);
    expect((await h.store.list("incident")).rows).toEqual([]);
  }, 60_000);

  it("is finished by the next run when the process dies half way", async () => {
    const h = await two();
    const writeAll = h.dep.lander.write;
    h.dep.lander.write = async (files) => {
      const [first] = files;
      await writeAll.call(h.dep.lander, new Map([first]));
      throw new Error("killed");
    };
    await expect(undoEpic(h.dep, "EP-1")).rejects.toThrow("killed");
    expect(fs.existsSync(revertJournalPath(h.dep))).toBe(true);
    h.dep.lander.write = writeAll;
    expect(await recoverReverts(h.dep)).toMatchObject([{ outcome: "finished" }]);
    expect(repo.read("src/a.js")).toBe("1\n2\n3\n4\n5\n6\n7\n8\n");
    expect((await h.store.list("ticket")).rows.map((t) => t.state)).toEqual(["cancelled", "cancelled"]);
    expect((await h.store.get("epic", "EP-1"))?.state).toBe("cancelled");
  }, 60_000);
});

describe("why is this here (ORG-194)", () => {
  it("answers from the records, newest first, and says what no longer holds", async () => {
    const h = await host("checkpoint");
    await epic(h.store);
    await land(h, "KX-1", append("src/greet.js", "// one\n"));
    await land(h, "KX-2", append("src/greet.js", "// two\n"));
    updateLandingRecord(h.dep, listLandingRecords(h.dep)[0], (r) => ({ ...r, work: { ...r.work!, status: "off_tree", reason: "a checkpoint from before this landing was restored", memoriesMade: [{ id: "7", kind: "state", scope: "file:src/greet.js", closed: { at: "x", by: "off_tree" } }] } }));
    const why = await whyFile(h.dep, "./src/greet.js", { memory: { recall: async () => [], titles: async () => new Map([["7", "Greeting lives here"]]) } });
    expect(why.landings.map((l) => [l.ticketId, l.status, l.author, l.reviewers, l.check])).toEqual([
      ["KX-2", "live", "engineer-1", ["tech-lead"], "npm test --silent"],
      ["KX-1", "off_tree", "engineer-1", ["tech-lead"], "npm test --silent"],
    ]);
    const md = formatWhyFile(why);
    expect(md).toContain("## KX-2 Work KX-2");
    expect(md).toContain("state (no longer true): Greeting lives here");
    expect(formatWhyFile(await whyFile(h.dep, "nothing.js"))).toContain("has not changed this file");
  }, 60_000);
});

describe("on checkpoint trees (ORG-198)", () => {
  it("on-call bisects and reverts the landing that broke the tree", async () => {
    const h = await host("checkpoint");
    await epic(h.store);
    await land(h, "KX-1", append("src/greet.js", "// fine\n"));
    await land(h, "KX-2", write("src/bug.js", "latent\n"));
    await land(h, "KX-3", append("src/greet.js", "// also fine\n"));
    repo.write("test.js", "if (require('fs').existsSync('src/bug.js')) { console.error('1 failing'); process.exit(1); }\n");
    h.dep.runSeat = (async () => ({ ok: false, error: "no model" })) as never;
    expect(await reportRedTree(h.dep, { trigger: "npm test", source: "user_build" })).toMatchObject({ outcome: "reverted", culprit: "KX-2" });
    expect(fs.existsSync(path.join(repo.root, "src/bug.js"))).toBe(false);
    expect(repo.read("src/greet.js")).toContain("// also fine");
  }, 60_000);

  it("survives many landings without leaving anything behind", async () => {
    const h = await host("checkpoint");
    await epic(h.store);
    for (let i = 1; i <= 8; i++) {
      await land(h, `KX-${i}`, write(`src/f${i}.js`, `${i}\n`));
      await h.store.put("ticket", { ...(await h.store.get("ticket", `KX-${i}`))!, state: "done" }, { actor: "ceo" });
      await gcDepartment(h.dep);
    }
    expect(fs.readdirSync(path.join(trees(h.store), "manifests"))).toEqual([]);
    expect(fs.readdirSync(path.join(path.dirname(h.store.info.path), "worktrees"))).toEqual([]);
    const blobs = fs.readdirSync(path.join(trees(h.store), "objects")).flatMap((d) => fs.readdirSync(path.join(trees(h.store), "objects", d)));
    expect(blobs).toHaveLength(8); // one file per landed ticket's single kept round
  }, 120_000);
});
