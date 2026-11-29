/**
 * Interface-first parallelism (ORG-064).
 *
 * When an epic has an approved ADR that names interfaces, the Architect
 * lands interface stubs first, on a `contract` ticket. Every ticket of the
 * epic that has not started depends on it, so once the stubs are on the
 * tree the dispatcher starts those tickets in parallel against them.
 *
 * All of it is code: which RFC, which paths, which tickets wait. The
 * Architect only writes the stubs, inside the contract ticket's scope
 * (`policy.ts` lets the architect write on a contract ticket and nowhere
 * else), and the stubs go through review, QA, and the merge queue like any
 * other change.
 */

import { pickSeat, seatsWithRole, type Department } from "./department";
import { assessRisk, maxRisk } from "./risk";
import { ORG_SCHEMA_VERSIONS, PRIORITIES, scopePathSchema, type Rfc, type Ticket, type TicketState } from "./types";
import { rfcApproved, transitionTicket } from "./workflow";

/** Tickets that have not started yet: they can still be made to wait for the contract. */
const NOT_STARTED: ReadonlySet<TicketState> = new Set(["intake", "triaged", "needs_design", "design_review", "ready", "blocked"]);

/** Marker in the contract ticket's description, so filing is idempotent. */
function marker(rfc: Pick<Rfc, "id">): string {
  return `Contract for ${rfc.id}.`;
}

/**
 * Workspace-relative paths named by an RFC's interfaces: the leading path
 * token of each entry (`src/api/types.ts: export interface Foo {…}`).
 * Entries without a path (a bare signature) name no file and are skipped.
 */
export function contractPaths(rfc: Pick<Rfc, "interfaces">): string[] {
  const out = new Set<string>();
  for (const entry of rfc.interfaces ?? []) {
    // A path-shaped token; `scopePathSchema` rejects absolute, `~`, and `..` paths.
    const m = /^\s*`?([A-Za-z0-9_.\-/]+\.[A-Za-z0-9]+)`?(?=$|[\s:(])/.exec(entry);
    if (m && scopePathSchema.safeParse(m[1]).success) {
      out.add(m[1]);
    }
  }
  return [...out].sort();
}

export type ContractDepartment = Pick<Department, "store" | "chart" | "env" | "now" | "log">;

export interface ContractResult {
  ticket?: Ticket;
  /** Tickets that now wait for the contract. */
  dependents: string[];
  /** Why no contract ticket was filed. */
  skipped?: string;
  /** True when the ticket already existed. */
  existing?: boolean;
}

/** The highest priority among `tickets` (the contract must not wait behind them). */
function topPriority(tickets: readonly Ticket[]): Ticket["priority"] {
  let best = PRIORITIES.indexOf("P2");
  for (const t of tickets) {
    best = Math.min(best, PRIORITIES.indexOf(t.priority));
  }
  return PRIORITIES[Math.max(0, best)];
}

/**
 * File (or find) the contract ticket for an approved RFC of an epic, and
 * make the epic's not-started tickets depend on it. Idempotent.
 */
export async function fileContractTicket(dep: ContractDepartment, rfc: Rfc): Promise<ContractResult> {
  if (!rfc.epicId) {
    return { dependents: [], skipped: `${rfc.id} belongs to no epic` };
  }
  const roleOf = (seat: string) => dep.env.roleOf(seat);
  if (!rfcApproved(rfc, rfc.risk, roleOf)) {
    return { dependents: [], skipped: `${rfc.id} is not approved` };
  }
  let paths = contractPaths(rfc);
  if (!paths.length) {
    return { dependents: [], skipped: `${rfc.id} names no interface files` };
  }
  const epicTickets = (await dep.store.list("ticket")).rows.filter((t) => t.epicId === rfc.epicId);
  let contract = epicTickets.find((t) => t.type === "contract" && t.description.startsWith(marker(rfc)));
  if (!contract) {
    // Two RFCs naming the same file share one contract: stubs for a path are written once.
    const others = epicTickets.filter((t) => t.type === "contract" && t.state !== "cancelled");
    const covered = new Set(others.flatMap((t) => t.scope));
    const rest = paths.filter((p) => !covered.has(p));
    if (!rest.length) {
      contract = others.find((t) => paths.some((p) => t.scope.includes(p)));
    } else {
      paths = rest;
    }
  }
  const existing = Boolean(contract);

  const architect = seatsWithRole(dep.chart, "architect")[0];
  const manager =
    seatsWithRole(dep.chart, "engineering-manager")[0] ??
    seatsWithRole(dep.chart, "product-manager")[0] ??
    seatsWithRole(dep.chart, "head-of-engineering")[0];
  if (!manager) {
    return { dependents: [], skipped: "no manager seat to file the contract ticket" };
  }
  const managerActor = { seat: manager.seat.id, role: manager.charter.role };

  if (!contract) {
    const assignee = architect?.seat.id ?? (await pickSeat(dep, "engineer"))?.seat.id;
    const now = dep.now();
    const interfaces = (rfc.interfaces ?? []).slice(0, 48);
    const ticket: Ticket = {
      schemaVersion: ORG_SCHEMA_VERSIONS.ticket as 1,
      id: await dep.store.nextId("ticket"),
      epicId: rfc.epicId,
      type: "contract",
      title: `Interface stubs: ${rfc.title}`.slice(0, 200),
      description: `${marker(rfc)} Land the interfaces of ${rfc.id} as stubs (types, signatures, TODO bodies) so dependent tickets can start in parallel.\n\n${interfaces.map((i) => `- ${i}`).join("\n")}`.slice(0, 16_000),
      acceptance: [
        ...paths.map((p, i) => ({ id: `ac-${i + 1}`, text: `${p} declares the interfaces ${rfc.id} lists for it`.slice(0, 500), met: false })),
        { id: `ac-${paths.length + 1}`, text: "the tree builds and verifies with the stubs in place", met: false },
      ],
      scope: paths,
      // ORG-141: the stubs live in the repo of the ticket the RFC designed.
      ...(epicTickets.find((t) => t.id === rfc.ticketId)?.repo ? { repo: epicTickets.find((t) => t.id === rfc.ticketId)!.repo } : {}),
      priority: topPriority(epicTickets),
      // The stubs carry the design's risk, and never less than their paths' rule level.
      risk: maxRisk(maxRisk("L1", rfc.risk), assessRisk({ paths, riskyPaths: dep.chart.riskyPaths }).level),
      estimate: paths.length > 4 ? 3 : 2,
      state: "intake",
      reporter: manager.seat.id,
      assignee,
      deps: [],
      createdAt: now,
      updatedAt: now,
    };
    await dep.store.put("ticket", ticket, { actor: manager.seat.id, reason: `contract for ${rfc.id}` });
    contract = await transitionTicket(dep.store, dep.env, { ticketId: ticket.id, to: "triaged", actor: managerActor, now: dep.now() });
    try {
      contract = await transitionTicket(dep.store, dep.env, {
        ticketId: ticket.id,
        to: "ready",
        actor: managerActor,
        reason: `interfaces of ${rfc.id} first`,
        now: dep.now(),
      });
    } catch (error) {
      dep.log(`${ticket.id}: contract ticket not ready (${error instanceof Error ? error.message : String(error)})`);
    }
  }

  const dependents: string[] = [];
  for (const t of epicTickets) {
    if (t.id === contract.id || t.type === "contract" || !NOT_STARTED.has(t.state) || t.deps.includes(contract.id)) {
      continue;
    }
    await dep.store.put(
      "ticket",
      { ...t, deps: [...t.deps, contract.id].slice(0, 50), updatedAt: Math.max(dep.now(), t.updatedAt) },
      { actor: manager.seat.id, reason: `waits for the interface stubs in ${contract.id}` },
    );
    dependents.push(t.id);
  }
  return { ticket: contract, dependents: dependents.sort((a, b) => a.localeCompare(b, undefined, { numeric: true })), existing };
}

/** Contract tickets for every approved RFC of the epic that names interface files. */
export async function fileEpicContracts(dep: ContractDepartment, epicId: string): Promise<ContractResult[]> {
  const rfcs = (await dep.store.list("rfc")).rows
    .filter((r) => r.epicId === epicId && r.state === "approved" && (r.interfaces?.length ?? 0) > 0)
    .sort((a, b) => a.createdAt - b.createdAt || a.id.localeCompare(b.id, undefined, { numeric: true }));
  const out: ContractResult[] = [];
  for (const rfc of rfcs) {
    out.push(await fileContractTicket(dep, rfc));
  }
  return out;
}
