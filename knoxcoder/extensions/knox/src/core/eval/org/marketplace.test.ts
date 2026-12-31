/**
 * ORG-144: org presets as signed team bundles. A publisher exports and
 * signs; an importer sees who signed it (or that nobody did, or that the
 * files were changed); every imported Department charter lands as a
 * candidate that nothing staffs until the bench passes and the CEO promotes it.
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";
import * as YAML from "yaml";

import {
  bundleKeyId,
  exportTeamBundle,
  generateBundleKeyPair,
  importTeamBundle,
  markCharterCandidate,
  parseTeamBundle,
  signTeamBundle,
  verifyTeamBundle,
} from "../../config/teamBundle";
import { applyCeoAction } from "../../org/board";
import { benchTotals } from "../../org/benchMetrics";
import { resetDecisionEffects } from "../../org/decisionEffects";
import { seatsWithRole, workflowEnvFor } from "../../org/department";
import { fileCandidatePromotion } from "../../org/hiring";
import { buildOrgChart } from "../../org/orgChart";
import { OwnershipMap } from "../../org/ownership";
import { registerOrgChange } from "../../org/reorg";
import { loadBuiltinCharters, parseCharter, type CharterSet } from "../../org/roles/charter";
import { openOrgStore } from "../../org/store/orgStore";
import type { Recipe } from "../../context/memory/recipes/types";
import { runBenchEpic } from "./bench";
import { BENCH_EPICS } from "./benchEpics";

const REVIEWER = `---
name: api-reviewer
description: Reviews the public API
role: tech-lead
tier: top
outputSchema: review
---
You review every change to the public API.
`;
const ORG_YAML = `version: 1
teams:
  - { id: core, name: Core, lead: api-reviewer, owns: ["**"] }
seats:
  - { id: head-of-engineering, charter: head-of-engineering }
  - { id: api-reviewer, charter: api-reviewer, team: core }
  - { id: tech-lead, charter: tech-lead, team: core }
  - { id: engineer, charter: engineer, team: core, count: 2 }
  - { id: qa, charter: qa, team: core }
  - { id: architect, charter: architect }
  - { id: security, charter: security, onDemand: true }
  - { id: release, charter: release }
`;

let src: string;
let dst: string;
let tmp: string;

beforeEach(() => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-market-"));
  src = path.join(tmp, "publisher");
  dst = path.join(tmp, "importer");
  for (const [rel, text] of [
    [".knoxcoder/org/org.yaml", ORG_YAML],
    [".knoxcoder/org/roles/api-reviewer.md", REVIEWER],
    [".knoxcoder/agents/helper.md", "---\nname: helper\ndescription: legacy agent\n---\nHelp.\n"],
    ["skills/api-sop/SKILL.md", "# API SOP\n1. Read the contract first.\n"],
  ] as const) {
    fs.mkdirSync(path.dirname(path.join(src, rel)), { recursive: true });
    fs.writeFileSync(path.join(src, rel), text);
  }
  fs.mkdirSync(dst, { recursive: true });
});

afterEach(() => {
  resetDecisionEffects();
  fs.rmSync(tmp, { recursive: true, force: true });
});

const read = (rel: string) => fs.readFileSync(path.join(dst, rel), "utf8");
function chartAt(dir: string) {
  const roles = path.join(dir, ".knoxcoder/org/roles");
  const base = loadBuiltinCharters();
  const map = new Map(base.charters);
  for (const f of fs.existsSync(roles) ? fs.readdirSync(roles) : []) {
    const parsed = parseCharter(fs.readFileSync(path.join(roles, f), "utf8"), f, "workspace");
    if (parsed.ok) {
      map.set(parsed.charter.name, parsed.charter);
    }
  }
  const charters: CharterSet = { ...base, charters: map };
  const built = buildOrgChart(YAML.parse(fs.readFileSync(path.join(dir, ".knoxcoder/org/org.yaml"), "utf8")), charters, { preset: "standard" });
  return { built, charters };
}

describe("ORG-144 signed org bundles", () => {
  it("signs, verifies, and catches tampering", () => {
    const keys = generateBundleKeyPair();
    const { bundle } = exportTeamBundle(src, "api-org");
    expect(verifyTeamBundle(bundle)).toEqual({ status: "unsigned" });
    const signed = signTeamBundle(bundle, keys.privateKeyPem);
    const id = bundleKeyId(keys.publicKey);
    // Through JSON and back, as a file would travel.
    const parsed = parseTeamBundle(JSON.stringify(signed));
    if ("error" in parsed) {
      throw new Error(parsed.error);
    }
    expect(verifyTeamBundle(parsed)).toEqual({ status: "valid", keyId: id, trusted: false });
    expect(verifyTeamBundle(parsed, [id])).toEqual({ status: "valid", keyId: id, trusted: true });
    // File order does not matter; content does.
    expect(verifyTeamBundle({ ...parsed, files: [...parsed.files].reverse() }).status).toBe("valid");
    const tampered = { ...parsed, files: parsed.files.map((f) => (f.path.endsWith("api-reviewer.md") ? { ...f, content: f.content.replace("review", "approve") } : f)) };
    expect(verifyTeamBundle(tampered)).toMatchObject({ status: "invalid", keyId: id, reason: "the files do not match the signature" });
    // A different key's signature on the same files is a different publisher.
    const other = signTeamBundle(bundle, generateBundleKeyPair().privateKeyPem);
    expect(verifyTeamBundle(other)).toMatchObject({ status: "valid", trusted: false });
    expect((verifyTeamBundle(other) as { keyId: string }).keyId).not.toBe(id);
  });

  it("imports Department charters as candidates nobody staffs, and leaves legacy agents alone", () => {
    const { bundle } = exportTeamBundle(src, "api-org");
    const res = importTeamBundle(bundle, dst);
    expect(res.candidates).toEqual([".knoxcoder/org/roles/api-reviewer.md"]);
    expect(res.written).toContain("skills/api-sop/SKILL.md");
    expect(read(".knoxcoder/org/roles/api-reviewer.md")).toBe(REVIEWER.replace("outputSchema: review\n", "outputSchema: review\nstatus: candidate\n"));
    expect(read(".knoxcoder/agents/helper.md")).not.toContain("status:");
    // Even a bundle that says "active" lands as a candidate.
    expect(markCharterCandidate(REVIEWER.replace("tier: top", "tier: top\nstatus: active"))).toContain("status: candidate");
    expect(markCharterCandidate("no frontmatter")).toBe("no frontmatter");

    const { built } = chartAt(dst);
    expect(built.ok).toBe(true);
    if (!built.ok) {
      return;
    }
    // The org runs; the imported lead is dropped until promoted, and no stage can pick it.
    expect(built.chart.teams[0].lead).toBeUndefined();
    expect(built.warnings.map((w) => w.message).join("\n")).toMatch(/candidate charter "api-reviewer"/);
    expect(seatsWithRole(built.chart, "tech-lead").map((s) => s.seat.id)).toEqual(["tech-lead"]);
  });

  it("promotes an imported charter only with bench evidence and the CEO's approval", async () => {
    importTeamBundle(exportTeamBundle(src, "api-org").bundle, dst);
    const { built, charters } = chartAt(dst);
    if (!built.ok) {
      throw new Error("chart");
    }
    const store = await openOrgStore({ workspaceDir: dst, globalDir: tmp, now: () => 1 });
    try {
      const ownership = OwnershipMap.fromChart(built.chart);
      const ctx = { store, chart: built.chart, ownership, env: workflowEnvFor(built.chart, ownership), now: () => 2 };
      const orgFile = path.join(dst, ".knoxcoder/org/org.yaml");
      const roleFile = (n: string) => path.join(dst, ".knoxcoder/org/roles", `${n}.md`);
      registerOrgChange({
        read: async () => fs.readFileSync(orgFile, "utf8"),
        write: async (t) => (fs.writeFileSync(orgFile, t), orgFile),
        charters: async () => chartAt(dst).charters,
        readCharter: async (n) => fs.readFileSync(roleFile(n), "utf8"),
        writeCharter: async (n, t) => (fs.writeFileSync(roleFile(n), t), roleFile(n)),
      });
      // The bench with the import staffed as the lead (feature epic), against the baseline.
      const spec = BENCH_EPICS.find((s) => s.id === "feature")!;
      const base = await runBenchEpic(spec);
      const baseline = benchTotals([base.metrics]);
      await base.cleanup();
      const text = read(".knoxcoder/org/roles/api-reviewer.md");
      const withIt = await runBenchEpic(spec, { hire: { charterText: text, cls: { id: "api", label: "public API", globs: ["src/**"] } } });
      expect((await withIt.store.list("review")).rows.map((r) => r.reviewer)).toEqual(["api-reviewer"]);
      const bench = { withHire: benchTotals([withIt.metrics]), baseline };
      await withIt.cleanup();

      const promo = await fileCandidatePromotion({ store, chart: built.chart, now: () => 3 }, { charterName: "api-reviewer", charterText: text, orgYaml: fs.readFileSync(orgFile, "utf8"), bench });
      expect(promo.refused).toBeUndefined();
      expect(read(".knoxcoder/org/roles/api-reviewer.md")).toContain("status: candidate");
      const r = await applyCeoAction(ctx, { action: "answerDecision", id: promo.decision!.id, optionId: "approve" });
      expect(r.error).toBeUndefined();
      expect(read(".knoxcoder/org/roles/api-reviewer.md")).toContain("status: active");
      const after = chartAt(dst).built;
      expect(after.ok && after.chart.teams[0].lead).toBe("api-reviewer");
      expect(charters.charters.get("api-reviewer")?.candidate).toBe(true);
    } finally {
      await store.close();
    }
  }, 60_000);
});

describe("recipes as SOPs (ORG-144)", () => {
  const recipe = (id: string, title: string, stats: Recipe["stats"], status: Recipe["status"] = "verified"): Recipe => ({
    id: id.repeat(64).slice(0, 64),
    projectId: "p",
    scope: "project",
    status,
    title,
    intentText: `${title} the usual way`,
    intentFingerprint: title.toLowerCase(),
    slots: [],
    preconditions: [],
    steps: [
      { kind: "write_file", path: "src/migrations/next.sql", blobHash: "h1" },
      { kind: "command", command: "npm run migrate" },
    ],
    sourceCheckpointIds: [],
    oracle: { kind: "test", command: "npm test", passedAt: "2026-01-01T00:00:00.000Z" },
    stats,
    captureCount: 1,
    createdAt: "",
    updatedAt: "",
  });
  const ok = { replays: 4, ok: 4, reverted: 0, failedVerify: 0 };

  it("exports only skill-eligible recipes, as step lists, and a checkout skill of the same name wins", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "knox-sop-"));
    try {
      fs.mkdirSync(path.join(dir, "skills/add-a-route"), { recursive: true });
      fs.writeFileSync(path.join(dir, "skills/add-a-route/SKILL.md"), "---\nname: add-a-route\ndescription: hand written\n---\nmine\n");
      const recipes = [
        recipe("a", "Add a migration", ok),
        recipe("b", "Add a route", ok),
        recipe("c", "Flaky thing", { ...ok, reverted: 1 }),
        recipe("d", "Fresh thing", { replays: 1, ok: 1, reverted: 0, failedVerify: 0 }),
        recipe("e", "Candidate thing", ok, "candidate"),
      ];
      const { bundle } = exportTeamBundle(dir, "t", { recipes });
      const skills = bundle.files.filter((f) => f.path.startsWith("skills/"));
      expect(skills.map((f) => f.path).sort()).toEqual(["skills/add-a-migration/SKILL.md", "skills/add-a-route/SKILL.md"]);
      expect(skills.find((f) => f.path === "skills/add-a-route/SKILL.md")!.content).toContain("hand written");
      const sop = skills.find((f) => f.path === "skills/add-a-migration/SKILL.md")!.content;
      expect(sop).toContain("Run `npm run migrate`");
      expect(sop).toContain("`src/migrations/next.sql`");
      expect(sop).not.toContain("h1");
      // Without recipes the export is unchanged.
      expect(exportTeamBundle(dir, "t").bundle.files.some((f) => f.path.includes("migration"))).toBe(false);

      // A signed bundle with an SOP imports as a plain skill file and still verifies.
      const keys = generateBundleKeyPair();
      const signed = signTeamBundle(bundle, keys.privateKeyPem);
      expect(verifyTeamBundle(parseTeamBundle(JSON.stringify(signed)) as typeof signed).status).toBe("valid");
      const dst = fs.mkdtempSync(path.join(os.tmpdir(), "knox-sop-dst-"));
      try {
        importTeamBundle(signed, dst);
        expect(fs.readFileSync(path.join(dst, "skills/add-a-migration/SKILL.md"), "utf8")).toBe(sop);
      } finally {
        fs.rmSync(dst, { recursive: true, force: true });
      }
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
