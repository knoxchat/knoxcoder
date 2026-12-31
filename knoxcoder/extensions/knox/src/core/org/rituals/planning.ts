/**
 * Planning ritual (ORG-025): PM writes tickets, EM staffs them, code files
 * them.
 *
 *  1. PM seat → `plan` (tickets with checkable acceptance criteria and scope
 *     paths; zod rejects a ticket without either, and the seat gets one
 *     repair round). Steps of the chat's task plan (`planStore`) are given to
 *     the PM as a section to turn into tickets.
 *  2. Code creates each ticket (`intake → triaged`, actor PM). Risk is the
 *     rule level of the ticket's own text and scope, never lower than the
 *     epic's. Dependency indexes must point to earlier tickets; anything else
 *     is dropped (no cycles by construction).
 *  3. EM seat → `staffing` (estimate, engineer seat, extra deps). Code
 *     validates each seat; a missing or invalid one is replaced by the
 *     least-loaded engineer. A ticket with no estimate from either seat stays
 *     `triaged`, and the result says so.
 *  4. `triaged → ready` through the workflow guard (AC, scope, estimate);
 *     L3 tickets go to `needs_design` instead (RFC first).
 */

import { pastWorkSection } from "../pastWork";
import { pickSeat, repoIds, seatsWithRole, type Department } from "../department";
import type { PlanOutput, StaffingOutput } from "../outputs";
import { assessRisk, maxRisk } from "../risk";
import {
  ESTIMATE_POINTS,
  ORG_SCHEMA_VERSIONS,
  type Epic,
  type RiskLevel,
  type Ticket,
} from "../types";
import { fileEpicContracts } from "../contracts";
import { unorderedOverlaps } from "../scopeOverlap";
import { transitionTicket } from "../workflow";
import type { TaskPlan } from "../../tools/planStore";

export interface PlanningResult {
  ok: boolean;
  error?: string;
  tickets: Ticket[];
  /** Tickets left in `triaged` and why. */
  notReady: { id: string; reason: string }[];
  pm: string;
  em?: string;
  /**
   * Ticket pairs whose scopes may overlap with no dependency between them
   * (ORG-063). The dispatcher runs each pair one after the other.
   */
  overlaps?: { a: string; b: string; globs: [string, string] }[];
}

/** Plan steps as a data section for the PM (ORG-025 import). */
export function planStepsSection(plan: TaskPlan | undefined): { title: string; body: string } | undefined {
  const steps = plan?.steps.filter((s) => s.status === "pending" || s.status === "in_progress") ?? [];
  if (!plan || !steps.length) {
    return undefined;
  }
  return {
    title: `Task plan from the chat: ${plan.title}`,
    body: steps.map((s, i) => `${i + 1}. ${s.title}`).join("\n"),
  };
}

/** Keep only deps on earlier tickets in the same plan. */
export function sanitizeDeps(deps: readonly number[], index: number): number[] {
  return [...new Set(deps.filter((d) => Number.isInteger(d) && d >= 0 && d < index))].sort((a, b) => a - b);
}

function ticketRisk(dep: Department, epicRisk: RiskLevel, t: PlanOutput["tickets"][number]): RiskLevel {
  return maxRisk(
    epicRisk,
    assessRisk({ text: `${t.title}\n${t.description}`, paths: t.scope, riskyPaths: dep.chart.riskyPaths }).level,
  );
}

export async function runPlanning(
  dep: Department,
  input: {
    epic: Epic;
    risk: RiskLevel;
    plan?: TaskPlan;
    /** ORG-147: extra data sections for the PM (the PRD's requirements). */
    sections?: { title: string; body: string }[];
    /** ORG-147: extra lines for the PM's task (replaces the CEO request block when set). */
    brief?: string;
    /** ORG-147: tickets this rule sends to design review whatever their risk. */
    needsDesign?: (ticket: Ticket) => boolean;
  },
): Promise<PlanningResult> {
  const pm = seatsWithRole(dep.chart, "product-manager")[0] ?? seatsWithRole(dep.chart, "head-of-engineering")[0];
  if (!pm) {
    return { ok: false, error: "no Product Manager seat", tickets: [], notReady: [], pm: "" };
  }
  const repos = repoIds(dep);
  const repoSection = repos.length
    ? {
        title: "Repos (multi-repo org)",
        body: [
          `Primary repo: no "repo" field. Other repos: ${repos.join(", ")}.`,
          "Each ticket's scope is relative to its repo. Put interface or API changes in the providing repo's ticket first and make consumers depend on it; use landWith for changes that must land in two repos at once.",
        ].join("\n"),
      }
    : undefined;
  // ORG-184: what was done before, and what went wrong there.
  const past = await pastWorkSection(dep, `${input.epic.title}\n${input.epic.intent}`).catch(() => undefined);
  const sections = [planStepsSection(input.plan), repoSection, past, ...(input.sections ?? [])].filter((s): s is { title: string; body: string } => Boolean(s));
  const planned = await dep.runSeat({
    seatId: pm.seat.id,
    output: "plan",
    epicId: input.epic.id,
    sections,
    memoryQuery: `${input.epic.title}\n${input.epic.intent}`,
    task: [
      `Plan epic ${input.epic.id}: ${input.epic.title}.`,
      "Break it into the fewest tickets that can each be built, reviewed, tested, and landed on their own.",
      "Every ticket needs checkable acceptance criteria and scope paths (workspace-relative globs, including where its tests go).",
      "Read the code first if you need to find the right paths.",
      "",
      ...(input.brief ? [input.brief] : ["CEO request:", input.epic.intent]),
    ].join("\n"),
  });
  if (!planned.ok) {
    return { ok: false, error: `planning failed: ${planned.error}`, tickets: [], notReady: [], pm: pm.seat.id };
  }
  const plan = planned.output;

  // 2. File the tickets as the PM.
  const tickets: Ticket[] = [];
  for (const [index, t] of plan.tickets.entries()) {
    const now = dep.now();
    const id = await dep.store.nextId("ticket");
    const ticket: Ticket = {
      schemaVersion: ORG_SCHEMA_VERSIONS.ticket as 1,
      id,
      epicId: input.epic.id,
      type: t.type,
      title: t.title,
      description: t.description,
      acceptance: t.acceptance.map((text, i) => ({ id: `ac-${i + 1}`, text, met: false })),
      scope: t.scope,
      priority: t.priority === "P0" || t.priority === "P1" ? "P2" : (t.priority ?? "P2"),
      risk: ticketRisk(dep, input.risk, t),
      estimate: t.estimate,
      state: "intake",
      reporter: pm.seat.id,
      deps: sanitizeDeps(t.deps, index).map((d) => tickets[d].id),
      // ORG-141: an unknown repo name falls back to the primary repo (logged), never to a guessed path.
      ...(t.repo && repos.includes(t.repo) ? { repo: t.repo } : {}),
      createdAt: now,
      updatedAt: now,
    };
    if (t.repo && !repos.includes(t.repo)) {
      dep.log(`${id}: unknown repo "${t.repo}"; planned in the primary repo`);
    }
    await dep.store.put("ticket", ticket, { actor: pm.seat.id, reason: `planned for ${input.epic.id}` });
    tickets.push(
      await transitionTicket(dep.store, dep.env, {
        ticketId: id,
        to: "triaged",
        actor: { seat: pm.seat.id, role: pm.charter.role },
        now: dep.now(),
      }),
    );
  }

  // 3. Staffing by the EM (fallbacks are deterministic).
  const em = seatsWithRole(dep.chart, "engineering-manager")[0];
  let staffing: StaffingOutput | undefined;
  if (em) {
    const staffed = await dep.runSeat({
      seatId: em.seat.id,
      output: "staffing",
      epicId: input.epic.id,
      sections: [
        {
          title: "Planned tickets",
          body: tickets
            .map((t, i) => `${i}. ${t.id} [${t.type}, ${t.risk}] ${t.title}\n   scope: ${t.scope.join(", ")}${t.estimate ? `\n   PM estimate: ${t.estimate}` : ""}`)
            .join("\n"),
        },
        {
          title: "Engineer seats",
          body: seatsWithRole(dep.chart, "engineer")
            .map((s) => `${s.seat.id} (tier ${s.seat.tier})`)
            .join("\n"),
        },
      ],
      task: "Staff the planned tickets: give each an estimate (1, 2, 3, 5, 8, 13), an engineer seat, and any extra dependencies (indexes of earlier tickets).",
    });
    staffing = staffed.ok ? staffed.output : undefined;
    if (!staffed.ok) {
      dep.log(`staffing session failed (${staffed.error}); using defaults`);
    }
  }
  const manager = em ?? pm;
  const managerActor = { seat: manager.seat.id, role: manager.charter.role };
  const engineers = new Set(seatsWithRole(dep.chart, "engineer").map((s) => s.seat.id));
  const notReady: { id: string; reason: string }[] = [];

  for (const [index, ticket] of tickets.entries()) {
    const row = staffing?.tickets.find((s) => s.index === index);
    const estimate = row?.estimate ?? ticket.estimate;
    const extraDeps = sanitizeDeps(row?.deps ?? [], index).map((d) => tickets[d].id);
    let assignee = row?.assignee && engineers.has(row.assignee) ? row.assignee : undefined;
    if (!assignee) {
      assignee = (await pickSeat(dep, "engineer"))?.seat.id;
    }
    const next: Ticket = {
      ...ticket,
      estimate: estimate && (ESTIMATE_POINTS as readonly number[]).includes(estimate) ? estimate : undefined,
      assignee,
      deps: [...new Set([...ticket.deps, ...extraDeps])],
      updatedAt: dep.now(),
    };
    await dep.store.put("ticket", next, { actor: manager.seat.id, reason: "staffed" });
    const to = next.risk === "L3" || input.needsDesign?.(next) ? "needs_design" : "ready";
    try {
      tickets[index] = await transitionTicket(dep.store, dep.env, {
        ticketId: next.id,
        to,
        actor: managerActor,
        now: dep.now(),
      });
    } catch (error) {
      tickets[index] = (await dep.store.get("ticket", next.id)) ?? next;
      notReady.push({ id: next.id, reason: error instanceof Error ? error.message : String(error) });
    }
  }
  // ORG-141: landWith links tickets in different repos (symmetric); same-repo links are dropped.
  for (const [index, t] of plan.tickets.entries()) {
    for (const j of new Set(t.landWith ?? [])) {
      const a = tickets[index];
      const b = tickets[j];
      if (!b || j === index || (a.repo ?? "") === (b.repo ?? "")) {
        continue;
      }
      for (const [x, y] of [[a, b], [b, a]] as const) {
        const cur = (await dep.store.get("ticket", x.id)) ?? x;
        if (!cur.linked?.includes(y.id)) {
          const k = tickets.findIndex((q) => q.id === x.id);
          tickets[k] = await dep.store.put("ticket", { ...cur, linked: [...(cur.linked ?? []), y.id].slice(0, 10), updatedAt: Math.max(dep.now(), cur.updatedAt) }, { actor: manager.seat.id, reason: `lands with ${y.id}` });
        }
      }
    }
  }
  // ORG-064: an approved ADR with interfaces puts its stubs first.
  for (const c of await fileEpicContracts(dep, input.epic.id)) {
    if (c.ticket && !tickets.some((t) => t.id === c.ticket!.id)) {
      tickets.unshift(c.ticket);
    }
    for (const id of c.dependents) {
      const i = tickets.findIndex((t) => t.id === id);
      if (i >= 0) {
        tickets[i] = (await dep.store.get("ticket", id)) ?? tickets[i];
      }
    }
  }
  const overlaps = unorderedOverlaps(tickets);
  for (const o of overlaps) {
    dep.log(`${o.a} and ${o.b} may touch the same files (${o.globs[0]} ∩ ${o.globs[1]}); they will run one after the other`);
  }
  return { ok: true, tickets, notReady, pm: pm.seat.id, em: em?.seat.id, overlaps };
}
