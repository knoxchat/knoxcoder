/**
 * QA stage (ORG-028): prove it works on the approved head.
 *
 *  approved → qa (QA seat)
 *  SDET session in the ticket worktree: tests-only write scope (charter
 *  ceiling ∩ ticket scope); `testEditGuard` still applies in the gate.
 *  If the SDET changed the diff, the new head goes back to review
 *  (`qa → in_review`): an approval never covers code it did not read.
 *  Otherwise code runs the test command and writes a TestReport bound to the
 *  head. `newTests` are the test files in the diff (from code, not from the
 *  model). A red run, a bug ticket without a test, or the SDET's own
 *  `reject` (with its reasons) → `changes_requested`. A `pass` never turns a
 *  red run green.
 *  Green → `queued`, or `security_review` when a risk rule asked for it.
 */

import { pickSeat, type Department } from "../department";
import { classifyWrite } from "../policy";
import { ORG_SCHEMA_VERSIONS, type TestReport } from "../types";
import { currentChangeRequest, loadWorkflowFacts, testsValid, transitionTicket } from "../workflow";
import { actorFor, filePatchSections, mustTicket, readPatch, upsertChangeRequest, type StageOutcome } from "./common";

export interface QaStageResult extends StageOutcome {
  qa?: string;
  testReportId?: string;
  /** The SDET changed tests: the ticket went back to review. */
  rereview?: boolean;
  output?: string;
}

export async function runQaStage(dep: Department, ticketId: string): Promise<QaStageResult> {
  let ticket = await mustTicket(dep, ticketId, ["approved", "qa"]);
  const cr = await currentChangeRequest(dep.store, ticketId);
  if (!cr) {
    return { ok: false, ticket, reason: "no change request" };
  }
  const qa = await pickSeat(dep, "qa", { exclude: [cr.author] });
  if (!qa) {
    return { ok: false, ticket, reason: "no QA seat" };
  }
  const actor = actorFor(dep, qa.seat.id);
  if (ticket.state === "approved") {
    ticket = await transitionTicket(dep.store, dep.env, { ticketId, to: "qa", actor, now: dep.now() });
  }
  const worktree = await dep.worktrees.open(ticket);
  const head = cr.headDiffHash;
  const session = await dep.runSeat({
    seatId: qa.seat.id,
    output: "test_report",
    ticket,
    worktree,
    sections: [
      {
        title: `Change under test: ${cr.id}`,
        body: Object.entries(cr.diffstat)
          .map(([f, s]) => `${f} +${s.added} -${s.removed}`)
          .join("\n"),
      },
    ],
    task: `Test ${ticket.id}. Check that tests prove each acceptance criterion; add or extend tests only where one is missing (test files only). Run them. ${
      ticket.type === "bug" ? "This is a bug fix: a test must reproduce the bug." : ""
    } Finish with your report.`,
  });
  if (!session.ok) {
    dep.log(`${ticketId}: QA session failed (${session.error}); running the tests anyway`);
  }

  // Did the SDET change the diff? Then the approval no longer covers it.
  const change = await dep.worktrees.capture(worktree);
  if (change.files.length && change.diffHash !== head) {
    // Exact per-file comparison: any non-test file whose hunks moved was touched by QA.
    const before = filePatchSections(readPatch(cr) ?? "");
    const after = filePatchSections(change.patch);
    const touched = new Set([...before.keys(), ...after.keys()].filter((f) => before.get(f) !== after.get(f)));
    const nonTest = [...touched].filter((f) => classifyWrite(f) !== "tests");
    if (nonTest.length) {
      // Policy should make this impossible; refuse to carry it forward.
      return { ok: false, ticket, qa: qa.seat.id, reason: `QA changed non-test files: ${nonTest.join(", ")}` };
    }
    const verify = await dep.verifier.verify({ root: worktree.path, ide: worktree.ide, purpose: "worktree", note: worktree.warning });
    await upsertChangeRequest(dep, { ticket, author: cr.author, worktree, change, oracle: verify.oracle, actor: qa.seat.id });
    ticket = await transitionTicket(dep.store, dep.env, {
      ticketId,
      to: "in_review",
      actor,
      reason: "QA extended the tests; the new diff needs review",
      now: dep.now(),
    });
    return { ok: true, ticket, qa: qa.seat.id, rereview: true };
  }

  const run = await dep.verifier.verify({ root: worktree.path, ide: worktree.ide, purpose: "tests", note: worktree.warning });
  const newTests = Object.keys(cr.diffstat).filter((f) => classifyWrite(f) === "tests");
  const report: TestReport = {
    schemaVersion: ORG_SCHEMA_VERSIONS.testReport as 1,
    id: await dep.store.nextId("testReport"),
    ticketId,
    changeRequestId: cr.id,
    diffHash: head,
    seat: qa.seat.id,
    runs: run.oracle && run.command ? [{ command: run.command, oracle: run.oracle }] : [],
    newTests,
    ...(qaRejection(session) ? { rejected: qaRejection(session) } : {}),
    createdAt: dep.now(),
  };
  const saved = await dep.store.put("testReport", report, { actor: qa.seat.id, reason: "test report" });
  const facts = await loadWorkflowFacts(dep.store, ticket, dep.env);
  const tests = testsValid(facts);
  if (!tests.ok) {
    ticket = await transitionTicket(dep.store, dep.env, {
      ticketId,
      to: "changes_requested",
      actor,
      reason: tests.reason,
      now: dep.now(),
    });
    const output = [saved.rejected?.length ? `QA: ${saved.rejected.join("\n")}` : "", run.output].filter(Boolean).join("\n");
    return { ok: true, ticket, qa: qa.seat.id, testReportId: saved.id, output, reason: tests.reason };
  }
  const to = facts.securityRequired ? "security_review" : "queued";
  ticket = await transitionTicket(dep.store, dep.env, { ticketId, to, actor, now: dep.now() });
  return { ok: true, ticket, qa: qa.seat.id, testReportId: saved.id, output: run.output };
}

/** The SDET's rejection reasons, or undefined when it passed (or its session failed). */
function qaRejection(session: { ok: boolean; output?: { verdict: "pass" | "reject"; reasons: string[]; summary: string } }): string[] | undefined {
  if (!session.ok || session.output?.verdict !== "reject") {
    return undefined;
  }
  const reasons = session.output.reasons.map((r) => r.trim().slice(0, 500)).filter(Boolean).slice(0, 20);
  return reasons.length ? reasons : [session.output.summary.trim().slice(0, 500) || "QA rejected the change"];
}
