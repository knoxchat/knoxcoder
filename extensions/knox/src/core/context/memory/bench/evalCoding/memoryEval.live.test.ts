/**
 * End-to-end coding-memory eval, live (docs/mem-impl.md, NEW-23).
 *
 * Skipped unless a model is named. It costs model calls: tasks × 2 arms ×
 * trials (32 at the defaults).
 *
 *   KNOX_EVAL_PROVIDER=anthropic KNOX_EVAL_MODEL=<model id> KNOX_EVAL_API_KEY=<key> \
 *     npx vitest run context/memory/bench/evalCoding/memoryEval.live.test.ts
 *
 *   KNOX_EVAL_TRIALS        answers per task and arm (default 1)
 *   KNOX_EVAL_CONSOLIDATE   0 skips the consolidation step (expansion terms) before the questions
 *   KNOX_EVAL_OUT      folder for report.md and report.json (default: the OS temp folder)
 *
 * Nothing is asserted about the model's score: the run is a measurement.
 */
import fs from "fs";
import os from "os";
import path from "path";

import { describe, expect, it } from "vitest";

import { modelFromEnv, reportMarkdown, runMemoryEval } from "./runEval.js";

const named = Boolean(process.env.KNOX_EVAL_PROVIDER?.trim() && process.env.KNOX_EVAL_MODEL?.trim());

describe.skipIf(!named)("coding-memory eval, live", () => {
  it("answers every task with and without memory and writes the report", async () => {
    const live = await modelFromEnv();
    expect(live).not.toBeNull();
    const report = await runMemoryEval({
      model: live!.model,
      background: process.env.KNOX_EVAL_CONSOLIDATE === "0" ? undefined : live!.background,
      modelName: live!.name,
      trials: Number(process.env.KNOX_EVAL_TRIALS) || 1,
    });
    const out = process.env.KNOX_EVAL_OUT?.trim() || fs.mkdtempSync(path.join(os.tmpdir(), "knox-memory-eval-report-"));
    fs.mkdirSync(out, { recursive: true });
    fs.writeFileSync(path.join(out, "report.md"), reportMarkdown(report));
    fs.writeFileSync(path.join(out, "report.json"), JSON.stringify(report, null, 2));
    // eslint-disable-next-line no-console
    console.log(`${reportMarkdown(report)}\nReport written to ${out}`);
    expect(report.calls).toBeGreaterThan(0);
  }, 30 * 60 * 1000);
});
