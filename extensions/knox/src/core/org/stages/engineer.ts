/**
 * Engineer stage (ORG-026): implement a ticket in its worktree, verify,
 * open the change request, and ask for review.
 *
 *  ready | changes_requested → in_progress (assignee)
 *  session (engineer charter, ticket scope, worktree IDE) → capture diff
 *  verify on the worktree (code runs the command, not the model)
 *  change request = diff + oracle; in_progress → in_review (guard: non-empty
 *  diff, green oracle, author = assignee)
 *
 * A red or missing oracle keeps the ticket `in_progress`; the next session
 * gets the verify output as context. `maxSessions` bounds the retries.
 */

import type { Department } from "../department";
import { playbookFor } from "../recipes";
import { fileScopeChange, resolveScopeChanges } from "../scopeChanges";
import { currentChangeRequest, transitionTicket } from "../workflow";
import {
  actorFor,
  findingsSection,
  lastChangeRequestReview,
  latestHandoff,
  linkedAdrs,
  markLedgerOracle,
  mustTicket,
  upsertChangeRequest,
  type StageOutcome,
} from "./common";

export interface EngineerStageResult extends StageOutcome {
  sessions: number;
  /** Recipe id of the playbook the first session started from (ORG-083). */
  playbook?: string;
  changeRequestId?: string;
  verifyOutput?: string;
}

export async function runEngineerStage(
  dep: Department,
  ticketId: string,
  options: { maxSessions?: number; extraSections?: { title: string; body: string }[] } = {},
): Promise<EngineerStageResult> {
  let ticket = await mustTicket(dep, ticketId, ["ready", "changes_requested", "in_progress"]);
  const assignee = ticket.assignee;
  if (!assignee) {
    return { ok: false, ticket, sessions: 0, reason: `${ticketId} has no assignee` };
  }
  const actor = actorFor(dep, assignee);
  if (ticket.state !== "in_progress") {
    ticket = await transitionTicket(dep.store, dep.env, { ticketId, to: "in_progress", actor, now: dep.now() });
  }
  const worktree = await dep.worktrees.open(ticket);
  const adrs = await linkedAdrs(dep, ticket);
  // ORG-083: a fresh ticket that resembles verified work starts from its playbook.
  const playbook = (await currentChangeRequest(dep.store, ticketId)) ? undefined : await playbookFor(dep.recipes, ticket);
  if (playbook) {
    dep.log(`${ticketId}: playbook from recipe ${playbook.match.recipe.id.slice(0, 12)} (score ${playbook.match.score})`);
  }
  let maxSessions = Math.max(1, Math.min(options.maxSessions ?? 2, 5));
  let extraSessions = 0;
  let scopeSection: { title: string; body: string } | undefined;
  let verifyOutput: string | undefined;
  let sessions = 0;

  for (; sessions < maxSessions; ) {
    sessions++;
    const cr = await currentChangeRequest(dep.store, ticketId);
    const review = await lastChangeRequestReview(dep, cr);
    const handoff = await latestHandoff(dep, ticketId);
    const sections = [
      ...(review && cr && review.diffHash === cr.headDiffHash ? [findingsSection(review)] : []),
      ...(verifyOutput ? [{ title: "Last verify run (red)", body: verifyOutput }] : []),
      ...(scopeSection ? [scopeSection] : []),
      ...(playbook && sessions === 1 ? [playbook.section] : []),
      ...(worktree.warning ? [{ title: "Worktree note", body: worktree.warning }] : []),
      ...(options.extraSections ?? []),
    ];
    const session = await dep.runSeat({
      seatId: assignee,
      output: "change_request",
      ticket,
      worktree,
      adrs,
      handoff,
      sections,
      task: review
        ? `Address the review findings on ${ticket.id}, then re-run the tests. Finish with your result.`
        : `Implement ${ticket.id} in this worktree until every acceptance criterion holds, with tests. Finish with your result.`,
    });
    // ORG-065: paths the engineer asked for are decided now, by code and a
    // manager seat, before the work is judged.
    if (session.ok && session.output.scopeRequests.length) {
      await fileScopeChange(dep, {
        ticket,
        from: assignee,
        paths: session.output.scopeRequests,
        reason: session.output.notes.join("\n") || session.output.summary,
      });
    }
    const scope = await resolveScopeChanges(dep, ticketId);
    ticket = scope.ticket;
    scopeSection = scope.section;
    if (scope.approved.length && extraSessions < 1) {
      // The engineer could not write those paths yet: one more session, inside the new scope.
      extraSessions++;
      maxSessions = Math.min(maxSessions + 1, 5);
    }
    const change = await dep.worktrees.capture(worktree);
    if (!change.files.length) {
      await markLedgerOracle(dep, session.ledgerId, undefined);
      verifyOutput = undefined;
      if (!session.ok) {
        return { ok: false, ticket, sessions, reason: `engineer session failed: ${session.error}` };
      }
      continue;
    }
    const verify = await dep.verifier.verify({ root: worktree.path, ide: worktree.ide, purpose: "worktree", note: worktree.warning });
    await markLedgerOracle(dep, session.ledgerId, verify.oracle);
    const saved = await upsertChangeRequest(dep, {
      ticket,
      author: assignee,
      worktree,
      change,
      oracle: verify.oracle,
      actor: assignee,
    });
    if (verify.oracle?.passed) {
      ticket = await transitionTicket(dep.store, dep.env, {
        ticketId,
        to: "in_review",
        actor,
        reason: `${saved.id} ready for review`,
        now: dep.now(),
      });
      return { ok: true, ticket, sessions, changeRequestId: saved.id, playbook: playbook?.match.recipe.id };
    }
    if (!verify.oracle) {
      // Nothing an engineer writes changes whether the command can run.
      return { ok: false, ticket, sessions, changeRequestId: saved.id, verifyOutput: verify.output, reason: `the worktree could not be verified: ${verify.output.split("\n")[0].slice(0, 300)}` };
    }
    verifyOutput = `${verify.command ?? "(no command)"}\n${verify.output}`;
    dep.log(`${ticketId}: verify red after session ${sessions}`);
  }
  return {
    ok: false,
    ticket,
    sessions,
    verifyOutput,
    reason: verifyOutput ? "the worktree did not verify green" : "the engineer made no changes",
  };
}
