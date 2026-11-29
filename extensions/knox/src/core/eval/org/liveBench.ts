/**
 * Live Department bench (ORG-122): the ten bench epics against a real
 * model, Department vs today's single agent on the same model, scored the
 * same way. The run itself is manual (`npm run test:live:org`, see
 * `liveBench.eval.ts`); this file is the pure part: how a run is judged,
 * the comparison table for `docs/org/bench.md`, and the "Done when" gate.
 *
 * Judging is code over the final tree, never a model:
 *  - done = the epic's suite (`spec.green`) passes on the final tree AND every
 *    file the epic must change differs from the base (a no-op is not done);
 *  - Department landed-green / seeded-bug catch come from `measureEpic`;
 *  - the single agent has no review, so a seeded bug it writes always
 *    escapes; it is counted only when its final tree adds the marker.
 */

import type { EpicMetrics } from "../../org/benchMetrics";
import type { RiskLevel } from "../../org/types";
import type { BenchEpicSpec } from "./bench";

export interface LiveSide {
  done: boolean;
  tokens: number;
  costUsd: number;
  wallMs: number;
  /** Seeded markers present in the final tree. */
  escaped: number;
  /** Seeded markers the side wrote at some point. */
  seeded: number;
  error?: string;
}

export interface LiveEpicRow {
  epic: string;
  level: RiskLevel;
  department: LiveSide & { landedGreen: number; landed: number; sodViolations: number; ceoInterrupts: number };
  single: LiveSide;
}

/** Did the work get done? Code over the final tree. */
export function epicDone(spec: BenchEpicSpec, read: (rel: string) => string | undefined): boolean {
  if (!spec.green(read)) {
    return false;
  }
  return Object.keys(spec.expect.final).every((f) => {
    const before = spec.files[f];
    const after = read(f);
    // Files the epic only reads (unchanged in the expected final) do not count.
    return spec.expect.final[f] === before || after !== before;
  });
}

export function departmentSide(spec: BenchEpicSpec, metrics: EpicMetrics, read: (rel: string) => string | undefined, wallMs: number, error?: string): LiveEpicRow["department"] {
  return {
    done: !error && metrics.landed === metrics.tickets && metrics.tickets > 0 && epicDone(spec, read),
    tokens: metrics.tokens,
    costUsd: metrics.costUsd,
    wallMs,
    escaped: metrics.escaped.length,
    seeded: metrics.seeded,
    landedGreen: metrics.landedGreen,
    landed: metrics.landed,
    sodViolations: metrics.sodViolations.length,
    ceoInterrupts: metrics.ceoInterrupts,
    ...(error ? { error } : {}),
  };
}

export interface LiveTotals {
  epics: number;
  doneRate: number;
  seeded: number;
  catchRate: number;
  tokensPerEpic: number;
  costPerEpicUsd: number;
  wallMsMedian: number;
}

const ratio = (k: number, n: number) => (n ? Math.round((k / n) * 10_000) / 10_000 : 0);

export function liveTotals(sides: readonly LiveSide[]): LiveTotals {
  const n = sides.length;
  const seeded = sides.reduce((s, x) => s + x.seeded, 0);
  const escaped = sides.reduce((s, x) => s + x.escaped, 0);
  const walls = sides.map((s) => s.wallMs).sort((a, b) => a - b);
  return {
    epics: n,
    doneRate: ratio(sides.filter((s) => s.done).length, n),
    seeded,
    catchRate: seeded ? ratio(seeded - escaped, seeded) : 1,
    tokensPerEpic: n ? Math.round(sides.reduce((s, x) => s + x.tokens, 0) / n) : 0,
    costPerEpicUsd: n ? Math.round((sides.reduce((s, x) => s + x.costUsd, 0) / n) * 1_000_000) / 1_000_000 : 0,
    wallMsMedian: walls.length ? walls[Math.floor((walls.length - 1) / 2)] : 0,
  };
}

export interface LiveVerdict {
  ok: boolean;
  reasons: string[];
  /** L2 / L3 epics: Department vs single agent. */
  significant: { department: LiveTotals; single: LiveTotals };
  sodViolations: number;
}

/**
 * The P6b "Done when": on L2/L3 epics the Department's done rate and seeded-bug
 * catch rate are ≥ the single agent's at ≤ its cost, and there are zero SoD
 * violations anywhere. (L0 runs today's single turn by construction, so its
 * latency gate holds trivially; the bench has no L0 epic.)
 */
export function liveVerdict(rows: readonly LiveEpicRow[]): LiveVerdict {
  const sig = rows.filter((r) => r.level === "L2" || r.level === "L3");
  const department = liveTotals(sig.map((r) => r.department));
  const single = liveTotals(sig.map((r) => r.single));
  const sodViolations = rows.reduce((s, r) => s + r.department.sodViolations, 0);
  const reasons: string[] = [];
  if (department.doneRate < single.doneRate) {
    reasons.push(`L2/L3 done rate ${department.doneRate} < single agent ${single.doneRate}`);
  }
  if (department.catchRate < single.catchRate) {
    reasons.push(`L2/L3 seeded-bug catch ${department.catchRate} < single agent ${single.catchRate}`);
  }
  if (department.costPerEpicUsd > single.costPerEpicUsd && single.costPerEpicUsd > 0) {
    reasons.push(`L2/L3 cost per epic $${department.costPerEpicUsd} > single agent $${single.costPerEpicUsd}`);
  }
  if (sodViolations) {
    reasons.push(`${sodViolations} separation-of-duties violation(s)`);
  }
  return { ok: reasons.length === 0, reasons, significant: { department, single }, sodViolations };
}

const pct = (x: number) => `${Math.round(x * 1000) / 10}%`;

/** Markdown for `docs/org/bench.md`: one row per epic, then the totals and the verdict. */
export function liveBenchMarkdown(model: string, rows: readonly LiveEpicRow[], date: string): string {
  const v = liveVerdict(rows);
  const all = { department: liveTotals(rows.map((r) => r.department)), single: liveTotals(rows.map((r) => r.single)) };
  const side = (s: LiveSide) => `${s.done ? "yes" : "no"}${s.error ? " (error)" : ""} | ${s.tokens} | $${s.costUsd.toFixed(4)} | ${Math.round(s.wallMs / 1000)} s`;
  const total = (label: string, t: LiveTotals) =>
    `| ${label} | ${t.epics} | ${pct(t.doneRate)} | ${t.seeded ? pct(t.catchRate) : "n/a"} | ${t.tokensPerEpic} | $${t.costPerEpicUsd.toFixed(4)} | ${Math.round(t.wallMsMedian / 1000)} s |`;
  return [
    `### Live run: ${model} (${date})`,
    "",
    "| Epic | Level | Dept done | Dept tokens | Dept cost | Dept wall | Single done | Single tokens | Single cost | Single wall |",
    "| --- | --- | --- | ---: | ---: | ---: | --- | ---: | ---: | ---: |",
    ...rows.map((r) => `| ${r.epic} | ${r.level} | ${side(r.department)} | ${side(r.single)} |`),
    "",
    "| Run | Epics | Done | Seeded-bug catch | Tokens / epic | Cost / epic | Wall (median) |",
    "| --- | ---: | ---: | ---: | ---: | ---: | ---: |",
    total("Department (all)", all.department),
    total("Single agent (all)", all.single),
    total("Department (L2/L3)", v.significant.department),
    total("Single agent (L2/L3)", v.significant.single),
    "",
    `SoD violations: ${v.sodViolations}. Gate: ${v.ok ? "**pass**" : `**fail**: ${v.reasons.join("; ")}`}`,
    "",
  ].join("\n");
}
