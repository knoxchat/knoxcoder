/**
 * Design review over the real stack (bench harness): a rejected RFC
 * goes back to its author with the findings; a design that is never
 * approved parks the ticket after two drafts and nothing is built.
 */

import { describe, expect, it } from "vitest";

import { runBenchEpic } from "./bench";
import { BENCH_EPICS } from "./benchEpics";

const depBump = BENCH_EPICS.find((s) => s.id === "dep-bump")!;
const finding = { file: "package.json", severity: "major" as const, message: "pin the lockfile too" };

describe("design review ritual", () => {
  it("rejects the first draft, approves the second, then builds", async () => {
    const run = await runBenchEpic({ ...depBump, id: "design-redo", rfcReview: (n) => (n === 1 ? [finding] : []) });
    try {
      const rfcs = (await run.store.list("rfc")).rows.sort((a, b) => a.createdAt - b.createdAt);
      expect(rfcs.map((r) => [r.id, r.state, r.author])).toEqual([
        ["RFC-1", "rejected", "tech-lead"],
        ["RFC-2", "approved", "tech-lead"],
      ]);
      expect(rfcs[1].approvals.map((a) => a.seat)).toEqual(["architect", "ceo"]);
      expect(rfcs[1].adrNumber).toBe(1);
      expect(run.ceoApprovals).toEqual(["RFC-2"]);
      const states = (await run.store.history("ticket", "KX-1")).map((e) => `${(e.row as { state?: string }).state}:${e.actor}`);
      const design = states.slice(states.indexOf("needs_design:engineering-manager"), states.indexOf("ready:architect") + 1);
      expect(design).toEqual([
        "needs_design:engineering-manager",
        "design_review:tech-lead",
        "needs_design:architect",
        "design_review:tech-lead",
        "ready:architect",
      ]);
      expect((await run.store.get("ticket", "KX-1"))?.state).toBe("done");
      expect(run.user.get("package.json")).toBe(depBump.expect.final["package.json"]);
    } finally {
      await run.cleanup();
    }
  });

  it("parks the ticket after two rejected drafts; nothing is built", async () => {
    const run = await runBenchEpic({ ...depBump, id: "design-stuck", rfcReview: () => [finding] });
    try {
      expect(run.result.design?.[0]).toMatchObject({ ticketId: "KX-1", state: "needs_design", rounds: 2, awaitingCeo: false });
      expect(run.result.design?.[0].reason).toMatch(/2 RFC drafts without approval/);
      expect((await run.store.list("rfc")).rows.map((r) => r.state)).toEqual(["rejected", "rejected"]);
      expect(run.ceoApprovals).toEqual([]);
      expect(run.result.tickets.map((t) => t.state)).toEqual(["needs_design"]);
      expect(run.user.get("package.json")).toBe(depBump.files["package.json"]);
      expect((await run.store.get("epic", "EP-1"))?.state).toBe("open");
    } finally {
      await run.cleanup();
    }
  });
});
