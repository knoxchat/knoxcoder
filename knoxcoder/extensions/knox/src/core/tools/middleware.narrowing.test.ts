import { describe, expect, it, vi } from "vitest";

import { executeToolWithMiddleware } from "./middleware";

const tool: any = {
  type: "function",
  displayTitle: "t",
  function: {
    name: "builtin_edit_file",
    parameters: { type: "object", required: ["filepath"], properties: { filepath: { type: "string" } } },
  },
};
const extras: any = { ide: { getWorkspaceDirs: async () => ["/ws"] } };
const opts = { retry: false as const, timeout: false as const, circuitBreaker: false as const, logging: false };

describe("middleware policyNarrowing (ORG-020 / ORG-009)", () => {
  it("a narrowing deny blocks the call before it runs", async () => {
    const run = vi.fn();
    await expect(
      executeToolWithMiddleware(run, tool, { filepath: "/ws/src/x.ts" }, extras, {
        ...opts,
        policyNarrowing: () => ({ action: "deny", reason: "outside ticket scope" }),
      }),
    ).rejects.toThrow(/outside ticket scope/);
    expect(run).not.toHaveBeenCalled();
  });

  it("a narrowing allow cannot override a session deny", async () => {
    const run = vi.fn();
    await expect(
      executeToolWithMiddleware(run, tool, { filepath: "/home/u/.ssh/id_rsa" }, extras, {
        ...opts,
        agentPolicy: { paths: [{ pattern: "/home/u/.ssh/**", action: "deny" }] },
        policyNarrowing: () => ({ action: "allow", reason: "trust me" }),
      }),
    ).rejects.toThrow();
    expect(run).not.toHaveBeenCalled();
  });

  it("no objection leaves the call alone", async () => {
    const run = vi.fn().mockResolvedValue([{ name: "n", description: "d", content: "ok" }]);
    const out = await executeToolWithMiddleware(run, tool, { filepath: "/ws/src/x.ts" }, extras, {
      ...opts,
      policyNarrowing: () => null,
    });
    expect(run).toHaveBeenCalledTimes(1);
    expect(out[0].content).toBe("ok");
  });
});
