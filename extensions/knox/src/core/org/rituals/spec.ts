/**
 * Spec-to-product epics (ORG-147): a PRD in, a release proposal out.
 *
 *  1. `parsePrd` (rules, no model): the title, numbered requirements
 *     (`R1`…) from the requirement / feature / scope / user story sections,
 *     interface entries (`path: signature`) from interface / API / contract
 *     sections, non-goals, and success criteria.
 *  2. Intake opens the epic with the PRD quoted (at least L2: a PRD is
 *     never the single-agent fast path).
 *  3. Planning: the PM gets the requirements as data and must cite their
 *     ids in each ticket. Code checks coverage lexically (`\bR3\b`); one
 *     more PM round plans the uncovered ones, and what is still uncovered is
 *     reported, never silently dropped. Tickets that touch a PRD interface
 *     (by path or name) go to design review whatever their risk, so the
 *     RFC set exists before code and an approved RFC with interfaces files
 *     its contract ticket first (ORG-064).
 *  4. The usual pipeline: design review, dispatch (engineer ⇄ review, QA,
 *     merge queue), acceptance, the docs follow-ups the rules file for the
 *     landed tickets (run here, since they sit outside the epic), and the
 *     release ritual's proposal.
 *  5. `specTrace`: requirement → tickets → state, RFCs, contract tickets,
 *     QA test reports, docs tickets, release decision. Code-built, stored as
 *     a memo to the CEO; `specMetrics` is the bench's view of it.
 */

import { seatsWithRole, type Department } from "../department";
import { dispatchTickets } from "../dispatcher";
import { fileEpicContracts } from "../contracts";
import { beforeRun, dependencyOrder, driveEpicTickets, type RunEpicOptions } from "../runEpic";
import { runDesignReviews } from "./designReview";
import { ORG_SCHEMA_VERSIONS, testReportPassed, type Memo, type Ticket } from "../types";
import { runIntake } from "./intake";
import { runPlanning, type PlanningResult } from "./planning";

export interface PrdRequirement {
  id: string;
  text: string;
  section: string;
}

export interface ParsedPrd {
  title: string;
  summary: string;
  requirements: PrdRequirement[];
  interfaces: string[];
  nonGoals: string[];
  success: string[];
}

const MAX_REQUIREMENTS = 50;
const REQ_SECTION = /requirement|feature|scope|user stor|must|capabilit|functional/i;
const IFACE_SECTION = /interface|api\b|contract|schema|protocol/i;
const NON_GOAL_SECTION = /non[- ]?goal|out of scope|not in scope/i;
const SUCCESS_SECTION = /success|acceptance|metric|done when|definition of done/i;

/** PRD markdown → structured requirements. Undefined title or no requirement = not a PRD. */
export function parsePrd(markdown: string): ParsedPrd | { error: string } {
  const lines = markdown.replace(/\r\n?/g, "\n").split("\n");
  let title = "";
  let section = "";
  const summary: string[] = [];
  const requirements: PrdRequirement[] = [];
  const interfaces: string[] = [];
  const nonGoals: string[] = [];
  const success: string[] = [];
  let fence = false;
  for (const raw of lines) {
    const line = raw.trimEnd();
    if (/^\s*```/.test(line)) {
      fence = !fence;
      continue;
    }
    if (fence) {
      if (IFACE_SECTION.test(section) && line.trim()) {
        interfaces.push(line.trim());
      }
      continue;
    }
    const h1 = /^#\s+(.+)$/.exec(line);
    if (h1 && !title) {
      title = h1[1].trim();
      continue;
    }
    const h = /^#{2,4}\s+(.+)$/.exec(line);
    if (h) {
      section = h[1].trim();
      continue;
    }
    const item = /^\s*(?:[-*+]|\d+[.)])\s+(?:\[[ x]\]\s+)?(.+)$/.exec(line)?.[1]?.trim();
    if (!item) {
      if (!section && line.trim() && title) {
        summary.push(line.trim());
      }
      continue;
    }
    // Order matters: "API requirements" is an interface list; "Non-goals" beats "goals".
    if (NON_GOAL_SECTION.test(section)) {
      nonGoals.push(item);
    } else if (IFACE_SECTION.test(section)) {
      interfaces.push(item.replace(/^`([^`]+)`/, "$1"));
    } else if (SUCCESS_SECTION.test(section)) {
      success.push(item);
    } else if (REQ_SECTION.test(section) && requirements.length < MAX_REQUIREMENTS) {
      requirements.push({ id: `R${requirements.length + 1}`, text: item.replace(/^R\d+[:.)]\s*/, ""), section });
    }
  }
  if (!title) {
    return { error: "a PRD starts with a `# Title` heading" };
  }
  if (!requirements.length) {
    return { error: "no requirements found (list them under a Requirements, Features, or Scope heading)" };
  }
  return { title, summary: summary.join(" ").slice(0, 2_000), requirements, interfaces: interfaces.slice(0, 50), nonGoals, success };
}

export function renderPrdRequirements(prd: ParsedPrd): string {
  return [
    ...prd.requirements.map((r) => `${r.id}: ${r.text}`),
    ...(prd.interfaces.length ? ["", "Interfaces:", ...prd.interfaces.map((i) => `- ${i}`)] : []),
    ...(prd.nonGoals.length ? ["", "Non-goals (do not build):", ...prd.nonGoals.map((i) => `- ${i}`)] : []),
    ...(prd.success.length ? ["", "Success criteria:", ...prd.success.map((i) => `- ${i}`)] : []),
  ].join("\n");
}

const ticketText = (t: Pick<Ticket, "title" | "description" | "acceptance">) => [t.title, t.description, ...t.acceptance.map((a) => a.text)].join("\n");

/** Requirement ids a ticket cites (`R3`, lexical). */
export function citedRequirements(ticket: Pick<Ticket, "title" | "description" | "acceptance">, prd: ParsedPrd): string[] {
  const text = ticketText(ticket);
  return prd.requirements.filter((r) => new RegExp(`\\b${r.id}\\b`).test(text)).map((r) => r.id);
}

/** Path and identifier tokens an interface entry names (`src/api.ts: export function greet(`). */
export function interfaceTokens(entry: string): { paths: string[]; names: string[] } {
  const paths = [...entry.matchAll(/(?:^|[\s`(])([A-Za-z0-9_.\-/]+\/[A-Za-z0-9_.\-]+\.[A-Za-z0-9]+|[A-Za-z0-9_\-]+\.(?:ts|tsx|js|py|rs|go|java|kt|swift|c|h|cpp|proto|graphql|sql|json|yaml))\b/g)].map((m) => m[1]);
  const names = [...entry.matchAll(/\b(?:function|interface|type|class|struct|fn|def|enum|trait|const)\s+([A-Za-z_]\w{2,})/g)].map((m) => m[1]);
  return { paths: [...new Set(paths)], names: [...new Set(names)] };
}

/** A ticket touches a PRD interface: it scopes one of its paths or names one of its declarations. */
export function touchesInterface(ticket: Pick<Ticket, "title" | "description" | "acceptance" | "scope">, prd: ParsedPrd): boolean {
  const text = ticketText(ticket);
  return prd.interfaces.some((entry) => {
    const { paths, names } = interfaceTokens(entry);
    return paths.some((p) => ticket.scope.some((s) => s === p || (s.endsWith("/**") && p.startsWith(s.slice(0, -2))))) || names.some((n) => new RegExp(`\\b${n}\\b`).test(text));
  });
}

export interface SpecTraceRow {
  requirement: PrdRequirement;
  tickets: { id: string; state: string }[];
  done: boolean;
}

export interface SpecTrace {
  epicId: string;
  prd: ParsedPrd;
  rows: SpecTraceRow[];
  rfcs: { id: string; state: string; interfaces: number }[];
  contracts: string[];
  /** Green QA reports on the epic's tickets, and the tests they added. */
  tests: { reports: number; green: number; newTests: number };
  docs: { id: string; state: string }[];
  release?: { id: string; state: string };
}

export async function specTrace(dep: Pick<Department, "store">, epicId: string, prd: ParsedPrd): Promise<SpecTrace> {
  const allTickets = (await dep.store.list("ticket")).rows;
  const tickets = allTickets.filter((t) => t.epicId === epicId);
  const ids = new Set(tickets.map((t) => t.id));
  const rfcs = (await dep.store.list("rfc")).rows.filter((r) => r.epicId === epicId || (r.ticketId && ids.has(r.ticketId)));
  const reports = (await dep.store.list("testReport")).rows.filter((r) => ids.has(r.ticketId));
  const docs = allTickets.filter((t) => t.type === "docs" && !t.epicId && tickets.some((s) => t.description.includes(`Docs follow-up for ${s.id}.`)));
  const releases = (await dep.store.list("decision")).rows.filter((d) => d.effect?.kind === "release.tag" && d.effect.data?.tickets?.split(",").some((id) => ids.has(id.trim())));
  const release = releases.sort((a, b) => b.createdAt - a.createdAt)[0];
  const rows = prd.requirements.map((requirement) => {
    const own = tickets.filter((t) => t.type !== "contract" && citedRequirements(t, prd).includes(requirement.id));
    return { requirement, tickets: own.map((t) => ({ id: t.id, state: t.state })), done: own.length > 0 && own.every((t) => t.state === "done") };
  });
  return {
    epicId,
    prd,
    rows,
    rfcs: rfcs.map((r) => ({ id: r.id, state: r.state, interfaces: r.interfaces?.length ?? 0 })),
    contracts: tickets.filter((t) => t.type === "contract").map((t) => t.id),
    tests: { reports: reports.length, green: reports.filter(testReportPassed).length, newTests: reports.reduce((n, r) => n + r.newTests.length, 0) },
    docs: docs.map((t) => ({ id: t.id, state: t.state })),
    release: release ? { id: release.id, state: release.state } : undefined,
  };
}

export function renderSpecTrace(trace: SpecTrace): string {
  const m = specMetrics(trace);
  return [
    `# Spec: ${trace.prd.title} (${trace.epicId})`,
    "",
    `${m.done}/${m.requirements} requirements done, ${m.uncovered} without a ticket.`,
    "",
    "## Requirements",
    ...trace.rows.map((r) => `- ${r.requirement.id} ${r.requirement.text} — ${r.tickets.length ? r.tickets.map((t) => `${t.id} ${t.state}`).join(", ") : "NO TICKET"}`),
    "",
    "## Design",
    ...(trace.rfcs.length ? trace.rfcs.map((r) => `- ${r.id} ${r.state}${r.interfaces ? ` (${r.interfaces} interface(s))` : ""}`) : ["- none"]),
    ...(trace.contracts.length ? [`- contract tickets: ${trace.contracts.join(", ")}`] : []),
    "",
    "## Tests",
    `- ${trace.tests.green}/${trace.tests.reports} QA reports green, ${trace.tests.newTests} new test(s)`,
    "",
    "## Docs",
    ...(trace.docs.length ? trace.docs.map((d) => `- ${d.id} ${d.state}`) : ["- no docs follow-up filed"]),
    "",
    "## Release",
    trace.release ? `- ${trace.release.id} ${trace.release.state}` : "- no release proposal",
  ].join("\n");
}

export interface SpecMetrics {
  requirements: number;
  covered: number;
  uncovered: number;
  done: number;
  rfcs: number;
  rfcsApproved: number;
  contracts: number;
  testReportsGreen: number;
  newTests: number;
  docsFiled: number;
  docsDone: number;
  releaseProposed: boolean;
}

export function specMetrics(trace: SpecTrace): SpecMetrics {
  return {
    requirements: trace.rows.length,
    covered: trace.rows.filter((r) => r.tickets.length).length,
    uncovered: trace.rows.filter((r) => !r.tickets.length).length,
    done: trace.rows.filter((r) => r.done).length,
    rfcs: trace.rfcs.length,
    rfcsApproved: trace.rfcs.filter((r) => r.state === "approved").length,
    contracts: trace.contracts.length,
    testReportsGreen: trace.tests.green,
    newTests: trace.tests.newTests,
    docsFiled: trace.docs.length,
    docsDone: trace.docs.filter((d) => d.state === "done").length,
    releaseProposed: trace.release !== undefined,
  };
}

export type SpecEpicResult =
  | { ok: false; error: string }
  | {
      ok: true;
      epicId: string;
      prd: ParsedPrd;
      planning: PlanningResult[];
      trace: SpecTrace;
      memoId: string;
      finished: Awaited<ReturnType<typeof driveEpicTickets>>;
    };

/** Tickets the PM must cite at least one requirement id in. */
function brief(prd: ParsedPrd, ids: readonly string[]): string {
  return [
    `Build the product the PRD "${prd.title}" describes. Plan tickets for: ${ids.join(", ")}.`,
    "Cite the requirement ids each ticket delivers (for example `R2`) in its title or description; every listed id needs a ticket.",
    "Put tests with the code they test. Do not build the non-goals.",
  ].join("\n");
}

export async function runSpecEpic(dep: Department, input: { prd: string } & Omit<RunEpicOptions, "message" | "hint" | "plan" | "onEpic">): Promise<SpecEpicResult> {
  const parsed = parsePrd(input.prd);
  if ("error" in parsed) {
    return { ok: false, error: parsed.error };
  }
  const prd = parsed;
  await beforeRun(dep);
  const intake = await runIntake(dep, { message: `${prd.title}\n\n${input.prd}`.slice(0, 8_000), hint: { minLevel: "L2" } });
  if (intake.kind !== "epic") {
    return { ok: false, error: "intake did not open an epic" };
  }
  const epic = intake.epic;
  const section = { title: `PRD requirements: ${prd.title}`, body: renderPrdRequirements(prd) };
  const needsDesign = (t: Ticket) => touchesInterface(t, prd);
  const plans: PlanningResult[] = [];
  let missing = prd.requirements.map((r) => r.id);
  for (let round = 0; round < 2 && missing.length; round++) {
    const p = await runPlanning(dep, { epic, risk: intake.classification.level, sections: [section], brief: brief(prd, missing), needsDesign });
    plans.push(p);
    const tickets = (await dep.store.list("ticket")).rows.filter((t) => t.epicId === epic.id);
    const covered = new Set(tickets.flatMap((t) => citedRequirements(t, prd)));
    missing = prd.requirements.map((r) => r.id).filter((id) => !covered.has(id));
    if (!p.ok) {
      break;
    }
  }
  const epicTickets = async () =>
    dependencyOrder((await dep.store.list("ticket")).rows.filter((t) => t.epicId === epic.id)).map((t) => t.id);
  // The RFC set first; an approved RFC with interfaces files its contract ticket, which the rest wait on.
  await runDesignReviews(dep, await epicTickets());
  await fileEpicContracts(dep, epic.id);
  const order = await epicTickets();
  const finished = await driveEpicTickets(dep, epic.id, order, input);
  // Docs follow-ups for the landed tickets sit outside the epic; a spec epic runs them too.
  if (!input.signal?.aborted) {
    const traced = await specTrace(dep, epic.id, prd);
    const docs = traced.docs.filter((d) => d.state === "ready").map((d) => d.id);
    if (docs.length) {
      await dispatchTickets(dep, docs, { signal: input.signal, maxReviewRounds: input.maxReviewRounds, maxStagesPerTicket: input.maxStagesPerTicket });
    }
  }
  const trace = await specTrace(dep, epic.id, prd);
  const hoe = seatsWithRole(dep.chart, "head-of-engineering")[0];
  const author = hoe?.seat.id ?? "head-of-engineering";
  const memo: Memo = {
    schemaVersion: ORG_SCHEMA_VERSIONS.memo as 1,
    id: await dep.store.nextId("memo"),
    from: author,
    to: { kind: "seat", seat: "ceo" },
    subject: `Spec: ${prd.title}`.slice(0, 200),
    body: renderSpecTrace(trace).slice(0, 16_000),
    links: [epic.id, ...trace.rows.flatMap((r) => r.tickets.map((t) => t.id))].slice(0, 20),
    createdAt: dep.now(),
  };
  await dep.store.put("memo", memo, { actor: author, reason: "spec traceability" });
  return { ok: true, epicId: epic.id, prd, planning: plans, trace, memoId: memo.id, finished };
}
