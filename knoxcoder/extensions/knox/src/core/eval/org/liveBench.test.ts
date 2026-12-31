/** ORG-122: how a live run is judged and gated (pure; the run itself is manual). */

import { describe, expect, it } from "vitest";

import { BENCH_EPICS } from "./benchEpics";
import { epicDone, liveBenchMarkdown, liveTotals, liveVerdict, type LiveEpicRow, type LiveSide } from "./liveBench";

const spec = (id: string) => BENCH_EPICS.find((s) => s.id === id)!;
const side = (over: Partial<LiveSide> = {}): LiveSide => ({ done: true, tokens: 1000, costUsd: 0.01, wallMs: 10_000, escaped: 0, seeded: 0, ...over });
const dept = (over: Partial<LiveEpicRow["department"]> = {}): LiveEpicRow["department"] => ({
  ...side(),
  landed: 1,
  landedGreen: 1,
  sodViolations: 0,
  ceoInterrupts: 0,
  ...over,
});

describe("ORG-122 live bench judging", () => {
  it("counts an epic done only when the suite is green and the required files changed", () => {
    const s = spec("kconfig");
    const base = new Map(Object.entries(s.files));
    expect(epicDone(s, (p) => base.get(p))).toBe(false); // nothing changed
    const after = new Map([...base, ["drivers/foo/Kconfig", s.expect.final["drivers/foo/Kconfig"]!]]);
    expect(epicDone(s, (p) => after.get(p))).toBe(true);
    const red = new Map([...base, ["drivers/foo/Kconfig", "config FOO_DEBUG\n\tdepends on BAR\n"]]);
    expect(epicDone(s, (p) => red.get(p))).toBe(false); // depends on an undefined symbol
    // Files the epic only reads do not need to change.
    const d = spec("docs");
    const docs = new Map([...Object.entries(d.files), ["docs/cli.md", "# guide\n"]]);
    expect(epicDone(d, (p) => docs.get(p))).toBe(true);
  });

  it("gates on L2/L3 done rate, catch rate, cost, and zero SoD violations", () => {
    const rows: LiveEpicRow[] = [
      { epic: "feature", level: "L1", department: dept({ done: false }), single: side() },
      { epic: "refactor", level: "L2", department: dept(), single: side({ done: false }) },
      { epic: "security", level: "L3", department: dept({ seeded: 1 }), single: side({ seeded: 1, escaped: 1 }) },
    ];
    const v = liveVerdict(rows);
    expect(v.ok).toBe(true);
    expect(v.significant.department).toMatchObject({ epics: 2, doneRate: 1, catchRate: 1 });
    expect(v.significant.single).toMatchObject({ epics: 2, doneRate: 0.5, catchRate: 0 });

    const pricey = liveVerdict([{ ...rows[1], department: dept({ costUsd: 0.5 }) }]);
    expect(pricey.ok).toBe(false);
    expect(pricey.reasons[0]).toMatch(/cost per epic/);
    const sod = liveVerdict([{ ...rows[0], department: dept({ sodViolations: 1 }) }]);
    expect(sod.reasons).toEqual(["1 separation-of-duties violation(s)"]);
  });

  it("renders the docs table", () => {
    const md = liveBenchMarkdown("m", [{ epic: "bug", level: "L1", department: dept(), single: side({ done: false }) }], "2026-11-28");
    expect(md).toContain("### Live run: m (2026-11-28)");
    expect(md).toContain("| bug | L1 | yes | 1000 | $0.0100 | 10 s | no | 1000 | $0.0100 | 10 s |");
    expect(md).toContain("Gate: **pass**");
    expect(liveTotals([])).toMatchObject({ epics: 0, doneRate: 0, catchRate: 1 });
  });
});
