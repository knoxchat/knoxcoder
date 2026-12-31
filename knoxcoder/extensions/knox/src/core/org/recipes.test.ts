import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { RecipeMatch } from "../context/memory/recipes/RecipeMatcher";
import type { Recipe } from "../context/memory/recipes/types";
import { createMemoryWorktrees, createPredicateVerifier } from "../eval/org/fixtures";
import { applyCeoAction } from "./board";
import { resetDecisionEffects } from "./decisionEffects";
import { workflowEnvFor, type Department, type SeatRunRequest } from "./department";
import { buildOrgChart } from "./orgChart";
import type { SeatOutputName } from "./outputs";
import { OwnershipMap } from "./ownership";
import { playbookFor, proposeSkillFromRecipe, registerSkillPromotion, type OrgRecipePort } from "./recipes";
import { loadBuiltinCharters } from "./roles/charter";
import { runEngineerStage } from "./stages/engineer";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import type { Ticket } from "./types";

const T = 1_764_000_000_000;
let tmp: string;
let store: OrgStore;
let clock = T;
const now = () => ++clock;

function recipe(over: Partial<Recipe> = {}): Recipe {
  return {
    id: "f".repeat(64),
    projectId: "p",
    scope: "project",
    status: "verified",
    title: "Add a CLI flag",
    intentText: "add a cli flag with a test",
    intentFingerprint: "add cli flag",
    slots: [],
    preconditions: [],
    steps: [
      { kind: "write_file", path: "src/cli.ts" },
      { kind: "write_file", path: "test/cli.test.ts" },
      { kind: "command", command: "npm test" },
    ],
    sourceCheckpointIds: [],
    oracle: { kind: "test", passedAt: "2026-01-01T00:00:00Z", command: "npm test" },
    stats: { ok: 4, reverted: 0, failedVerify: 0 },
    captureCount: 2,
    createdAt: "2026-01-01T00:00:00Z",
    updatedAt: "2026-01-01T00:00:00Z",
    ...over,
  } as unknown as Recipe;
}

const match = (r: Recipe): RecipeMatch =>
  ({ recipe: r, score: 0.91, reason: "fingerprint_similar", why: "same intent", fingerprintSimilarity: 0.9, fusionScore: 0, fileOverlap: 1, replayable: true }) as RecipeMatch;

const TICKET: Ticket = {
  schemaVersion: 1,
  id: "KX-1",
  type: "feature",
  title: "Add --verbose flag",
  description: "parseArgs gains verbose",
  acceptance: [{ id: "ac-1", text: "verbose parsed", met: false }],
  scope: ["src/cli.ts", "test/cli.test.ts"],
  priority: "P2",
  risk: "L1",
  estimate: 2,
  state: "ready",
  reporter: "product-manager",
  assignee: "engineer-1",
  deps: [],
  createdAt: T,
  updatedAt: T,
};

function chartCtx() {
  const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
  if (!built.ok) {
    throw new Error("chart");
  }
  const ownership = OwnershipMap.fromChart(built.chart);
  return { chart: built.chart, ownership, env: workflowEnvFor(built.chart, ownership) };
}

beforeEach(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-recipes-"));
  store = await openOrgStore({ workspaceDir: "/ws/recipes", globalDir: path.join(tmp, "g"), now });
  resetDecisionEffects();
});

afterEach(async () => {
  resetDecisionEffects();
  await store.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

describe("playbooks (ORG-083)", () => {
  it("formats a verified match as data and fails open", async () => {
    const port: OrgRecipePort = { match: async () => [match(recipe())] };
    const p = await playbookFor(port, TICKET);
    expect(p?.section.title).toBe("Playbook: Add a CLI flag");
    expect(p?.section.body).toContain("1. write_file src/cli.ts");
    expect(p?.section.body).toContain("3. run `npm test`");
    expect(p?.section.body).toContain("Nothing is replayed for you.");
    expect(await playbookFor({ match: async () => [match(recipe({ status: "candidate" } as Partial<Recipe>))] }, TICKET)).toBeUndefined();
    expect(await playbookFor({ match: async () => Promise.reject(new Error("db")) }, TICKET)).toBeUndefined();
    expect(await playbookFor(undefined, TICKET)).toBeUndefined();
  });

  it("the engineer's first session starts from the playbook", async () => {
    await store.put("ticket", TICKET, { actor: "product-manager" });
    const { chart, ownership, env } = chartCtx();
    const user = new Map([["src/cli.ts", "a\n"], ["test/cli.test.ts", "t\n"]]);
    const worktrees = createMemoryWorktrees(user);
    const asked: SeatRunRequest<SeatOutputName>[] = [];
    const dep = {
      store,
      chart,
      ownership,
      env,
      now,
      log: () => {},
      worktrees,
      verifier: createPredicateVerifier("npm test", () => true),
      recipes: { match: async () => [match(recipe())] },
      runSeat: (async (req: SeatRunRequest<SeatOutputName>) => {
        asked.push(req);
        worktrees.trees.get("KX-1")!.files.set("src/cli.ts", "b\n");
        return { ok: true, output: { summary: "done", notes: [], scopeRequests: [] }, stoppedReason: "completed", steps: 1 };
      }) as Department["runSeat"],
    } as unknown as Department;
    const r = await runEngineerStage(dep, "KX-1");
    expect(r.ok).toBe(true);
    expect(r.playbook).toBe("f".repeat(64));
    expect(asked[0].sections?.map((s) => s.title)).toContain("Playbook: Add a CLI flag");
  });
});

describe("skill from recipe (ORG-083)", () => {
  it("files one CEO decision for an eligible recipe; approve writes the skill, decline does not", async () => {
    const { chart, ownership, env } = chartCtx();
    const ctx = { store, chart, ownership, env, now };
    const skillsDir = path.join(tmp, "skills");
    let current = recipe();
    registerSkillPromotion({ recipes: { get: async () => current }, skillsDir });

    expect(await proposeSkillFromRecipe({ store, now }, recipe({ stats: { ok: 1, reverted: 0, failedVerify: 0 } } as Partial<Recipe>), { from: "librarian" })).toBeUndefined();
    const d = (await proposeSkillFromRecipe({ store, now }, current, { from: "librarian", reason: "used by 4 tickets" }))!;
    expect(d).toMatchObject({ from: "librarian", effect: { kind: "skill.promote", ref: current.id }, recommendation: "approve" });
    expect((await proposeSkillFromRecipe({ store, now }, current, { from: "librarian" }))?.id).toBe(d.id);

    const ok = await applyCeoAction(ctx, { action: "answerDecision", id: d.id, optionId: "approve" } as never);
    expect(ok).toMatchObject({ ok: true });
    expect(ok.error).toBeUndefined();
    const skill = fs.readFileSync(path.join(skillsDir, "add-a-cli-flag", "SKILL.md"), "utf8");
    expect(skill).toContain("name: add-a-cli-flag");
    const memo = (await store.list("memo")).rows.at(-1)!;
    expect(memo).toMatchObject({ from: "ceo", to: { kind: "seat", seat: "librarian" }, subject: `${d.id} skill.promote: applied` });

    // A second proposal, declined: nothing written. Then one whose recipe was reverted meanwhile.
    current = recipe({ id: "e".repeat(64), title: "Bump a dependency" } as Partial<Recipe>);
    const d2 = (await proposeSkillFromRecipe({ store, now }, current, { from: "librarian" }))!;
    await applyCeoAction(ctx, { action: "answerDecision", id: d2.id, optionId: "decline" } as never);
    expect(fs.existsSync(path.join(skillsDir, "bump-a-dependency"))).toBe(false);
    const d3 = (await proposeSkillFromRecipe({ store, now }, recipe({ id: "d".repeat(64), title: "Rename a symbol" } as Partial<Recipe>), { from: "librarian" }))!;
    current = recipe({ id: "d".repeat(64), title: "Rename a symbol", stats: { ok: 4, reverted: 1, failedVerify: 0 } } as Partial<Recipe>);
    const late = await applyCeoAction(ctx, { action: "answerDecision", id: d3.id, optionId: "approve" } as never);
    expect(late.ok).toBe(true);
    expect(late.error).toMatch(/no longer eligible/);
    expect(fs.existsSync(path.join(skillsDir, "rename-a-symbol"))).toBe(false);
  });
});
