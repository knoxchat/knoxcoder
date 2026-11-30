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

import fsp from "node:fs/promises";
import path from "node:path";

import { enforceEpicBudget } from "../budget";
import type { Department } from "../department";
import { rebaseChange, type RebaseInput } from "../mergeQueue";
import type { Ticket } from "../types";
import type { TicketWorktree } from "../worktrees";
import { playbookFor } from "../recipes";
import { replayInTicketTree } from "../replayTicket";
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
  let worktree = await dep.worktrees.open(ticket);
  // ORG-193: the checkout was lost (not reused) but its last round was kept.
  if (!worktree.reused && dep.rounds) {
    const restored = await restoreLastRound(dep, ticket, worktree).catch((error) => {
      dep.log(`${ticketId}: last round not restored (${error instanceof Error ? error.message : String(error)})`);
      return undefined;
    });
    worktree = restored ?? worktree;
  }
  const adrs = await linkedAdrs(dep, ticket);
  // ORG-083: a fresh ticket that resembles verified work starts from its playbook.
  const playbook = (await currentChangeRequest(dep.store, ticketId)) ? undefined : await playbookFor(dep.recipes, ticket);
  if (playbook) {
    dep.log(`${ticketId}: playbook from recipe ${playbook.match.recipe.id.slice(0, 12)} (score ${playbook.match.score})`);
  }
  // ORG-187 (opt-in): the same request, verified before, starts from its verified bytes.
  if (playbook && dep.recipeReplay) {
    const replay = await replayInTicketTree(dep, ticket, worktree, playbook.match);
    dep.log(`${ticketId}: recipe replay ${replay.kind}${"reason" in replay ? ` (${replay.reason})` : ""}`);
    if (replay.kind === "applied") {
      const saved = await upsertChangeRequest(dep, { ticket, author: assignee, worktree, change: replay.change, oracle: replay.verify.oracle, actor: assignee, recipeId: replay.recipeId });
      ticket = await transitionTicket(dep.store, dep.env, { ticketId, to: "in_review", actor, reason: `${saved.id} ready for review (replayed from recipe ${replay.recipeId.slice(0, 12)})`, now: dep.now() });
      return { ok: true, ticket, sessions: 0, changeRequestId: saved.id, playbook: replay.recipeId };
    }
    if (replay.kind === "discarded") {
      worktree = replay.worktree;
    }
  }
  let maxSessions = Math.max(1, Math.min(options.maxSessions ?? 2, 5));
  let extraSessions = 0;
  let scopeSection: { title: string; body: string } | undefined;
  let verifyOutput: string | undefined;
  let sessions = 0;
  let reds = 0;
  let failedAttempt: { title: string; body: string } | undefined;
  let attempt: number | undefined;

  for (; sessions < maxSessions || (await startOver()); ) {
    sessions++;
    const cr = await currentChangeRequest(dep.store, ticketId);
    const review = await lastChangeRequestReview(dep, cr);
    const handoff = await latestHandoff(dep, ticketId);
    const sections = [
      ...(review && cr && review.diffHash === cr.headDiffHash ? [findingsSection(review)] : []),
      ...(verifyOutput ? [{ title: "Last verify run (red)", body: verifyOutput }] : []),
      ...(failedAttempt ? [failedAttempt] : []),
      ...(scopeSection ? [scopeSection] : []),
      ...(playbook && sessions === 1 ? [playbook.section] : []),
      ...(worktree.warning ? [{ title: "Worktree note", body: worktree.warning }] : []),
      // ORG-191: so nobody spends steps on git commands that cannot work here.
      ...(worktree.source === "checkpoint" ? [{ title: "This checkout", body: "It has no git repository, so git commands do not work here. Your change is every file that differs from how you found it; nothing needs to be committed." }] : []),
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
      attempt,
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
    reds++;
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

  /**
   * ORG-196: an L2+ ticket red twice is started over once, from a clean
   * checkout, instead of piling onto a bad one. The check picks: only a green
   * attempt goes to review. It spends the ticket's own budget.
   */
  async function startOver(): Promise<boolean> {
    if (reds < 2 || attempt || !verifyOutput || (ticket.risk !== "L2" && ticket.risk !== "L3")) {
      return false;
    }
    const cr = await currentChangeRequest(dep.store, ticketId);
    if (cr?.attempt || (await lastChangeRequestReview(dep, cr)) || (await enforceEpicBudget(dep, ticket)).parked) {
      return false;
    }
    worktree = await dep.worktrees.rebase(worktree, new Map());
    attempt = 2;
    maxSessions += Math.max(1, Math.min(options.maxSessions ?? 2, 5));
    failedAttempt = { title: "An earlier attempt did not work", body: `It touched ${Object.keys(cr?.diffstat ?? {}).join(", ") || "no files"} and stayed red. The checkout is clean again; try another way.\n${verifyOutput}` };
    verifyOutput = undefined;
    dep.log(`${ticketId}: red twice; starting over from a clean checkout`);
    return true;
  }
}

/** Put the last round of the open change request back on a checkout that had to be made again. */
async function restoreLastRound(dep: Department, ticket: Ticket, worktree: TicketWorktree): Promise<TicketWorktree | undefined> {
  const cr = await currentChangeRequest(dep.store, ticket.id);
  const last = dep.rounds!.list(ticket.id).at(-1);
  if (!cr || !last || last.crId !== cr.id || cr.state === "landed" || cr.state === "abandoned") {
    return undefined;
  }
  const versions = await dep.rounds!.versions(ticket.id, last.n);
  if (!versions || [...versions.values()].some((v) => v.binary)) {
    return undefined;
  }
  const inputs: RebaseInput[] = [];
  for (const [p, v] of versions) {
    inputs.push({ path: p, base: v.base, result: v.result, binary: false, current: (await dep.worktrees.versions(worktree, [p])).get(p)?.base });
  }
  const rebased = rebaseChange(inputs);
  if (!rebased.ok) {
    dep.log(`${ticket.id}: round ${last.n} no longer fits the tree (${rebased.conflicts.map((c) => c.path).join(", ")})`);
    return undefined;
  }
  const back = await dep.worktrees.rebase(worktree, rebased.files);
  for (const [p, v] of versions) {
    if (v.exec && rebased.files.get(p) !== undefined) {
      await fsp.chmod(path.join(back.path, p), 0o755).catch(() => undefined);
    }
  }
  dep.log(`${ticket.id}: restored round ${last.n} on a new checkout`);
  return back;
}
