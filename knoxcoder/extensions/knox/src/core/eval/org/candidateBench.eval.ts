/**
 * ORG-142 / ORG-144: bench a candidate charter, then file its promotion.
 * Manual, like `test:live`. From `extensions/knox`:
 *
 *   KNOX_ORG_WORKSPACE=/path/to/repo KNOX_ORG_CANDIDATE=kconfig-specialist npm run bench:candidate
 *
 * Reads `<repo>/.knoxcoder/org/roles/<name>.md` (must be `status: candidate`),
 * runs the scripted bench (`benchEpics.ts`) without it and with it staffed as
 * the lead of a team owning its paths (the failure class's globs for a hire,
 * the charter's `file:` memory scopes otherwise, or KNOX_ORG_CANDIDATE_GLOBS),
 * and, when `hireBenchPasses` holds, files the promotion in the repo's org
 * store. The CEO approves it in the Department inbox; nothing is staffed before.
 */

import fs from "node:fs";
import path from "node:path";

import { describe, expect, it } from "vitest";
import * as YAML from "yaml";

import { benchTotals, type EpicMetrics } from "../../org/benchMetrics";
import { FAILURE_CLASSES, fileCandidatePromotion, fileHirePromotion, hireBenchPasses, type FailureClass } from "../../org/hiring";
import { buildOrgChart, withPresetCharters, WORKSPACE_ORG_YAML, type OrgPreset } from "../../org/orgChart";
import { loadBuiltinCharters, parseCharter, WORKSPACE_ORG_ROLES_DIR } from "../../org/roles/charter";
import { openOrgStore } from "../../org/store/orgStore";
import { runBenchEpic } from "./bench";
import { BENCH_EPICS } from "./benchEpics";

const workspace = process.env.KNOX_ORG_WORKSPACE;
const name = process.env.KNOX_ORG_CANDIDATE;

describe.skipIf(!workspace || !name)("candidate bench", () => {
  it(`benches ${name} and files its promotion`, async () => {
    const ws = path.resolve(workspace!);
    const text = fs.readFileSync(path.join(ws, WORKSPACE_ORG_ROLES_DIR, `${name}.md`), "utf8");
    const parsed = parseCharter(text, `${name}.md`, "workspace");
    if (!parsed.ok || !parsed.charter.candidate) {
      throw new Error(`${name} is not a candidate charter${parsed.ok ? "" : `: ${parsed.error}`}`);
    }
    const hired = FAILURE_CLASSES.find((c) => `${c.id}-specialist` === name);
    const globs = (process.env.KNOX_ORG_CANDIDATE_GLOBS ?? "").split(",").map((g) => g.trim()).filter(Boolean);
    const scoped = parsed.charter.memoryScope.filter((m) => m.startsWith("file:")).map((m) => m.slice(5));
    const cls: FailureClass = hired ?? { id: name!.replace(/[^a-z0-9-]/gi, "-").slice(0, 40), label: name!, globs: globs.length ? globs : scoped.length ? scoped : ["**"] };

    const baseline: EpicMetrics[] = [];
    const withHire: EpicMetrics[] = [];
    for (const spec of BENCH_EPICS) {
      const b = await runBenchEpic(spec);
      baseline.push(b.metrics);
      await b.cleanup();
      const h = await runBenchEpic(spec, { hire: { charterText: text, cls } });
      withHire.push(h.metrics);
      await h.cleanup();
    }
    const bench = { withHire: benchTotals(withHire), baseline: benchTotals(baseline) };
    const gate = hireBenchPasses(bench.withHire, bench.baseline);
    const out = path.join(__dirname, "..", "results", `org-candidate-${name}.json`);
    fs.mkdirSync(path.dirname(out), { recursive: true });
    fs.writeFileSync(out, JSON.stringify({ name, cls, bench, gate }, null, 2));
    expect(gate.reasons).toEqual([]);

    // File the promotion in the workspace's own org store.
    const yamlFile = path.join(ws, WORKSPACE_ORG_YAML);
    const orgYaml = fs.existsSync(yamlFile) ? fs.readFileSync(yamlFile, "utf8") : undefined;
    const value = orgYaml === undefined ? undefined : (YAML.parse(orgYaml) as { preset?: string } | undefined);
    const preset = (value?.preset && value.preset !== "auto" ? value.preset : "standard") as OrgPreset;
    const charters = withPresetCharters(loadBuiltinCharters(), preset);
    const roles = path.join(ws, WORKSPACE_ORG_ROLES_DIR);
    for (const f of fs.readdirSync(roles).filter((x) => x.endsWith(".md"))) {
      const c = parseCharter(fs.readFileSync(path.join(roles, f), "utf8"), path.join(roles, f), "workspace");
      if (c.ok) {
        charters.charters.set(c.charter.name, c.charter);
      }
    }
    const built = buildOrgChart(value, charters, { preset });
    if (!built.ok) {
      throw new Error(built.errors.map((e) => e.message).join("; "));
    }
    const store = await openOrgStore({ workspaceDir: ws });
    try {
      const dep = { store, chart: built.chart, now: () => Date.now() };
      const promo = hired
        ? await fileHirePromotion(dep, { charterName: name!, charterText: text, cls, orgYaml, bench })
        : await fileCandidatePromotion(dep, { charterName: name!, charterText: text, orgYaml, bench });
      expect(promo.refused).toBeUndefined();
      fs.writeFileSync(out, JSON.stringify({ name, cls, bench, gate, decision: promo.decision?.id }, null, 2));
    } finally {
      await store.close();
    }
  }, 30 * 60_000);
});
