import { describe, expect, it } from "vitest";

import { createOrgRedBuildFilter, orgRedBuildRequest } from "./orgRedBuild";
import type { TerminalCommandRecord } from "./TerminalMonitor";

const rec = (over: Partial<TerminalCommandRecord> = {}): TerminalCommandRecord => ({
  command: "npm run build",
  output: "src/a.ts(1,1): error TS2304",
  exitCode: 2,
  timestamp: 0,
  errors: [{ pattern: "tsc", matchedText: "error TS2304", category: "build", severity: "error", suggestedAction: "fix" }],
  source: "terminal",
  ...over,
});

describe("org red build filter (ORG-111)", () => {
  it("reports only the user's failed build or test commands", () => {
    expect(orgRedBuildRequest(rec())).toEqual({ command: "npm run build", output: "src/a.ts(1,1): error TS2304", exitCode: 2, category: "build" });
    expect(orgRedBuildRequest(rec({ source: "agent" }))).toBeUndefined();
    expect(orgRedBuildRequest(rec({ source: undefined }))).toBeUndefined();
    expect(orgRedBuildRequest(rec({ exitCode: 0 }))).toBeUndefined();
    expect(orgRedBuildRequest(rec({ exitCode: null }))).toBeUndefined();
    expect(orgRedBuildRequest(rec({ errors: [{ ...rec().errors[0], category: "runtime" }] }))).toBeUndefined();
  });

  it("drops repeats of a command inside the window", () => {
    let t = 0;
    const filter = createOrgRedBuildFilter(() => t, 60_000);
    expect(filter(rec())).toBeDefined();
    t = 30_000;
    expect(filter(rec())).toBeUndefined();
    expect(filter(rec({ command: "npm test" }))).toBeDefined();
    t = 61_000;
    expect(filter(rec())).toBeDefined();
  });
});
