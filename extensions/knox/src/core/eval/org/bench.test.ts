/**
 * ORG-120: the Department bench, scripted. Ten epics (see `benchEpics.ts`)
 * through the real stack with a deterministic responder model; every epic
 * must land green with zero separation-of-duties violations, every seeded
 * bug must be caught before it lands, and the CEO acts only through the
 * inbox (L3 RFC approvals). The totals table is the scripted row of
 * `docs/org/bench.md`.
 */

import fs from "node:fs";

import { afterAll, describe, expect, it } from "vitest";

import { maxRisk } from "../../org/risk";
import { benchTable, benchTotals, type EpicMetrics } from "../../org/benchMetrics";
import { runBenchEpic, type BenchRun } from "./bench";
import { BENCH_EPICS } from "./benchEpics";

const measured: EpicMetrics[] = [];

afterAll(() => {
  if (measured.length === BENCH_EPICS.length) {
    // The scripted row for docs/org/bench.md (tokens are the scripted model's estimates).
    const table = benchTable([{ label: "Scripted (CI)", totals: benchTotals(measured) }]);
    if (process.env.KNOX_ORG_BENCH_OUT) {
      fs.writeFileSync(process.env.KNOX_ORG_BENCH_OUT, `${table}\n`);
    }
  }
});

async function check(run: BenchRun): Promise<void> {
  const { spec, result, metrics } = run;
  const ids = result.planning.tickets.map((t) => t.id);
  // The level the work ran at: intake's, raised by planning (scope paths), never lowered.
  expect(maxRisk(...result.planning.tickets.map((t) => t.risk)), `${spec.id} risk`).toBe(spec.expect.level);
  expect(run.toolErrors, `${spec.id} tool errors`).toEqual([]);
  // Every planned ticket landed, green, and was accepted.
  const states = await Promise.all(ids.map(async (id) => (await run.store.get("ticket", id))?.state));
  expect(states, `${spec.id} ticket states`).toEqual(ids.map(() => "done"));
  expect(metrics).toMatchObject({ tickets: ids.length, landed: ids.length, landedGreen: ids.length, reopened: 0, sodViolations: [], ceoInterrupts: 0 });
  expect(metrics.escaped, `${spec.id} escaped seeded bugs`).toEqual([]);
  // Final bytes.
  for (const [file, bytes] of Object.entries(spec.expect.final)) {
    expect(run.user.get(file), `${spec.id} ${file}`).toBe(bytes);
  }
  expect(spec.green((p) => run.user.get(p)), `${spec.id} final tree green`).toBe(true);
  // Green after every land; seats never wrote the user's tree.
  expect(run.afterLands.every(Boolean), `${spec.id} green after every land`).toBe(true);
  expect(run.writesOutsideWorktrees).toEqual([]);
  // Reviews never by the author.
  const crs = (await run.store.list("changeRequest")).rows;
  for (const r of (await run.store.list("review")).rows) {
    expect(r.reviewer).not.toBe(crs.find((c) => c.id === r.changeRequestId)?.author);
  }
  expect((await run.store.get("epic", result.intake.epic.id))?.state).toBe("done");
  expect(await run.store.verify()).toMatchObject({ ok: true });
}

describe("ORG-120 Department bench (scripted)", () => {
  for (const spec of BENCH_EPICS) {
    it(`${spec.id}: ${spec.label}`, async () => {
      const run = await runBenchEpic(spec);
      try {
        await check(run);
        const { metrics } = run;
        measured.push(metrics);
        const tickets = run.result.planning.tickets;
        switch (spec.id) {
          case "bug":
            expect(metrics).toMatchObject({ seeded: 1, caught: { review: 1, qa: 0, other: 0 } });
            break;
          case "flaky":
            expect(metrics).toMatchObject({ seeded: 1, caught: { review: 0, qa: 1, other: 0 } });
            break;
          case "security": {
            expect(metrics).toMatchObject({ seeded: 1, caught: { review: 1 } });
            const sec = (await run.store.list("review")).rows.filter((r) => r.reviewer === "security").sort((a, b) => a.createdAt - b.createdAt);
            expect(sec.map((r) => r.verdict)).toEqual(["request_changes", "approve"]);
            break;
          }
          case "refactor":
            expect(tickets[1].deps).toEqual([tickets[0].id]);
            expect(tickets.every((t) => t.risk === "L2")).toBe(true);
            break;
          case "parallel": {
            expect(run.result.dispatch?.stats.peakLanes).toBe(2);
            const bounced = [...run.bounces.entries()].filter(([, b]) => b.length);
            expect(bounced).toHaveLength(1);
            expect(bounced[0][0]).toBe("KX-1");
            expect(bounced[0][1][0]).toMatch(/^conflict with changes that landed on the tree: src\/config.ts/);
            break;
          }
          case "rust-borrow": {
            const reviews = (await run.store.list("review")).rows;
            expect(reviews.map((r) => r.reviewer)).toEqual(["rust-reviewer"]);
            break;
          }
        }
        // L3: an RFC by the TL, approved by an Architect and then the CEO from the inbox, then Security.
        if (tickets.some((t) => t.risk === "L3")) {
          expect(spec.expect.level).toBe("L3");
          const rfcs = (await run.store.list("rfc")).rows;
          expect(rfcs.length).toBeGreaterThanOrEqual(1);
          for (const r of rfcs) {
            expect(r.state).toBe("approved");
            expect(r.approvals.map((a) => a.seat)).toContain("ceo");
            expect(r.approvals.some((a) => run.dep.env.roleOf(a.seat) === "architect")).toBe(true);
            expect(r.approvals.some((a) => a.seat === r.author)).toBe(false);
            expect(r.adrNumber).toBeGreaterThan(0);
          }
          expect(run.ceoApprovals.sort()).toEqual(rfcs.map((r) => r.id).sort());
          const trails = await run.store.history("ticket", tickets[0].id);
          const states = trails.map((e) => (e.row as { state?: string } | null)?.state);
          expect(states).toContain("design_review");
          expect(states).toContain("security_review");
        } else {
          expect(spec.expect.level).not.toBe("L3");
          expect(run.ceoApprovals).toEqual([]);
        }
      } finally {
        await run.cleanup();
      }
    }, 60_000);
  }

  it("totals: every epic green, every seeded bug caught, zero SoD violations", () => {
    expect(measured).toHaveLength(BENCH_EPICS.length);
    const totals = benchTotals(measured);
    expect(totals).toMatchObject({ epics: 10, landedGreenRate: 1, reopenRate: 0, reviewCatchRate: 1, sodViolations: 0, ceoInterruptsPerEpic: 0 });
  });
});
