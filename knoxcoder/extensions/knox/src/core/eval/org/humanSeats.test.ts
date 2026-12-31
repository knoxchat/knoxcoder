/**
 * ORG-145: a person holds the tech-lead seat that owns src/ui/**. The lane
 * stops in review without a model session, the person is asked once per
 * head, reminded past the SLA, and reviews from the inbox under the same
 * rules as a seat (rule-picked reviewer, bound to the head, guards move
 * the ticket). After a request_changes the engineer reworks it, the person
 * approves the new head, and the epic finishes.
 */

import { afterEach, describe, expect, it } from "vitest";

import { applyCeoAction, buildBoardSnapshot } from "../../org/board";
import { orgHookEventsFor } from "../../org/hooks";
import { pendingHumanReviews, remindHumanSeats } from "../../org/humanSeats";
import { epicsToContinue } from "../../org/resume";
import { continueEpic, runEpic } from "../../org/runEpic";
import { buildOrgChart } from "../../org/orgChart";
import { loadBuiltinCharters } from "../../org/roles/charter";
import { createBenchDepartment, edit, type BenchDepartment, type BenchEpicSpec } from "./bench";

const ORG_YAML = `version: 1
teams:
  - { id: core, name: Core, lead: tech-lead, owns: ["**"] }
  - { id: ui, name: UI, lead: ui-lead, owns: ["src/ui/**"] }
seats:
  - { id: head-of-engineering, charter: head-of-engineering }
  - { id: product-manager, charter: product-manager }
  - { id: architect, charter: architect }
  - { id: engineering-manager, charter: engineering-manager, team: core }
  - { id: tech-lead, charter: tech-lead, team: core }
  - { id: ui-lead, charter: tech-lead, team: ui, holder: human, slaHours: 4 }
  - { id: engineer, charter: engineer, team: core, count: 2 }
  - { id: qa, charter: qa, team: core }
  - { id: security, charter: security, onDemand: true }
  - { id: release, charter: release }
`;

const spec: BenchEpicSpec = {
  id: "human-seat",
  label: "human seat",
  message: "Make the button label in src/ui/button.ts say Save.",
  files: { "src/ui/button.ts": 'export const LABEL = "Ok";\n' },
  tickets: [{ title: "Button says Save", type: "feature", description: "", acceptance: ["LABEL is Save"], scope: ["src/ui/button.ts"], deps: [] }],
  engineer: (v) => {
    const f = v.files.get("src/ui/button.ts") ?? "";
    return f.includes('"Ok"') ? [edit("src/ui/button.ts", '"Ok"', '"save"')] : f.includes('"save"') ? [edit("src/ui/button.ts", '"save"', '"Save"')] : [];
  },
  review: () => {
    throw new Error("no model reviews for the person");
  },
  green: (read) => (read("src/ui/button.ts") ?? "").includes("LABEL"),
  expect: { level: "L1", final: {} },
};

let bench: BenchDepartment | undefined;
afterEach(async () => {
  await bench?.cleanup();
  bench = undefined;
});

describe("human teammates as seats (ORG-145)", () => {
  it("waits for the person, reminds past the SLA, and takes their review under the seat rules", async () => {
    bench = await createBenchDepartment(spec, { orgYaml: ORG_YAML });
    const dep = bench.dep;
    const ctx = { store: dep.store, chart: dep.chart, ownership: dep.ownership, env: dep.env, now: dep.now };

    const run = await runEpic(dep, { message: spec.message });
    if (run.kind !== "epic") throw new Error("expected an epic");
    const ticketId = run.planning.tickets[0].id;
    expect(run.tickets[0]).toMatchObject({ state: "in_review" });
    expect(run.tickets[0].stopped).toMatch(/waiting for ui-lead/);
    // No review session ran: no ledger row for the person, no review row.
    expect((await dep.store.list("ledger")).rows.some((l) => l.seat === "ui-lead")).toBe(false);
    expect((await dep.store.list("review")).rows).toHaveLength(0);

    // Asked once (a memo + the ReviewRequested hook), shown in the inbox with the seat's SLA as deadline.
    const asked = (await dep.store.list("memo")).rows.filter((m) => m.subject.startsWith("Review requested:"));
    expect(asked).toHaveLength(1);
    expect(orgHookEventsFor({ kind: "memo", row: asked[0], actor: "engineering-manager" })).toEqual([
      expect.objectContaining({ event: "ReviewRequested", payload: expect.objectContaining({ match: "ui-lead" }) }),
    ]);
    const board = await buildBoardSnapshot(ctx);
    const item = board.inbox.find((i) => i.kind === "review")!;
    expect(item).toMatchObject({ seat: "ui-lead", blocking: [ticketId] });
    expect(item.deadline! - item.createdAt).toBe(4 * 3_600_000);
    // A second pass over the same head asks no again.
    await continueEpic(dep, run.intake.epic.id);
    expect((await dep.store.list("memo")).rows.filter((m) => m.subject.startsWith("Review requested:"))).toHaveLength(1);

    // SLA: nothing before 4 h, one reminder after, not repeated within the period.
    expect(await remindHumanSeats(ctx)).toEqual([]);
    const late = { ...ctx, now: () => item.createdAt + 5 * 3_600_000 };
    expect((await remindHumanSeats(late)).map((m) => m.to)).toEqual([{ kind: "seat", seat: "ui-lead" }]);
    expect(await remindHumanSeats(late)).toEqual([]);
    expect(await remindHumanSeats({ ...ctx, now: () => item.createdAt + 10 * 3_600_000 })).toHaveLength(1);

    // The rules: not another seat, not a stale head, request_changes needs a reason.
    const base = { action: "submitReview" as const, seat: "ui-lead", changeRequestId: item.changeRequestId!, diffHash: item.diffHash! };
    expect((await applyCeoAction(ctx, { ...base, seat: "tech-lead", verdict: "approve" })).error).toMatch(/not a seat a person holds/);
    expect((await applyCeoAction(ctx, { ...base, diffHash: "0".repeat(64), verdict: "approve" })).error).toMatch(/moved/);
    expect((await applyCeoAction(ctx, { ...base, verdict: "request_changes" })).error).toMatch(/what needs to change/);
    expect((await applyCeoAction(ctx, { ...base, verdict: "approve", findings: [{ file: "src/ui/button.ts", severity: "blocker", message: "no" }] })).ok).toBe(false);

    // Request changes → the epic resumes, the engineer reworks, the person is asked about the new head.
    const action = { ...base, verdict: "request_changes" as const, summary: "Capitalise it: Save" };
    const rc = await applyCeoAction(ctx, action);
    expect(rc.ok).toBe(true);
    expect((await dep.store.get("ticket", ticketId))?.state).toBe("changes_requested");
    expect(await epicsToContinue(ctx, action, rc)).toEqual([run.intake.epic.id]);
    await continueEpic(dep, run.intake.epic.id);
    expect((await dep.store.get("ticket", ticketId))?.state).toBe("in_review");
    const again = (await pendingHumanReviews(ctx))[0];
    expect(again.changeRequest.headDiffHash).not.toBe(item.diffHash);
    // The old head's review cannot approve the new one.
    expect((await applyCeoAction(ctx, { ...base, verdict: "approve" })).error).toMatch(/moved/);
    expect((await dep.store.list("memo")).rows.filter((m) => m.subject.startsWith("Review requested:"))).toHaveLength(2);

    const ok = await applyCeoAction(ctx, { ...base, diffHash: again.changeRequest.headDiffHash, verdict: "approve" });
    expect(ok.ok).toBe(true);
    const review = (await dep.store.list("review")).rows.find((r) => r.verdict === "approve")!;
    expect(review).toMatchObject({ reviewer: "ui-lead", diffHash: again.changeRequest.headDiffHash });
    await continueEpic(dep, run.intake.epic.id);
    expect((await dep.store.get("ticket", ticketId))?.state).toBe("done");
    expect(bench.user.get("src/ui/button.ts")).toContain('"Save"');
    expect(await pendingHumanReviews(ctx)).toEqual([]);
  }, 60_000);

  it("refuses slaHours on an agent seat", () => {
    const built = buildOrgChart(
      { version: 1, seats: [{ id: "head-of-engineering", charter: "head-of-engineering" }, { id: "tech-lead", charter: "tech-lead", slaHours: 2 }, { id: "engineer", charter: "engineer" }, { id: "release", charter: "release" }] },
      loadBuiltinCharters(),
      { preset: "solo" },
    );
    expect(built.ok).toBe(false);
  });
});
