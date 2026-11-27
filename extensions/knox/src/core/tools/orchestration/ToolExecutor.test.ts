import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

const here = dirname(fileURLToPath(import.meta.url));

describe("orchestration leftovers", () => {
  it("routes ToolExecutor through callTool middleware, not callToolRaw", () => {
    const src = readFileSync(join(here, "ToolExecutor.ts"), "utf8");
    expect(src).toContain('from "../callTool.js"');
    expect(src).not.toContain("callToolRaw");
    expect(src).toMatch(/await callTool\(\s*tool,/);
  });

  it("decrements chain retries before i-- so onFailure retry cannot loop forever", () => {
    const src = readFileSync(
      join(here, "IntelligentChainOrchestrator.ts"),
      "utf8",
    );
    expect(src).toContain("retriesLeft");
    expect(src).toMatch(/retriesLeft\.set\(step\.id,\s*left - 1\)/);
  });
});
