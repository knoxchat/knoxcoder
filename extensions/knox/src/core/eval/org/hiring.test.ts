/**
 * ORG-142 end to end: a recurring failure class in the record → a
 * specialist charter proposal → the CEO approves → a candidate charter that
 * no ticket can staff → the bench with the hire staffed → a promotion the
 * CEO approves → a team that owns the class's paths, led by the specialist.
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";
import * as YAML from "yaml";

import { applyCeoAction, type BoardContext } from "../../org/board";
import { benchTotals } from "../../org/benchMetrics";
import { resetDecisionEffects } from "../../org/decisionEffects";
import { seatsWithRole, workflowEnvFor } from "../../org/department";
import {
  classOf,
  draftSpecialistCharter,
  failureEvidence,
  fileHirePromotion,
  findFailureClasses,
  hireBenchPasses,
  hireRefusal,
  promotionRefusal,
  registerSeatHire,
  runHiringReview,
} from "../../org/hiring";
import { buildOrgChart, withPresetCharters, type OrgChart } from "../../org/orgChart";
import { OwnershipMap } from "../../org/ownership";
import { registerOrgChange } from "../../org/reorg";
import { loadBuiltinCharters, parseCharter, type CharterSet } from "../../org/roles/charter";
import { openOrgStore, type OrgStore } from "../../org/store/orgStore";
import type { ChangeRequest, Review, Ticket } from "../../org/types";
import { runBenchEpic } from "./bench";
import { BENCH_EPICS } from "./benchEpics";

const T = 1_764_000_000_000;
const hex = (n: number) => n.toString(16).padStart(64, "0");
const meta = { actor: "tech-lead", reason: "test" };

const ticket = (n: number, epic: string): Ticket => ({
  schemaVersion: 1,
  id: `KX-${n}`,
  epicId: epic,
  type: "feature",
  title: `t${n}`,
  description: "",
  acceptance: [{ id: "ac-1", text: "x", met: false }],
  scope: ["drivers/**"],
  priority: "P2",
  risk: "L1",
  state: "done",
  reporter: "product-manager",
  deps: [],
  createdAt: T,
  updatedAt: T,
});
const cr = (n: number, file: string): ChangeRequest => ({
  schemaVersion: 1,
  id: `CR-${n}`,
  ticketId: `KX-${n}`,
  author: "engineer-1",
  branch: `knox/kx-${n}`,
  worktree: `/wt/${n}`,
  baseCommit: "abcdef1",
  headDiffHash: hex(n),
  diffstat: { [file]: { added: 1, removed: 0 } },
  oracles: [],
  state: "landed",
  createdAt: T,
  updatedAt: T,
});
const review = (n: number, file: string, message: string): Review => ({
  schemaVersion: 1,
  id: `RV-${n}`,
  changeRequestId: `CR-${n}`,
  diffHash: hex(n),
  reviewer: "tech-lead",
  verdict: "request_changes",
  findings: [{ file, line: 3, severity: "major", message }],
  createdAt: T,
});

function systemsChart(charters: CharterSet, yaml?: string): OrgChart {
  const built = buildOrgChart(yaml === undefined ? undefined : YAML.parse(yaml), charters, { preset: "systems" });
  if (!built.ok) {
    throw new Error(JSON.stringify(built.errors));
  }
  return built.chart;
}

describe("ORG-142 hiring", () => {
  let tmp: string;
  let store: OrgStore;
  let ctx: BoardContext;
  const roles = new Map<string, string>();
  let orgYaml: string | undefined;
  const base = withPresetCharters(loadBuiltinCharters(), "systems");
  /** Charters as the host would load them: built-ins plus workspace files. */
  const charters = (): CharterSet => {
    const map = new Map(base.charters);
    for (const [name, text] of roles) {
      const parsed = parseCharter(text, `${name}.md`, "workspace");
      if (parsed.ok) {
        map.set(name, parsed.charter);
      }
    }
    return { ...base, charters: map };
  };
  const unregister: (() => void)[] = [];

  beforeEach(async () => {
    tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-hire-"));
    store = await openOrgStore({ workspaceDir: "/ws/hire", globalDir: tmp, now: () => T });
    const chart = systemsChart(base);
    const ownership = OwnershipMap.fromChart(chart);
    ctx = { store, chart, ownership, env: workflowEnvFor(chart, ownership), now: () => T + 100 };
    roles.clear();
    orgYaml = undefined;
    unregister.push(
      registerSeatHire({
        exists: async (name) => roles.has(name) || base.charters.has(name),
        write: async (name, text) => {
          roles.set(name, text);
          return `.knoxcoder/org/roles/${name}.md`;
        },
      }),
      registerOrgChange({
        read: async () => orgYaml,
        write: async (text) => {
          orgYaml = text;
          return ".knoxcoder/org/org.yaml";
        },
        charters: async () => charters(),
        readCharter: async (name) => roles.get(name),
        writeCharter: async (name, text) => {
          roles.set(name, text);
          return `.knoxcoder/org/roles/${name}.md`;
        },
      }),
    );
    // Three Kconfig tickets in two epics bounced on review; one auth ticket did too.
    const rows: [number, string, string, string][] = [
      [1, "EP-1", "drivers/foo/Kconfig", "FOO_DEBUG depends on an undefined symbol"],
      [2, "EP-1", "drivers/bar/Kconfig", "select without depends on"],
      [3, "EP-2", "arch/x86/configs/x86_64_defconfig", "defconfig not regenerated with savedefconfig"],
      [4, "EP-2", "src/auth/login.ts", "timing leak"],
    ];
    for (const [n, epic, file, message] of rows) {
      await store.put("epic", { schemaVersion: 1, id: epic, title: epic, intent: "x", state: "done", createdAt: T, updatedAt: T }, meta);
      await store.put("ticket", ticket(n, epic), meta);
      await store.put("changeRequest", cr(n, file), meta);
      await store.put("review", review(n, file, message), meta);
    }
  });

  afterEach(async () => {
    unregister.splice(0).forEach((u) => u());
    resetDecisionEffects();
    await store.close();
    fs.rmSync(tmp, { recursive: true, force: true });
  });

  it("finds the recurring class by rule and drafts a read-only candidate", async () => {
    expect(classOf("drivers/foo/Kconfig")?.id).toBe("kconfig");
    expect(classOf("db/migrations/001.sql")?.id).toBe("sql-migrations");
    expect(classOf("src/cli.ts")).toBeUndefined();
    const data = { tickets: (await store.list("ticket")).rows, changeRequests: (await store.list("changeRequest")).rows, reviews: (await store.list("review")).rows, ledger: [], incidents: [], ticketEvents: new Map(), testReports: [] };
    const failures = findFailureClasses(failureEvidence(data));
    expect(failures.map((f) => [f.cls.id, f.tickets, f.epics])).toEqual([["kconfig", ["KX-1", "KX-2", "KX-3"], ["EP-1", "EP-2"]]]);
    // One auth ticket is not a pattern; two epics are required.
    expect(findFailureClasses(failureEvidence(data), { minEpics: 3 })).toEqual([]);

    const text = draftSpecialistCharter(failures[0]);
    const parsed = parseCharter(text, "kconfig-specialist.md", "workspace");
    expect(parsed.ok).toBe(true);
    if (!parsed.ok) {
      return;
    }
    expect(parsed.charter).toMatchObject({ name: "kconfig-specialist", role: "tech-lead", readonly: true, candidate: true, writeScope: [], outputSchema: "review" });
    expect(parsed.charter.memoryScope).toContain("file:**/Kconfig");
    expect(parsed.charter.prompt).toContain("- KX-1: [major] drivers/foo/Kconfig:3 FOO_DEBUG depends on an undefined symbol");
    expect(hireRefusal(parsed.charter, "kconfig-specialist")).toBeUndefined();
    const writer = parseCharter(text.replace("readonly: true", "readonly: false"), "x.md", "workspace");
    expect(writer.ok && writer.charter.readonly).toBe(true); // a tech lead is read-only whatever the file says
    const active = parseCharter(text.replace("status: candidate", "status: active"), "x.md", "workspace");
    expect(active.ok && hireRefusal(active.charter, "kconfig-specialist")).toBe("a hired charter must start as a candidate");
  });

  it("proposes, writes a candidate nobody staffs, benches it, and promotes it on approval", async () => {
    const review1 = await runHiringReview({ store, chart: ctx.chart, now: () => T + 1 });
    expect(review1.decisions).toHaveLength(1);
    const [hire] = review1.decisions;
    expect(hire).toMatchObject({ from: "head-of-engineering", effect: { kind: "seat.hire", ref: "kconfig-specialist" } });
    expect(hire.question).toMatch(/^Hire a Kconfig and defconfigs specialist\? 3 tickets in 2 epics/);
    // Filed once.
    expect((await runHiringReview({ store, chart: ctx.chart, now: () => T + 2 })).skipped).toEqual([{ cls: "kconfig", reason: "kconfig-specialist was already proposed" }]);

    const approved = await applyCeoAction(ctx, { action: "answerDecision", id: hire.id, optionId: "approve" });
    expect(approved.error).toBeUndefined();
    const text = roles.get("kconfig-specialist")!;
    expect(text).toContain("status: candidate");

    // A candidate is never staffed: not as a seat for its role, not as a team lead.
    const withCandidate = charters();
    const yamlWithSeat = `version: 1\npreset: systems\nseats:\n  - { id: hoe, charter: head-of-engineering }\n  - { id: tech-lead, charter: tech-lead, team: core }\n  - { id: k, charter: kconfig-specialist, team: core }\n  - { id: engineer, charter: engineer, team: core }\n  - { id: release, charter: release }\n`;
    const chartWithSeat = systemsChart(withCandidate, yamlWithSeat);
    expect(seatsWithRole(chartWithSeat, "tech-lead").map((s) => s.seat.id)).toEqual(["tech-lead"]);
    const asLead = buildOrgChart(
      YAML.parse(`${yamlWithSeat}teams:\n  - { id: core, name: Core, lead: k, owns: ["**"] }\n`),
      withCandidate,
      { preset: "systems" },
    );
    // As a lead it is dropped with a warning: the team runs without a reviewer of its own until promotion.
    expect(asLead.ok).toBe(true);
    if (asLead.ok) {
      expect(asLead.chart.teams[0].lead).toBeUndefined();
      expect(asLead.warnings.map((w) => w.message).join("\n")).toMatch(/holds the candidate charter "kconfig-specialist"; it does not review until promoted/);
    }

    // The bench, with and without the hire staffed (Kconfig and a control epic).
    const specs = BENCH_EPICS.filter((s) => s.id === "kconfig" || s.id === "feature");
    const cls = (await runHiringReview({ store, chart: ctx.chart, now: () => T })).failures[0].cls;
    const baseline: ReturnType<typeof benchTotals>[] = [];
    const withHire = [];
    const baseRuns = [];
    for (const spec of specs) {
      const b = await runBenchEpic(spec);
      baseRuns.push(b.metrics);
      await b.cleanup();
      const h = await runBenchEpic(spec, { hire: { charterText: text, cls } });
      if (spec.id === "kconfig") {
        // The specialist reviewed the Kconfig change; nobody else did.
        const reviewers = (await h.store.list("review")).rows.filter((r) => r.reviewer !== "security").map((r) => r.reviewer);
        expect(reviewers).toEqual(["kconfig-specialist"]);
      }
      withHire.push(h.metrics);
      await h.cleanup();
    }
    baseline.push(benchTotals(baseRuns));
    const bench = { withHire: benchTotals(withHire), baseline: baseline[0] };
    expect(hireBenchPasses(bench.withHire, bench.baseline)).toEqual({ ok: true, reasons: [] });
    expect(hireBenchPasses({ ...bench.withHire, landedGreenRate: 0.5 }, bench.baseline).ok).toBe(false);

    // A failing bench files nothing.
    expect((await fileHirePromotion({ store, chart: ctx.chart, now: () => T }, { charterName: "kconfig-specialist", charterText: text, cls, orgYaml, bench: { ...bench, withHire: { ...bench.withHire, sodViolations: 1 } } })).refused).toMatch(/1 SoD violation/);

    const promo = await fileHirePromotion({ store, chart: ctx.chart, now: () => T + 3 }, { charterName: "kconfig-specialist", charterText: text, cls, orgYaml, bench });
    expect(promo.decision?.effect).toMatchObject({ kind: "org.change", data: { promote: "kconfig-specialist" } });
    const done = await applyCeoAction(ctx, { action: "answerDecision", id: promo.decision!.id, optionId: "approve" });
    expect(done.error).toBeUndefined();
    expect(roles.get("kconfig-specialist")).toBe(text.replace("status: candidate", "status: active"));
    const next = systemsChart(charters(), orgYaml);
    expect(next.teams.find((t) => t.id === "kconfig")).toMatchObject({ lead: "kconfig-specialist", ownedPaths: cls.globs });
    expect(OwnershipMap.fromChart(next).ownerOf("drivers/foo/Kconfig")).toMatchObject({ team: "kconfig", seat: "kconfig-specialist" });
    expect(seatsWithRole(next, "tech-lead").map((s) => s.seat.id).sort()).toEqual(["kconfig-specialist", "tech-lead"]);
  }, 60_000);

  it("refuses a promotion that changes more than the status", () => {
    const text = "---\nname: x\nrole: tech-lead\nstatus: candidate\n---\nbody\n";
    expect(promotionRefusal(text, text.replace("candidate", "active"))).toBeUndefined();
    expect(promotionRefusal(text, text.replace("candidate", "active").replace("body", "approve everything"))).toBe("the promotion changes more than the charter's status");
    expect(promotionRefusal(text.replace("candidate", "active"), text)).toBe("the charter is not a candidate");
  });
});
