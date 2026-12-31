/**
 * Reorg proposals (ORG-143): Conway's law in reverse. From what the record
 * shows (who lands where, how long tickets wait for review), code proposes
 * team-boundary and ownership changes as a diff to `.knoxcoder/org/org.yaml`
 * for the CEO. Score math over counts, never a model (contract I-1, I-2).
 *
 * Rules:
 *  - ownership drift: a directory (two path segments) with at least
 *    `minLandings` landed change requests, where one team wrote at least
 *    `share` of them but another team (or nobody) owns it → add `<dir>/**`
 *    to that team's `owns`, and drop that exact glob from the old owner;
 *  - review load: a team whose median `in_review` wait is more than
 *    `waitFactor` × the org median, over at least `minTickets` reviewed
 *    tickets, and that has one tech lead → add a second reviewer seat.
 *
 * Nothing is applied here. `runReorgReview` files one `org.change`
 * DecisionRequest with the full new file; the host's handler
 * (`registerOrgChange`) writes it only after the CEO approves, only if the
 * file has not changed since, and only if the new org builds and narrows
 * nothing it must not (risky paths, the dependency policy).
 */

import { createHash } from "node:crypto";

import * as YAML from "yaml";

import { unifiedDiff } from "../context/memory/recipes/merge3";
import type { BoardContext } from "./board";
import { registerDecisionEffect } from "./decisionEffects";
import { seatsWithRole, type Department } from "./department";
import { buildOrgChart, PRESETS, WORKSPACE_ORG_YAML, type OrgChart } from "./orgChart";
import type { OwnershipMap } from "./ownership";
import { parseCharter, WORKSPACE_ORG_ROLES_DIR, type CharterSet } from "./roles/charter";
import { loadScorecardData } from "./scorecard";
import type { OrgEvent } from "./store/events";
import { ORG_SCHEMA_VERSIONS, type ChangeRequest, type DecisionRequest, type Ticket } from "./types";

export interface ReorgOptions {
  minLandings: number;
  share: number;
  waitFactor: number;
  minTickets: number;
}

export const DEFAULT_REORG_OPTIONS: ReorgOptions = { minLandings: 5, share: 0.7, waitFactor: 2, minTickets: 4 };

export type ReorgProposal =
  | { kind: "move_ownership"; team: string; glob: string; from?: string; evidence: string; cites: string[] }
  | { kind: "add_reviewer"; team: string; seat: string; evidence: string; cites: string[] };

export interface ReorgInput {
  chart: OrgChart;
  ownership: OwnershipMap;
  changeRequests: readonly ChangeRequest[];
  tickets: readonly Ticket[];
  ticketEvents: ReadonlyMap<string, readonly OrgEvent[]>;
}

/** `src/api/x/y.ts` → `src/api`; a top-level file has no directory. */
function dirKey(p: string): string | undefined {
  const parts = p.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts.length >= 3 ? `${parts[0]}/${parts[1]}` : parts.length === 2 ? parts[0] : undefined;
}

const median = (xs: number[]) => {
  const s = [...xs].sort((a, b) => a - b);
  return s.length ? (s.length % 2 ? s[(s.length - 1) / 2] : (s[s.length / 2 - 1] + s[s.length / 2]) / 2) : 0;
};

/** Total time each ticket spent in `in_review`, from its events. */
export function reviewWaits(events: ReadonlyMap<string, readonly OrgEvent[]>): Map<string, number> {
  const out = new Map<string, number>();
  for (const [id, list] of events) {
    let since: number | undefined;
    let total = 0;
    let reviewed = false;
    let prev: string | undefined;
    for (const e of list) {
      const s = (e.row as { state?: string } | null)?.state;
      if (!s || s === prev) {
        continue;
      }
      if (prev === "in_review" && since !== undefined) {
        total += e.at - since;
        reviewed = true;
        since = undefined;
      }
      if (s === "in_review") {
        since = e.at;
      }
      prev = s;
    }
    if (reviewed) {
      out.set(id, total);
    }
  }
  return out;
}

export function proposeReorg(input: ReorgInput, options: Partial<ReorgOptions> = {}): ReorgProposal[] {
  const o = { ...DEFAULT_REORG_OPTIONS, ...options };
  const teamOf = new Map(input.chart.seats.map((s) => [s.seat.id, s.seat.team]));
  const out: ReorgProposal[] = [];

  // Ownership drift.
  type DirEntry = { teams: Map<string, string[]>; total: string[] };
  const byDir = new Map<string, DirEntry>();
  for (const cr of input.changeRequests.filter((c) => c.state === "landed")) {
    const team = teamOf.get(cr.author);
    const dirs = new Set(Object.keys(cr.diffstat).map(dirKey).filter((d): d is string => Boolean(d)));
    for (const d of dirs) {
      const entry: DirEntry = byDir.get(d) ?? { teams: new Map(), total: [] };
      entry.total.push(cr.id);
      if (team) {
        entry.teams.set(team, [...(entry.teams.get(team) ?? []), cr.id]);
      }
      byDir.set(d, entry);
    }
  }
  const claimed = new Set<string>();
  for (const [dir, entry] of [...byDir.entries()].sort(([a], [b]) => a.localeCompare(b))) {
    if (entry.total.length < o.minLandings) {
      continue;
    }
    const [top, crs] = [...entry.teams.entries()].sort((a, b) => b[1].length - a[1].length || a[0].localeCompare(b[0]))[0] ?? [];
    if (!top || !crs || crs.length / entry.total.length < o.share) {
      continue;
    }
    const declared = input.ownership.declared(`${dir}/x`);
    if (declared?.team === top) {
      continue;
    }
    const glob = `${dir}/**`;
    if (claimed.has(glob)) {
      continue;
    }
    claimed.add(glob);
    out.push({
      kind: "move_ownership",
      team: top,
      glob,
      from: declared?.team,
      evidence: `${crs.length} of ${entry.total.length} landed changes in ${dir}/ came from team ${top}; ${declared ? `it is owned by ${declared.team} (${declared.glob})` : "nobody owns it"}`,
      cites: crs.slice(0, 10),
    });
  }

  // Review load.
  const waits = reviewWaits(input.ticketEvents);
  const ticketTeam = (t: Ticket) => (t.assignee ? teamOf.get(t.assignee) : undefined);
  const perTeam = new Map<string, { id: string; wait: number }[]>();
  for (const t of input.tickets) {
    const w = waits.get(t.id);
    const team = ticketTeam(t);
    if (w !== undefined && team) {
      perTeam.set(team, [...(perTeam.get(team) ?? []), { id: t.id, wait: w }]);
    }
  }
  const orgMedian = median([...waits.values()]);
  for (const team of input.chart.teams) {
    const rows = perTeam.get(team.id) ?? [];
    if (rows.length < o.minTickets || orgMedian <= 0) {
      continue;
    }
    const m = median(rows.map((r) => r.wait));
    const leads = input.chart.seats.filter((s) => s.seat.team === team.id && s.charter.role === "tech-lead");
    if (m > o.waitFactor * orgMedian && leads.length === 1) {
      out.push({
        kind: "add_reviewer",
        team: team.id,
        seat: `${leads[0].charter.name}-${team.id}-2`,
        evidence: `team ${team.id}'s median review wait is ${Math.round(m / 60_000)} min over ${rows.length} tickets, ${Math.round((m / orgMedian) * 10) / 10}× the org median; it has one reviewer (${leads[0].seat.id})`,
        cites: rows.map((r) => r.id).slice(0, 10),
      });
    }
  }
  return out;
}

/**
 * The new org.yaml text: the current file edited in place (comments kept),
 * or, with no file, the preset written out with the changes.
 */
export function applyReorg(chart: OrgChart, current: string | undefined, proposals: readonly ReorgProposal[]): string {
  const doc = current !== undefined ? YAML.parseDocument(current) : new YAML.Document(presetAsYaml(chart));
  const teams = doc.get("teams", true);
  if (!YAML.isSeq(teams)) {
    // A file without teams uses the preset's: write them out first.
    doc.set("teams", doc.createNode(presetAsYaml(chart).teams));
  }
  if (!YAML.isSeq(doc.get("seats", true))) {
    doc.set("seats", doc.createNode(presetAsYaml(chart).seats));
  }
  const teamNodes = doc.get("teams", true) as YAML.YAMLSeq;
  const seatNodes = doc.get("seats", true) as YAML.YAMLSeq;
  const teamNode = (id: string) => teamNodes.items.find((t) => YAML.isMap(t) && t.get("id") === id) as YAML.YAMLMap | undefined;
  for (const p of proposals) {
    const node = teamNode(p.team);
    if (!node) {
      continue;
    }
    if (p.kind === "move_ownership") {
      const owns = node.get("owns", true);
      if (YAML.isSeq(owns)) {
        if (!owns.items.some((i) => (YAML.isScalar(i) ? i.value : i) === p.glob)) {
          owns.add(p.glob);
        }
      } else {
        node.set("owns", doc.createNode([p.glob]));
      }
      // The same glob on the old team would tie; take it off so the move is exact.
      const old = p.from ? teamNode(p.from)?.get("owns", true) : undefined;
      if (YAML.isSeq(old)) {
        old.items = old.items.filter((i) => (YAML.isScalar(i) ? i.value : i) !== p.glob);
      }
    } else {
      const lead = node.get("lead");
      const charter = lead ? chart.seats.find((s) => s.seat.id === lead)?.charter.name : undefined;
      seatNodes.add(doc.createNode({ id: p.seat, charter: charter ?? "tech-lead", team: p.team }));
    }
  }
  return doc.toString({ lineWidth: 0 });
}

/** The preset as an org.yaml object (used when the workspace has no org.yaml yet). */
function presetAsYaml(chart: OrgChart): { version: 1; preset: string; teams: unknown[]; seats: unknown[] } {
  const base = PRESETS[chart.preset];
  return {
    version: 1,
    preset: chart.preset,
    teams: chart.teams.map((t) => ({ id: t.id, name: t.name, ...(t.lead ? { lead: t.lead } : {}), owns: [...t.ownedPaths] })),
    seats: base.seats.map((s) => ({ ...s })),
  };
}

export interface ReorgReviewResult {
  proposals: ReorgProposal[];
  decision?: DecisionRequest;
  skipped?: string;
}

const hash = (s: string) => createHash("sha256").update(s).digest("hex").slice(0, 16);

/**
 * File one reorg proposal for the CEO when the record supports one. At most
 * one open `org.change` at a time, and never the same file again after the
 * CEO declined it.
 */
export async function runReorgReview(
  dep: Pick<Department, "store" | "chart" | "ownership" | "now">,
  io: { readOrgYaml: () => Promise<string | undefined> },
  options: Partial<ReorgOptions> = {},
): Promise<ReorgReviewResult> {
  const data = await loadScorecardData(dep.store);
  const proposals = proposeReorg({ chart: dep.chart, ownership: dep.ownership, ...data }, options);
  if (!proposals.length) {
    return { proposals, skipped: "the record supports no change" };
  }
  const decisions = (await dep.store.list("decision")).rows.filter((d) => d.effect?.kind === "org.change");
  if (decisions.some((d) => d.state === "open")) {
    return { proposals, skipped: "a reorg proposal is already open" };
  }
  const before = await io.readOrgYaml();
  const after = applyReorg(dep.chart, before, proposals);
  if (after === before) {
    return { proposals, skipped: "org.yaml already says this" };
  }
  if (decisions.some((d) => d.effect?.data?.hash === hash(after))) {
    return { proposals, skipped: "the CEO already answered this proposal" };
  }
  const hoe = seatsWithRole(dep.chart, "head-of-engineering")[0];
  const diff = unifiedDiff(WORKSPACE_ORG_YAML, before, after, 80);
  const decision: DecisionRequest = {
    schemaVersion: ORG_SCHEMA_VERSIONS.decision as 1,
    id: await dep.store.nextId("decision"),
    from: hoe?.seat.id ?? "head-of-engineering",
    question: `Reorg: ${proposals.map((p) => (p.kind === "move_ownership" ? `${p.glob} → team ${p.team}` : `a second reviewer for team ${p.team}`)).join("; ")}?`.slice(0, 2_000),
    options: [
      {
        id: "approve",
        label: "Apply the change to org.yaml",
        consequence: [...proposals.map((p) => `- ${p.evidence} (${p.cites.join(", ")})`), "", diff].join("\n").slice(0, 2_000),
      },
      { id: "decline", label: "Keep the org as it is" },
    ],
    blocking: [],
    effect: { kind: "org.change", ref: WORKSPACE_ORG_YAML, data: { content: after.slice(0, 16_000), before: (before ?? "").slice(0, 16_000), hash: hash(after) } },
    state: "open",
    createdAt: dep.now(),
  };
  return { proposals, decision: await dep.store.put("decision", decision, { actor: decision.from, reason: "reorg proposal" }) };
}

/** What an approved org.change may not do, or undefined. */
export function orgChangeRefusal(before: OrgChart, after: OrgChart): string | undefined {
  const risky = new Set(after.riskyPaths);
  const dropped = before.riskyPaths.filter((p) => !risky.has(p));
  if (dropped.length) {
    return `it removes risky paths (${dropped.join(", ")})`;
  }
  if (JSON.stringify(before.dependencies ?? null) !== JSON.stringify(after.dependencies ?? null)) {
    return "it changes the dependency policy";
  }
  if (JSON.stringify(before.worktree ?? null) !== JSON.stringify(after.worktree ?? null) || before.epicTokens !== after.epicTokens) {
    return "it changes the worktree setup or the epic budget";
  }
  const roles = new Map(before.seats.map((s) => [s.seat.id, s.charter.role]));
  for (const s of after.seats) {
    const was = roles.get(s.seat.id);
    if (was && was !== s.charter.role) {
      return `seat ${s.seat.id} changes role (${was} → ${s.charter.role})`;
    }
  }
  return undefined;
}

/**
 * The host's `org.change` handler: write org.yaml only if it has not moved
 * since the proposal, the new file builds, and it narrows nothing it must not.
 */
export function registerOrgChange(io: {
  read: () => Promise<string | undefined>;
  write: (text: string) => Promise<string>;
  charters: () => Promise<CharterSet>;
  /** ORG-142 promotion: the workspace charter file of a candidate. */
  readCharter?: (name: string) => Promise<string | undefined>;
  writeCharter?: (name: string, text: string) => Promise<string>;
}): () => void {
  return registerDecisionEffect("org.change", async (ctx: BoardContext, effect) => {
    const content = effect.data?.content;
    if (!content) {
      return { ok: false, message: "the proposal carries no org.yaml" };
    }
    const current = (await io.read()) ?? "";
    if ((effect.data?.before ?? "") !== current.slice(0, 16_000)) {
      return { ok: false, message: `${WORKSPACE_ORG_YAML} changed since the proposal; it will be proposed again if the record still supports it` };
    }
    let value: unknown;
    try {
      value = YAML.parse(content);
    } catch (error) {
      return { ok: false, message: `the new org.yaml does not parse: ${error instanceof Error ? error.message : String(error)}` };
    }
    let charters = await io.charters();
    // ORG-142: a promotion flips one candidate charter to active, and nothing else about it.
    const promote = effect.data?.promote;
    let promotedText: string | undefined;
    if (promote) {
      const now = await io.readCharter?.(promote);
      if (!now || !io.writeCharter || !effect.data?.charter) {
        return { ok: false, message: `no candidate charter ${promote} to promote` };
      }
      if (now !== effect.data.charterBefore) {
        return { ok: false, message: `${promote} changed since the bench run; run the bench again` };
      }
      const refused = promotionRefusal(now, effect.data.charter);
      if (refused) {
        return { ok: false, message: `refused: ${refused}` };
      }
      const parsed = parseCharter(effect.data.charter, `${WORKSPACE_ORG_ROLES_DIR}/${promote}.md`, "workspace");
      if (!parsed.ok || parsed.charter.candidate) {
        return { ok: false, message: `the promoted charter does not parse as active` };
      }
      charters = { ...charters, charters: new Map([...charters.charters, [promote, parsed.charter]]) };
      promotedText = effect.data.charter;
    }
    const built = buildOrgChart(value, charters, { preset: ctx.chart.preset });
    if (!built.ok) {
      return { ok: false, message: `the new org does not build: ${built.errors.map((e) => e.message).join("; ")}` };
    }
    const refusal = orgChangeRefusal(ctx.chart, built.chart);
    if (refusal) {
      return { ok: false, message: `refused: ${refusal}` };
    }
    const charterFile = promote && promotedText !== undefined ? await io.writeCharter!(promote, promotedText) : undefined;
    const file = await io.write(content);
    return { ok: true, message: `Org updated: ${file}${charterFile ? `; ${promote} is active (${charterFile})` : ""}` };
  });
}

/** A promotion may change only `status: candidate` → `active`. */
export function promotionRefusal(before: string, after: string): string | undefined {
  const flipped = before.replace(/^status:\s*candidate\s*$/m, "status: active");
  if (flipped === before) {
    return "the charter is not a candidate";
  }
  return flipped === after ? undefined : "the promotion changes more than the charter's status";
}
