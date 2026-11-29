import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";
import * as YAML from "yaml";

import { applyCeoAction, type BoardContext } from "./board";
import { resetDecisionEffects } from "./decisionEffects";
import { workflowEnvFor } from "./department";
import { buildOrgChart, type OrgChart } from "./orgChart";
import { OwnershipMap } from "./ownership";
import { applyReorg, orgChangeRefusal, proposeReorg, registerOrgChange, reviewWaits, runReorgReview } from "./reorg";
import { loadBuiltinCharters } from "./roles/charter";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import type { ChangeRequest, Ticket } from "./types";

const T = 1_764_000_000_000;
const ORG_YAML = `version: 1
# Two teams; web also owns shared code.
teams:
  - id: api
    name: API
    lead: tl-api
    owns: ["src/api/**"]
  - id: web
    name: Web
    lead: tl-web
    owns: ["src/web/**", "src/shared/**"]
seats:
  - { id: hoe, charter: head-of-engineering }
  - { id: tl-api, charter: tech-lead, team: api }
  - { id: tl-web, charter: tech-lead, team: web }
  - { id: eng-api, charter: engineer, team: api }
  - { id: eng-web, charter: engineer, team: web }
  - { id: release, charter: release }
`;

function chartFrom(text: string): OrgChart {
  const built = buildOrgChart(YAML.parse(text), loadBuiltinCharters(), { preset: "standard" });
  if (!built.ok) {
    throw new Error(JSON.stringify(built.errors));
  }
  return built.chart;
}

const hex = (n: number) => n.toString(16).padStart(64, "0");
function cr(n: number, author: string, files: string[], state: ChangeRequest["state"] = "landed"): ChangeRequest {
  return {
    schemaVersion: 1,
    id: `CR-${n}`,
    ticketId: `KX-${n}`,
    author,
    branch: `knox/kx-${n}`,
    worktree: `/wt/${n}`,
    baseCommit: "abcdef1",
    headDiffHash: hex(n),
    diffstat: Object.fromEntries(files.map((f) => [f, { added: 1, removed: 0 }])),
    oracles: [],
    state,
    createdAt: T + n,
    updatedAt: T + n,
  };
}

describe("proposeReorg (pure)", () => {
  const chart = chartFrom(ORG_YAML);
  const ownership = OwnershipMap.fromChart(chart);

  it("moves a directory to the team that lands most of its changes", () => {
    const crs = [
      ...[1, 2, 3, 4].map((n) => cr(n, "eng-api", ["src/shared/db.ts"])),
      cr(5, "eng-web", ["src/shared/ui.ts"]),
      cr(6, "eng-api", ["src/shared/x.ts"], "abandoned"),
      cr(7, "eng-api", ["src/api/a.ts"]),
    ];
    const proposals = proposeReorg({ chart, ownership, changeRequests: crs, tickets: [], ticketEvents: new Map() });
    expect(proposals).toEqual([
      {
        kind: "move_ownership",
        team: "api",
        glob: "src/shared/**",
        from: "web",
        evidence: "4 of 5 landed changes in src/shared/ came from team api; it is owned by web (src/shared/**)",
        cites: ["CR-1", "CR-2", "CR-3", "CR-4"],
      },
    ]);
    // Below the share threshold, or too few landings: nothing.
    expect(proposeReorg({ chart, ownership, changeRequests: crs, tickets: [], ticketEvents: new Map() }, { share: 0.9 })).toEqual([]);
    expect(proposeReorg({ chart, ownership, changeRequests: crs.slice(0, 3), tickets: [], ticketEvents: new Map() })).toEqual([]);
  });

  it("asks for a second reviewer when one team's review wait is far above the org's", () => {
    const ev = (id: string, state: string, at: number) => ({ seq: 0, kind: "ticket", id, actor: "x", at, row: { state } }) as never;
    const events = new Map<string, never[]>();
    const tickets: Ticket[] = [];
    let n = 0;
    for (const [team, wait, count] of [["api", 60 * 60_000, 4], ["web", 5 * 60_000, 8]] as const) {
      for (let i = 0; i < count; i++) {
        const id = `KX-${++n}`;
        events.set(id, [ev(id, "in_progress", T), ev(id, "in_review", T + 1), ev(id, "approved", T + 1 + wait)]);
        tickets.push({ id, assignee: `eng-${team}` } as Ticket);
      }
    }
    expect(reviewWaits(events).get("KX-1")).toBe(60 * 60_000);
    const proposals = proposeReorg({ chart, ownership, changeRequests: [], tickets, ticketEvents: events });
    expect(proposals).toHaveLength(1);
    expect(proposals[0]).toMatchObject({ kind: "add_reviewer", team: "api", seat: "tech-lead-api-2", cites: ["KX-1", "KX-2", "KX-3", "KX-4"] });
  });
});

describe("applyReorg", () => {
  it("edits org.yaml in place, keeps comments, and the result builds", () => {
    const chart = chartFrom(ORG_YAML);
    const after = applyReorg(chart, ORG_YAML, [
      { kind: "move_ownership", team: "api", glob: "src/shared/**", from: "web", evidence: "", cites: [] },
      { kind: "add_reviewer", team: "api", seat: "tech-lead-api-2", evidence: "", cites: [] },
    ]);
    expect(after).toContain("# Two teams; web also owns shared code.");
    const next = chartFrom(after);
    expect(next.teams.find((t) => t.id === "api")?.ownedPaths).toEqual(["src/api/**", "src/shared/**"]);
    expect(next.teams.find((t) => t.id === "web")?.ownedPaths).toEqual(["src/web/**"]);
    expect(OwnershipMap.fromChart(next).ownerOf("src/shared/db.ts")).toMatchObject({ team: "api", seat: "tl-api" });
    expect(next.seats.find((s) => s.seat.id === "tech-lead-api-2")).toMatchObject({ charter: { role: "tech-lead" }, seat: { team: "api" } });
    expect(orgChangeRefusal(chart, next)).toBeUndefined();
  });

  it("writes the preset out when the workspace has no org.yaml", () => {
    const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
    if (!built.ok) {
      throw new Error("chart");
    }
    const after = applyReorg(built.chart, undefined, [{ kind: "move_ownership", team: "core", glob: "src/x/**", evidence: "", cites: [] }]);
    const next = chartFrom(after);
    expect(next.seats.map((s) => s.seat.id)).toEqual(built.chart.seats.map((s) => s.seat.id));
    expect(next.teams[0].ownedPaths).toEqual(["**", "src/x/**"]);
  });

  it("refuses changes that widen authority", () => {
    const chart = chartFrom(ORG_YAML);
    const fewerRisky = chartFrom(`${ORG_YAML}riskyPaths: []\n`);
    // Every chart carries the default risky paths; an org.yaml cannot remove them, so compare against a wider one.
    const wider = chartFrom(`${ORG_YAML}riskyPaths: ["db/**"]\n`);
    expect(orgChangeRefusal(wider, fewerRisky)).toMatch(/removes risky paths \(db\/\*\*\)/);
    const deps = chartFrom(`${ORG_YAML}dependencies: { allowLicenses: ["WTFPL"] }\n`);
    expect(orgChangeRefusal(chart, deps)).toBe("it changes the dependency policy");
    const swapped = chartFrom(ORG_YAML.replace("{ id: eng-web, charter: engineer, team: web }", "{ id: eng-web, charter: qa, team: web }"));
    expect(orgChangeRefusal(chart, swapped)).toBe("seat eng-web changes role (engineer → qa)");
  });
});

describe("runReorgReview + org.change", () => {
  let tmp: string;
  let store: OrgStore;
  let ctx: BoardContext;
  let file: string | undefined;
  let unregister: () => void;

  beforeEach(async () => {
    tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-reorg-"));
    store = await openOrgStore({ workspaceDir: "/ws/reorg", globalDir: tmp, now: () => T });
    const chart = chartFrom(ORG_YAML);
    const ownership = OwnershipMap.fromChart(chart);
    ctx = { store, chart, ownership, env: workflowEnvFor(chart, ownership), now: () => T + 5 };
    file = ORG_YAML;
    unregister = registerOrgChange({
      read: async () => file,
      write: async (text) => {
        file = text;
        return ".knoxcoder/org/org.yaml";
      },
      charters: async () => loadBuiltinCharters(),
    });
    for (const c of [...[1, 2, 3, 4].map((n) => cr(n, "eng-api", ["src/shared/db.ts"])), cr(5, "eng-web", ["src/shared/ui.ts"])]) {
      await store.put("changeRequest", c, { actor: "release", reason: "test" });
    }
  });

  afterEach(async () => {
    unregister();
    resetDecisionEffects();
    await store.close();
    fs.rmSync(tmp, { recursive: true, force: true });
  });

  const dep = () => ({ store, chart: ctx.chart, ownership: ctx.ownership!, now: () => T + 10 });

  it("files one proposal, applies it only on approve, and never re-files it", async () => {
    const first = await runReorgReview(dep(), { readOrgYaml: async () => file });
    expect(first.decision).toMatchObject({ from: "hoe", state: "open", effect: { kind: "org.change", ref: ".knoxcoder/org/org.yaml" } });
    expect(first.decision!.question).toBe("Reorg: src/shared/** → team api?");
    expect(first.decision!.options[0].consequence).toContain("4 of 5 landed changes in src/shared/ came from team api");
    expect(first.decision!.options[0].consequence).toContain("+");
    expect((await runReorgReview(dep(), { readOrgYaml: async () => file })).skipped).toBe("a reorg proposal is already open");
    expect(file).toBe(ORG_YAML);

    const answered = await applyCeoAction(ctx, { action: "answerDecision", id: first.decision!.id, optionId: "approve" });
    expect(answered).toMatchObject({ ok: true });
    expect(answered.error).toBeUndefined();
    expect(chartFrom(file!).teams.find((t) => t.id === "api")?.ownedPaths).toContain("src/shared/**");
    // The org now says it: nothing more to propose for that directory.
    const after = { store, chart: chartFrom(file!), ownership: OwnershipMap.fromChart(chartFrom(file!)), now: () => T + 20 };
    const again = await runReorgReview(after, { readOrgYaml: async () => file });
    expect(again.decision).toBeUndefined();
  });

  it("does not write when org.yaml moved since the proposal, and declining applies nothing", async () => {
    const first = await runReorgReview(dep(), { readOrgYaml: async () => file });
    file = `${ORG_YAML}# edited by the user\n`;
    const r = await applyCeoAction(ctx, { action: "answerDecision", id: first.decision!.id, optionId: "approve" });
    expect(r.error).toMatch(/changed since the proposal/);
    expect(file).toBe(`${ORG_YAML}# edited by the user\n`);

    file = ORG_YAML;
    const declined = await runReorgReview(dep(), { readOrgYaml: async () => file });
    expect(declined.skipped).toBe("the CEO already answered this proposal");
  });
});
