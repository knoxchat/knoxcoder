/**
 * ORG-122: live Department bench. Manual, like `test:live`.
 *
 * Sign in with Knox OAuth (editor), then:
 *   cd extensions/knox && npm run test:live:org
 *
 * Every bench epic (`benchEpics.ts`) runs twice on the same model: once
 * through the Department (every seat a live call; the CEO only approves L3
 * RFCs from the inbox), once as today's single agent. Both are judged by
 * code over the final tree (`liveBench.ts`). Writes
 * `eval/results/org-live-<model>.json` and `.md`; paste the `.md` into
 * `docs/org/bench.md`. Skipped when not signed in.
 *
 * KNOX_LIVE_MODEL picks the model; KNOX_ORG_LIVE_EPICS=feature,bug narrows the set.
 */

import fs from "node:fs";
import path from "node:path";

import { describe, expect, it } from "vitest";

import { apiBase } from "../../auth/knoxOAuth";
import { resolveSession } from "../../cli/credentials";
import { calculateCost } from "../../llm/tokenTracking";
import { buildSystemPrompt } from "../../llm/systemPrompt";
import type { ToolExtras } from "../..";
import { LIVE_EVAL_CATALOG, runAgentEval } from "../harness";
import { createLiveLlm } from "../liveLlm";
import { noShell } from "../liveTasks";
import { runBenchEpic } from "./bench";
import { BENCH_EPICS } from "./benchEpics";
import { departmentSide, epicDone, liveBenchMarkdown, liveVerdict, type LiveEpicRow } from "./liveBench";

const apiKey = resolveSession()?.apiKey;
const model = process.env.KNOX_LIVE_MODEL || "openai/gpt-6-luna";
const only = new Set((process.env.KNOX_ORG_LIVE_EPICS ?? "").split(",").map((s) => s.trim()).filter(Boolean));

describe.skipIf(!apiKey)("ORG-122 live Department bench", () => {
  it(
    `Department vs single agent on ${model}`,
    async () => {
      const rows: LiveEpicRow[] = [];
      for (const spec of BENCH_EPICS.filter((s) => !only.size || only.has(s.id))) {
        const cost = (u: { promptTokens: number; completionTokens: number }) => calculateCost(model, u.promptTokens, u.completionTokens).totalCost ?? 0;

        // Department: every seat on the live model.
        const dept = createLiveLlm({ apiKey: apiKey!, model, baseUrl: `${apiBase()}/v1` });
        const started = Date.now();
        let department: LiveEpicRow["department"];
        try {
          const run = await runBenchEpic(spec, { llmFor: () => dept.llm as unknown as ToolExtras["llm"] });
          try {
            const side = departmentSide(spec, run.metrics, (p) => run.user.get(p), Date.now() - started);
            department = { ...side, tokens: dept.usage.promptTokens + dept.usage.completionTokens, costUsd: cost(dept.usage) };
          } finally {
            await run.cleanup();
          }
        } catch (error) {
          department = {
            done: false,
            tokens: dept.usage.promptTokens + dept.usage.completionTokens,
            costUsd: cost(dept.usage),
            wallMs: Date.now() - started,
            escaped: 0,
            seeded: 0,
            landed: 0,
            landedGreen: 0,
            sodViolations: 0,
            ceoInterrupts: 0,
            error: error instanceof Error ? error.message : String(error),
          };
        }

        // Single agent: today's loop, same model, same task text.
        const single = createLiveLlm({ apiKey: apiKey!, model, baseUrl: `${apiBase()}/v1` });
        const t0 = Date.now();
        const r = await runAgentEval({
          prompt: spec.message,
          workspace: spec.files,
          llm: single.llm,
          catalog: LIVE_EVAL_CATALOG,
          evaluateCommand: noShell,
          holdCompletionWhileOracleRed: true,
          maxSteps: 30,
          systemPrompt: buildSystemPrompt({ systems: false }),
        });
        const read = (p: string) => r.files[p];
        const markers = (spec.seeded?.(["single"]) ?? []).filter((b) => (read(b.file) ?? "").includes(b.marker)).length;
        rows.push({
          epic: spec.id,
          level: spec.expect.level,
          department,
          single: {
            done: epicDone(spec, read),
            tokens: single.usage.promptTokens + single.usage.completionTokens,
            costUsd: cost(single.usage),
            wallMs: Date.now() - t0,
            seeded: markers,
            escaped: markers,
          },
        });
      }
      const dir = path.join(__dirname, "..", "results");
      fs.mkdirSync(dir, { recursive: true });
      const base = path.join(dir, `org-live-${model.replace(/[^\w.-]/g, "_")}`);
      const verdict = liveVerdict(rows);
      fs.writeFileSync(`${base}.json`, JSON.stringify({ model, rows, verdict }, null, 2));
      fs.writeFileSync(`${base}.md`, liveBenchMarkdown(model, rows, new Date().toISOString().slice(0, 10)));
      expect(verdict.sodViolations).toBe(0);
    },
    120 * 60_000,
  );
});
