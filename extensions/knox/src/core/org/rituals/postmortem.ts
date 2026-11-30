/**
 * Postmortem (ORG-112): a blameless write-up of a mitigated incident.
 *
 * Code builds the record: the incident timeline (bisect probes, the revert,
 * the oracle runs, in order), and how the culprit got through the pipeline
 * (review verdicts by role, QA runs and the tests it added, the risk level,
 * whether a canary ran). Each line is a fact with an id (`T1…` timeline,
 * `P1…` pipeline). Seats appear as roles, never as people to blame.
 *
 * The SRE seat (EM as fallback) proposes `postmortem`: root cause,
 * contributing factors, action items. Code keeps a factor or item only when
 * it cites a real fact, files items as backlog tickets (`triaged`, like the
 * retro), writes the postmortem on the incident with the fix ticket first
 * among its action items, sends the document to the CEO as a memo, and asks
 * the Librarian to file the lesson under the owning team's scope.
 *
 * The incident is `resolved` only when the fix ticket has landed
 * (`resolveIncidents`); until then it stays `mitigated` with its postmortem.
 * A failed seat session still writes a postmortem whose root cause says
 * what code established, so an incident never waits on a model.
 */

import { seatsWithRole, type Department } from "../department";
import { CEO_SEAT_ID, ORG_SCHEMA_VERSIONS, scopePathSchema, type Incident, type Memo, type Ticket, type TicketState } from "../types";
import { citedMemories, memoryToken } from "../memory";
import { findRecord } from "../work";
import { runLibrarian, type LibrarianResult } from "./librarian";

export interface PostmortemFact {
  id: string;
  text: string;
}

export interface PostmortemResult {
  incident?: Incident;
  facts: PostmortemFact[];
  actionItems: Ticket[];
  dropped: { what: string; reason: string }[];
  memoId?: string;
  resolved: boolean;
  lessons?: LibrarianResult;
  skipped?: string;
}

const DELIVERED: ReadonlySet<TicketState> = new Set(["landed", "accepted", "done"]);

/** The facts a postmortem may cite. */
export async function postmortemFacts(dep: Pick<Department, "store" | "env">, incident: Incident): Promise<PostmortemFact[]> {
  const role = (seat: string) => dep.env.roleOf(seat) ?? (seat === CEO_SEAT_ID ? "CEO" : "seat");
  const facts: PostmortemFact[] = incident.timeline.map((t, i) => ({ id: `T${i + 1}`, text: t.summary }));
  const pipeline: string[] = [];
  const culprit = incident.culprit ? await dep.store.get("ticket", incident.culprit).catch(() => undefined) : undefined;
  if (culprit) {
    pipeline.push(`${culprit.id} was ${culprit.type}, risk ${culprit.risk}, priority ${culprit.priority}, scope ${culprit.scope.join(", ")}`);
    const crs = (await dep.store.list("changeRequest")).rows.filter((c) => c.ticketId === culprit.id);
    const crIds = new Set(crs.map((c) => c.id));
    for (const r of (await dep.store.list("review")).rows.filter((x) => crIds.has(x.changeRequestId)).sort((a, b) => a.createdAt - b.createdAt)) {
      const worst = r.findings.map((f) => f.severity).sort()[0];
      pipeline.push(`review of ${r.changeRequestId} by the ${role(r.reviewer)}: ${r.verdict}, ${r.findings.length} finding(s)${worst ? ` (worst ${worst})` : ""}`);
    }
    for (const t of (await dep.store.list("testReport")).rows.filter((x) => x.ticketId === culprit.id).sort((a, b) => a.createdAt - b.createdAt)) {
      const runs = t.runs.map((r) => `${r.command} ${r.oracle.passed ? "green" : "red"}`).join("; ") || "no runs";
      pipeline.push(`QA report ${t.id}: ${runs}; new tests: ${t.newTests.length ? t.newTests.slice(0, 5).join(", ") : "none"}`);
    }
    const landed = crs.find((c) => c.state === "landed");
    if (landed) {
      pipeline.push(`${landed.id} oracles at land: ${landed.oracles.map((o) => `${o.kind}${o.command ? ` (${o.command})` : ""} ${o.passed ? "green" : "red"}`).join("; ") || "none"}`);
    }
  }
  if (incident.fixTicket) {
    const fix = await dep.store.get("ticket", incident.fixTicket).catch(() => undefined);
    if (fix) {
      pipeline.push(`fix ticket ${fix.id} is ${fix.state}`);
    }
  }
  return [...facts, ...pipeline.map((text, i) => ({ id: `P${i + 1}`, text }))].slice(0, 120);
}

function documentFor(incident: Incident, facts: PostmortemFact[], body: { summary: string; rootCause: string; factors: string[]; items: Ticket[] }): string {
  return [
    `# Postmortem ${incident.id} (${incident.severity})`,
    "",
    body.summary,
    "",
    "## Impact",
    incident.trigger,
    "",
    "## Timeline",
    ...facts.filter((f) => f.id.startsWith("T")).map((f) => `- ${f.id} ${f.text}`),
    "",
    "## How the change got through",
    ...(facts.some((f) => f.id.startsWith("P")) ? facts.filter((f) => f.id.startsWith("P")).map((f) => `- ${f.id} ${f.text}`) : ["- (no pipeline record)"]),
    "",
    "## Root cause",
    body.rootCause,
    "",
    "## Contributing factors",
    ...(body.factors.length ? body.factors.map((f) => `- ${f}`) : ["- none cited"]),
    "",
    "## Action items",
    ...[incident.fixTicket ? `- ${incident.fixTicket} re-land the reverted work with a regression test` : undefined, ...body.items.map((t) => `- ${t.id} ${t.title}`)].filter(Boolean),
    "",
    "_Blameless: this describes what the system allowed, not who did it._",
  ].join("\n");
}

export async function runPostmortem(dep: Department, incidentId: string): Promise<PostmortemResult> {
  const result: PostmortemResult = { facts: [], actionItems: [], dropped: [], resolved: false };
  const incident = await dep.store.get("incident", incidentId).catch(() => undefined);
  if (!incident) {
    return { ...result, skipped: `no incident ${incidentId}` };
  }
  if (incident.state === "open") {
    return { ...result, incident, skipped: `${incident.id} is not mitigated yet` };
  }
  if (incident.postmortem) {
    return { ...result, incident, skipped: `${incident.id} already has a postmortem`, resolved: incident.state === "resolved" };
  }
  const seat = seatsWithRole(dep.chart, "sre")[0] ?? seatsWithRole(dep.chart, "engineering-manager")[0];
  if (!seat) {
    return { ...result, incident, skipped: "no SRE or Engineering Manager seat" };
  }
  const facts = await postmortemFacts(dep, incident);
  result.facts = facts;
  const ids = new Set(facts.map((f) => f.id));
  const culprit = incident.culprit ? findRecord(dep, (r) => r.ticketId === incident.culprit) : undefined;
  const used = culprit?.record.work?.memoriesUsed.cited.length
    ? ((await dep.memory?.titles?.(culprit.record.work.memoriesUsed.cited).catch(() => undefined)) ?? new Map<string, string>())
    : new Map<string, string>();
  const session = await dep
    .runSeat({
      seatId: seat.seat.id,
      output: "postmortem",
      task: `Write the blameless postmortem for ${incident.id}. Explain what in the system let the regression reach the user's tree (tests, review focus, gates), never who. Cite fact ids for every factor and action item. Action items must change the system (a test, a check, a rule), with checkable acceptance and workspace-relative scope.${used.size ? " If a listed memory was wrong and misled the change, include its token in the root cause." : ""}`,
      sections: [
        { title: "Incident", body: `${incident.id} ${incident.severity}: ${incident.trigger}` },
        { title: "Facts you may cite", body: facts.map((f) => `${f.id}: ${f.text}`).join("\n") },
        ...(used.size ? [{ title: "Memories the change was made with", body: [...used].map(([id, title]) => `- ${memoryToken(id)} ${title}`).join("\n") }] : []),
      ],
      maxSteps: 6,
    })
    .catch((error) => ({ ok: false as const, error: error instanceof Error ? error.message : String(error) }));

  const fallbackCause = incident.culprit
    ? `Bisect named ${incident.culprit} as the landing that turned the tree red; the analysis session did not complete${session.ok ? "" : ` (${session.error})`}.`
    : "Not established.";
  const out = session.ok ? session.output : { summary: `Incident ${incident.id} was mitigated by reverting ${incident.culprit ?? "a landing"}.`, rootCause: fallbackCause, contributingFactors: [], actionItems: [] };
  // ORG-184: a reverted landing only loses its credit; a memory is marked harmful when the postmortem names it.
  const misleading = session.ok && culprit ? citedMemories(`${session.output.rootCause}\n${session.output.contributingFactors.map((f) => f.text).join("\n")}`, [...used.keys()]) : [];
  if (misleading.length) {
    await dep.memory?.markHarmful?.(culprit!.record.crId, misleading).catch(() => undefined);
  }
  const factors: string[] = [];
  for (const f of out.contributingFactors) {
    const cites = f.cites.filter((c) => ids.has(c));
    if (!cites.length) {
      result.dropped.push({ what: f.text, reason: "cites no fact" });
      continue;
    }
    factors.push(`${f.text.replace(/\s+/g, " ").trim()} (${cites.join(", ")})`);
  }
  for (const item of out.actionItems.slice(0, 5)) {
    const cites = item.cites.filter((c) => ids.has(c));
    if (!cites.length) {
      result.dropped.push({ what: item.title, reason: "cites no fact" });
      continue;
    }
    if (!item.scope.every((p) => scopePathSchema.safeParse(p).success)) {
      result.dropped.push({ what: item.title, reason: "scope is not workspace-relative" });
      continue;
    }
    const now = dep.now();
    const ticket: Ticket = {
      schemaVersion: ORG_SCHEMA_VERSIONS.ticket as 1,
      id: await dep.store.nextId("ticket"),
      type: "chore",
      title: item.title.slice(0, 200),
      description: `Postmortem action item for ${incident.id} (${cites.join(", ")}).\n\n${item.description}`.slice(0, 16_000),
      acceptance: item.acceptance.slice(0, 10).map((text, i) => ({ id: `ac-${i + 1}`, text: text.slice(0, 500), met: false })),
      scope: item.scope.slice(0, 20),
      priority: "P2",
      risk: "L1",
      state: "triaged",
      reporter: seat.seat.id,
      deps: [],
      createdAt: now,
      updatedAt: now,
    };
    result.actionItems.push(await dep.store.put("ticket", ticket, { actor: seat.seat.id, reason: `postmortem ${incident.id}` }));
  }
  const rootCause = out.rootCause.trim() || fallbackCause;
  const doc = documentFor(incident, facts, { summary: out.summary, rootCause, factors, items: result.actionItems });
  const actionItems = [...(incident.fixTicket ? [incident.fixTicket] : []), ...result.actionItems.map((t) => t.id)].slice(0, 50);
  let saved = await dep.store.put(
    "incident",
    {
      ...incident,
      postmortem: { rootCause: rootCause.slice(0, 8_000), actionItems },
      timeline: [...incident.timeline, { at: dep.now(), summary: `postmortem written (${actionItems.length} action item(s))` }].slice(-500),
      updatedAt: Math.max(dep.now(), incident.updatedAt),
    },
    { actor: seat.seat.id, reason: "postmortem" },
  );
  const memo: Memo = {
    schemaVersion: ORG_SCHEMA_VERSIONS.memo as 1,
    id: await dep.store.nextId("memo"),
    from: seat.seat.id,
    to: { kind: "seat", seat: CEO_SEAT_ID },
    subject: `Postmortem ${incident.id}`,
    body: doc.slice(0, 16_000),
    links: [incident.id, ...(incident.culprit ? [incident.culprit] : []), ...actionItems].slice(0, 20),
    createdAt: dep.now(),
  };
  await dep.store.put("memo", memo, { actor: seat.seat.id, reason: "postmortem" });
  result.memoId = memo.id;
  // ORG-081: the lesson goes to the owning team's scope (never a gate).
  if (incident.culprit) {
    result.lessons = await runLibrarian(dep, {
      ticketId: incident.culprit,
      trigger: "postmortem",
      checkpointId: incident.revertCheckpointId,
      notes: [{ title: `Postmortem ${incident.id}`, body: doc.slice(0, 8_000) }],
      cites: [incident.id],
    }).catch(() => undefined);
  }
  saved = (await resolveIncident(dep, saved)) ?? saved;
  result.incident = saved;
  result.resolved = saved.state === "resolved";
  return result;
}

/** Mitigated + postmortem + fix delivered (or no fix needed) → resolved. */
async function resolveIncident(dep: Department, incident: Incident): Promise<Incident | undefined> {
  if (incident.state !== "mitigated" || !incident.postmortem) {
    return undefined;
  }
  if (incident.fixTicket) {
    const fix = await dep.store.get("ticket", incident.fixTicket).catch(() => undefined);
    if (!fix || !DELIVERED.has(fix.state)) {
      return undefined;
    }
  }
  const actor = seatsWithRole(dep.chart, "sre")[0]?.seat.id ?? seatsWithRole(dep.chart, "engineering-manager")[0]?.seat.id ?? CEO_SEAT_ID;
  return dep.store.put(
    "incident",
    {
      ...incident,
      state: "resolved",
      timeline: [...incident.timeline, { at: dep.now(), summary: incident.fixTicket ? `resolved: ${incident.fixTicket} landed` : "resolved" }].slice(-500),
      updatedAt: Math.max(dep.now(), incident.updatedAt),
    },
    { actor, reason: "incident resolved" },
  );
}

/** Resolve every mitigated incident whose fix has landed. Returns the ids resolved. */
export async function resolveIncidents(dep: Department): Promise<string[]> {
  const out: string[] = [];
  for (const i of (await dep.store.list("incident")).rows) {
    const r = await resolveIncident(dep, i);
    if (r) {
      out.push(r.id);
    }
  }
  return out;
}
