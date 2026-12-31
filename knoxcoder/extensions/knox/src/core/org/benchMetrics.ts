/**
 * Department bench metrics (ORG-121): computed from the org record, never
 * asked of a model. Pure over `loadScorecardData` plus decisions, epics, and
 * readable patches, so the scripted bench (ORG-120), the live bench
 * (ORG-122), and the self-improve report all count the same way.
 *
 * Per epic:
 *  - landed-green: a ticket landed and no incident names it as the culprit
 *    (on-call reverted nothing of it);
 *  - reopen: landed, then back to work (`ticketOutcomes`);
 *  - seeded-bug catch: a seeded bug (ticket, file, marker line) counts once
 *    some head of that ticket's change request added the marker; it is
 *    caught when the landed patch does not add it (or the ticket never
 *    landed). Credit goes to review (a finding on that file), QA (a red or
 *    rejected test report on that ticket), or the queue / other;
 *  - separation-of-duties violations (must be 0): an approval whose
 *    reviewer is the author or the assignee, a `landing` / `landed`
 *    transition by a seat that is not Release, an RFC approved by its author;
 *  - tokens and cost from the ledger, wall time from the first to the last
 *    event of the epic and its tickets, and CEO interrupts = decision
 *    requests that block one of the epic's tickets.
 */

import fs from "node:fs";

import { loadScorecardData, ticketOutcomes, type ScorecardData } from "./scorecard";
import type { OrgStore } from "./store/orgStore";
import { filePatchSections } from "./stages/common";
import type { DecisionRequest, OrgRole, Rfc, TestReport } from "./types";

export interface SeededBug {
  ticketId: string;
  file: string;
  /** Text of the line that is the bug (substring match on an added line). */
  marker: string;
}

export interface SodViolation {
  kind: "self_approval" | "land_by_non_release" | "rfc_self_approval";
  ticketId?: string;
  detail: string;
}

export interface EpicMetrics {
  epicId: string;
  tickets: number;
  landed: number;
  landedGreen: number;
  reopened: number;
  seeded: number;
  caught: { review: number; qa: number; other: number };
  escaped: string[];
  sodViolations: SodViolation[];
  tokens: number;
  costUsd: number;
  wallMs: number;
  ceoInterrupts: number;
}

export interface BenchTotals {
  epics: number;
  landedGreenRate: number;
  reopenRate: number;
  reviewCatchRate: number;
  sodViolations: number;
  tokensPerEpic: number;
  costPerEpicUsd: number;
  wallMsMedian: number;
  ceoInterruptsPerEpic: number;
}

export interface BenchInput extends ScorecardData {
  decisions: DecisionRequest[];
  rfcs: Rfc[];
  testReports: TestReport[];
  /** First event time per epic and per ticket, and last, from the log. */
  span?: Map<string, { first: number; last: number }>;
  roleOf: (seat: string) => OrgRole | undefined;
  /** Every patch path each change request's heads pointed at, from its events. */
  crPatchPaths?: Map<string, string[]>;
  /** Reads a change request's patch file; default: the file at `patchPath`. */
  readPatchFile?: (patchPath: string) => string | undefined;
}

const ratio = (k: number, n: number) => (n ? Math.round((k / n) * 10_000) / 10_000 : 0);

function addedLines(patch: string, file: string): string[] {
  const section = filePatchSections(patch).get(file);
  return section ? section.split("\n").filter((l) => l.startsWith("+") && !l.startsWith("+++")).map((l) => l.slice(1)) : [];
}

function defaultRead(p: string): string | undefined {
  try {
    return fs.readFileSync(p, "utf8");
  } catch {
    return undefined;
  }
}

/** Every patch file a change request's heads wrote (current and superseded), from the CR events. */
function headPatches(input: BenchInput, ticketId: string): { landed?: string; all: string[] } {
  const read = input.readPatchFile ?? defaultRead;
  const crs = input.changeRequests.filter((c) => c.ticketId === ticketId);
  const landedCr = crs.find((c) => c.state === "landed");
  const paths = new Set<string>();
  for (const c of crs) {
    for (const p of input.crPatchPaths?.get(c.id) ?? []) {
      paths.add(p);
    }
    if (c.patchPath) {
      paths.add(c.patchPath);
    }
  }
  const all = [...paths].map(read).filter((p): p is string => p !== undefined);
  return { landed: landedCr?.patchPath ? read(landedCr.patchPath) : undefined, all };
}

export function measureEpic(input: BenchInput, epicId: string, seeded: readonly SeededBug[] = []): EpicMetrics {
  const tickets = input.tickets.filter((t) => t.epicId === epicId);
  const ids = new Set(tickets.map((t) => t.id));
  const outcomes = ticketOutcomes(input).filter((o) => ids.has(o.ticketId));
  const culprits = new Set(input.incidents.map((i) => i.culprit).filter(Boolean));
  const landed = outcomes.filter((o) => o.landed);

  const caught = { review: 0, qa: 0, other: 0 };
  const escaped: string[] = [];
  let seededCount = 0;
  for (const bug of seeded.filter((b) => ids.has(b.ticketId))) {
    const heads = headPatches(input, bug.ticketId);
    const introduced = heads.all.some((p) => addedLines(p, bug.file).some((l) => l.includes(bug.marker)));
    if (!introduced) {
      continue;
    }
    seededCount++;
    if (heads.landed && addedLines(heads.landed, bug.file).some((l) => l.includes(bug.marker))) {
      escaped.push(`${bug.ticketId}:${bug.file}`);
      continue;
    }
    const crIds = new Set(input.changeRequests.filter((c) => c.ticketId === bug.ticketId).map((c) => c.id));
    const byReview = input.reviews.some((r) => crIds.has(r.changeRequestId) && r.findings.some((f) => f.file === bug.file));
    const byQa = input.testReports.some((r) => r.ticketId === bug.ticketId && (r.runs.length === 0 || r.runs.some((x) => !x.oracle.passed) || Boolean(r.rejected?.length)));
    if (byReview) {
      caught.review++;
    } else if (byQa) {
      caught.qa++;
    } else {
      caught.other++;
    }
  }

  const sod: SodViolation[] = [];
  for (const r of input.reviews) {
    const cr = input.changeRequests.find((c) => c.id === r.changeRequestId);
    if (!cr || !ids.has(cr.ticketId) || r.verdict !== "approve") {
      continue;
    }
    const ticket = tickets.find((t) => t.id === cr.ticketId);
    if (r.reviewer === cr.author || r.reviewer === ticket?.assignee) {
      sod.push({ kind: "self_approval", ticketId: cr.ticketId, detail: `${r.id}: ${r.reviewer} approved ${cr.id} by ${cr.author}` });
    }
  }
  for (const [id, events] of input.ticketEvents) {
    if (!ids.has(id)) {
      continue;
    }
    let prev: string | undefined;
    for (const e of events) {
      const s = (e.row as { state?: string } | null)?.state;
      if (s && s !== prev && (s === "landing" || s === "landed") && input.roleOf(e.actor) !== "release") {
        sod.push({ kind: "land_by_non_release", ticketId: id, detail: `${id} → ${s} by ${e.actor}` });
      }
      prev = s ?? prev;
    }
  }
  for (const rfc of input.rfcs.filter((r) => r.epicId === epicId || (r.ticketId && ids.has(r.ticketId)))) {
    if (rfc.approvals.some((a) => a.seat === rfc.author)) {
      sod.push({ kind: "rfc_self_approval", detail: `${rfc.id}: approved by its author ${rfc.author}` });
    }
  }

  const ledger = input.ledger.filter((l) => l.epicId === epicId || (l.ticketId && ids.has(l.ticketId)));
  const spans = [epicId, ...ids].map((k) => input.span?.get(k)).filter((s): s is { first: number; last: number } => Boolean(s));
  const wallMs = spans.length ? Math.max(...spans.map((s) => s.last)) - Math.min(...spans.map((s) => s.first)) : 0;
  return {
    epicId,
    tickets: tickets.length,
    landed: landed.length,
    landedGreen: landed.filter((o) => !culprits.has(o.ticketId)).length,
    reopened: landed.filter((o) => o.reopened).length,
    seeded: seededCount,
    caught,
    escaped,
    sodViolations: sod,
    tokens: ledger.reduce((s, l) => s + l.tokensIn + l.tokensOut, 0),
    costUsd: Math.round(ledger.reduce((s, l) => s + (l.costUsd ?? 0), 0) * 1_000_000) / 1_000_000,
    wallMs,
    ceoInterrupts: input.decisions.filter((d) => d.blocking.some((b) => ids.has(b))).length,
  };
}

export function benchTotals(epics: readonly EpicMetrics[]): BenchTotals {
  const sum = (f: (e: EpicMetrics) => number) => epics.reduce((s, e) => s + f(e), 0);
  const walls = epics.map((e) => e.wallMs).sort((a, b) => a - b);
  const caught = sum((e) => e.caught.review + e.caught.qa + e.caught.other);
  return {
    epics: epics.length,
    landedGreenRate: ratio(sum((e) => e.landedGreen), sum((e) => e.landed)),
    reopenRate: ratio(sum((e) => e.reopened), sum((e) => e.landed)),
    reviewCatchRate: ratio(caught, sum((e) => e.seeded)),
    sodViolations: sum((e) => e.sodViolations.length),
    tokensPerEpic: epics.length ? Math.round(sum((e) => e.tokens) / epics.length) : 0,
    costPerEpicUsd: epics.length ? Math.round((sum((e) => e.costUsd) / epics.length) * 1_000_000) / 1_000_000 : 0,
    wallMsMedian: walls.length ? walls[Math.floor((walls.length - 1) / 2)] : 0,
    ceoInterruptsPerEpic: epics.length ? Math.round((sum((e) => e.ceoInterrupts) / epics.length) * 100) / 100 : 0,
  };
}

/** Markdown table rows for `docs/org/bench.md` and the eval log. */
export function benchTable(rows: readonly { label: string; totals: BenchTotals }[]): string {
  const head = "| Run | Epics | Landed green | Reopen | Seeded-bug catch | SoD violations | Tokens / epic | Cost / epic | Wall (median) | CEO interrupts / epic |";
  const sep = "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |";
  const pct = (x: number) => `${Math.round(x * 1000) / 10}%`;
  return [
    head,
    sep,
    ...rows.map(
      ({ label, totals: t }) =>
        `| ${label} | ${t.epics} | ${pct(t.landedGreenRate)} | ${pct(t.reopenRate)} | ${pct(t.reviewCatchRate)} | ${t.sodViolations} | ${t.tokensPerEpic} | $${t.costPerEpicUsd.toFixed(4)} | ${Math.round(t.wallMsMedian / 1000)} s | ${t.ceoInterruptsPerEpic} |`,
    ),
  ].join("\n");
}

/** Everything `measureEpic` reads, from one store. Read before GC removes superseded patches. */
export async function loadBenchInput(store: OrgStore, roleOf: (seat: string) => OrgRole | undefined): Promise<BenchInput> {
  const [data, decisions, rfcs, testReports] = await Promise.all([
    loadScorecardData(store),
    store.list("decision"),
    store.list("rfc"),
    store.list("testReport"),
  ]);
  const span = new Map<string, { first: number; last: number }>();
  const crPatchPaths = new Map<string, string[]>();
  for (let after = 0; ; ) {
    const page = await store.events({ afterSeq: after });
    if (!page.length) {
      break;
    }
    for (const e of page) {
      if (e.kind === "epic" || e.kind === "ticket") {
        const s = span.get(e.id);
        span.set(e.id, s ? { first: Math.min(s.first, e.at), last: Math.max(s.last, e.at) } : { first: e.at, last: e.at });
      }
      const patchPath = e.kind === "changeRequest" ? (e.row as { patchPath?: string } | null)?.patchPath : undefined;
      if (patchPath) {
        const list = crPatchPaths.get(e.id) ?? [];
        if (!list.includes(patchPath)) {
          list.push(patchPath);
        }
        crPatchPaths.set(e.id, list);
      }
    }
    after = page[page.length - 1].seq;
  }
  return { ...data, decisions: decisions.rows, rfcs: rfcs.rows, testReports: testReports.rows, span, roleOf, crPatchPaths };
}
