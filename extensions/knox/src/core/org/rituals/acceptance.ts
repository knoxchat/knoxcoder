/**
 * PM acceptance (ORG-030): tick each acceptance criterion with evidence.
 *
 * Code lists the evidence that exists (`ev-1 …`): oracle runs on the
 * worktree and the integrated tree, QA test runs, and test files in the
 * diff when the QA run on that head passed. The PM seat maps criteria to
 * evidence ids. Code then ticks a criterion only if the id is one it
 * offered *and* that evidence passed. An unknown id, a failing run, or "met"
 * without an id leaves the criterion open.
 *
 * All met → `landed → accepted → done`, and the ticket worktree is GC'd.
 * Otherwise the open criteria move to a follow-up ticket (same scope) and
 * this ticket stays `landed` for the CEO to accept (`ceo` evidence) or not.
 */

import { seatsWithRole, type Department } from "../department";
import { ORG_SCHEMA_VERSIONS, evidencePasses, type Evidence, type Ticket } from "../types";
import { currentChangeRequest, transitionTicket } from "../workflow";
import { actorFor, mustTicket } from "../stages/common";

export interface EvidenceCandidate {
  id: string;
  label: string;
  evidence: Evidence;
}

export interface AcceptanceResult {
  ok: boolean;
  ticket: Ticket;
  accepted: boolean;
  open: string[];
  followUp?: string;
  reason?: string;
}

/** Everything that could back a criterion, numbered. Code-built. */
export async function evidenceCandidates(dep: Department, ticket: Ticket): Promise<EvidenceCandidate[]> {
  const out: EvidenceCandidate[] = [];
  const push = (label: string, evidence: Evidence) => out.push({ id: `ev-${out.length + 1}`, label, evidence });
  const cr = await currentChangeRequest(dep.store, ticket.id);
  if (!cr) {
    return out;
  }
  for (const oracle of cr.oracles) {
    push(`${oracle.kind} ${oracle.command ?? ""} → ${oracle.passed ? "pass" : "fail"}`.replace(/\s+/g, " "), {
      kind: "oracle",
      oracle,
    });
  }
  const { rows } = await dep.store.list("testReport");
  const reports = rows
    .filter((r) => r.changeRequestId === cr.id && r.diffHash === cr.headDiffHash)
    .sort((a, b) => a.createdAt - b.createdAt);
  const latest = reports.at(-1);
  for (const run of latest?.runs ?? []) {
    push(`QA run ${run.command} → ${run.oracle.passed ? "pass" : "fail"}`, { kind: "test", name: run.command.slice(0, 500), passed: run.oracle.passed });
  }
  const greenRun = Boolean(latest && latest.runs.length && latest.runs.every((r) => r.oracle.passed));
  for (const file of latest?.newTests ?? []) {
    push(`test file ${file} (in the green QA run: ${greenRun ? "yes" : "no"})`, { kind: "test", name: file, passed: greenRun });
  }
  return out;
}

export async function runAcceptance(dep: Department, ticketId: string): Promise<AcceptanceResult> {
  const ticket = await mustTicket(dep, ticketId, ["landed"]);
  const pm = seatsWithRole(dep.chart, "product-manager")[0];
  if (!pm) {
    return { ok: false, ticket, accepted: false, open: ticket.acceptance.map((a) => a.id), reason: "no Product Manager seat" };
  }
  const candidates = await evidenceCandidates(dep, ticket);
  const session = await dep.runSeat({
    seatId: pm.seat.id,
    output: "acceptance",
    ticket,
    sections: [
      {
        title: "Evidence on record",
        body: candidates.length ? candidates.map((c) => `${c.id}: ${c.label}`).join("\n") : "(none)",
      },
    ],
    task: `Accept or reject ${ticket.id} against its acceptance criteria. For each criterion, cite the one evidence id that proves it, or mark it not met.`,
  });
  const byId = new Map(candidates.map((c) => [c.id, c]));
  const verdicts = session.ok ? session.output.criteria : [];
  const acceptance = ticket.acceptance.map((ac) => {
    if (ac.met) {
      return ac;
    }
    const v = verdicts.find((x) => x.id === ac.id);
    const cand = v?.met && v.evidence ? byId.get(v.evidence) : undefined;
    return cand && evidencePasses(cand.evidence) ? { ...ac, met: true, evidence: cand.evidence } : ac;
  });
  let next: Ticket = { ...ticket, acceptance, updatedAt: Math.max(dep.now(), ticket.updatedAt) };
  next = await dep.store.put("ticket", next, { actor: pm.seat.id, reason: "acceptance review" });
  const open = acceptance.filter((a) => !a.met).map((a) => a.id);
  const actor = actorFor(dep, pm.seat.id);

  if (!open.length) {
    next = await transitionTicket(dep.store, dep.env, { ticketId, to: "accepted", actor, now: dep.now() });
    next = await transitionTicket(dep.store, dep.env, { ticketId, to: "done", actor, now: dep.now() });
    await dep.worktrees.release(ticketId).catch(() => undefined);
    return { ok: true, ticket: next, accepted: true, open };
  }

  const now = dep.now();
  const followUp: Ticket = {
    schemaVersion: ORG_SCHEMA_VERSIONS.ticket as 1,
    id: await dep.store.nextId("ticket"),
    epicId: ticket.epicId,
    type: ticket.type,
    title: `Follow-up: ${ticket.title}`.slice(0, 200),
    description: `Criteria from ${ticket.id} that had no passing evidence at acceptance.`,
    acceptance: acceptance
      .filter((a) => !a.met)
      .map((a, i) => ({ id: `ac-${i + 1}`, text: a.text, met: false })),
    scope: ticket.scope,
    priority: ticket.priority,
    risk: ticket.risk,
    state: "intake",
    reporter: pm.seat.id,
    deps: [ticket.id],
    createdAt: now,
    updatedAt: now,
  };
  await dep.store.put("ticket", followUp, { actor: pm.seat.id, reason: `follow-up for ${ticket.id}` });
  return {
    ok: true,
    ticket: next,
    accepted: false,
    open,
    followUp: followUp.id,
    reason: session.ok ? `criteria without passing evidence: ${open.join(", ")}` : `acceptance session failed: ${session.error}`,
  };
}
