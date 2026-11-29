import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { DEFAULT_RISKY_PATHS, buildOrgChart, type OrgChart } from "./orgChart";
import type { SeatOutputName, SeatOutput } from "./outputs";
import { OwnershipMap } from "./ownership";
import { createCommandVerifier, detectVerifyCommand } from "./ports";
import { assessRisk, maxRisk } from "./risk";
import { loadBuiltinCharters } from "./roles/charter";
import { classifyIntake, pathsInText, runIntake } from "./rituals/intake";
import { planStepsSection, runPlanning, sanitizeDeps } from "./rituals/planning";
import type { SeatSessionResult } from "./seat";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import { workflowEnvFor, type Department, type SeatRunRequest } from "./department";
import type { Epic } from "./types";

const RISKY = DEFAULT_RISKY_PATHS;

describe("risk rules (ORG-024)", () => {
  const level = (text: string, paths?: string[]) => assessRisk({ text, paths, riskyPaths: RISKY }).level;

  it("classifies by rule", () => {
    expect(level("Fix the typo in the README")).toBe("L0");
    expect(level("rename this variable")).toBe("L0");
    expect(level("Fix the crash when the config file is empty")).toBe("L1");
    expect(level("Add a --verbose CLI flag with a test.")).toBe("L1");
    expect(level("Implement a plugin system across the editor")).toBe("L2");
    expect(level("Add OAuth login")).toBe("L3");
    expect(level("bump lodash to 4.17.21")).toBe("L3");
    expect(level("Fix the flaky check in CI")).toBe("L3");
    expect(level("tidy", ["src/auth/session.ts"])).toBe("L3");
    expect(level("tidy", [".github/workflows/ci.yml"])).toBe("L3");
    expect(level("x", ["src/a.ts", "lib/b.ts"])).toBe("L2");
    expect(level("x", ["src/a.ts", "test/a.test.ts"])).toBe("L1");
    expect(level("", ["docs/guide.md"])).toBe("L0");
  });

  it("treats a scope glob over a risky dir as risky", () => {
    expect(level("refactor helpers", ["src/auth/**"])).toBe("L3");
  });

  it("raises on evidence, never on wording alone going down", () => {
    expect(assessRisk({ text: "fix typo", diff: { files: 12, added: 10, removed: 0 }, riskyPaths: RISKY }).level).toBe("L2");
    expect(assessRisk({ text: "fix typo", secretHits: 1, riskyPaths: RISKY })).toMatchObject({ level: "L3", securityRequired: true });
    expect(maxRisk("L1", "L0", undefined, "L2")).toBe("L2");
  });

  it("does not call a long request trivial", () => {
    expect(level(`fix typo ${"and more context ".repeat(20)}`)).toBe("L1");
  });
});

describe("intake classification", () => {
  const chart = { riskyPaths: [...RISKY] };

  it("finds paths in text", () => {
    expect(pathsInText("look at src/cli/main.ts and `docs/` please, not /etc/passwd or ../x")).toEqual([
      "src/cli/main.ts",
      "docs/",
    ]);
  });

  it("lets a hint raise, never lower, and fails open", async () => {
    expect((await classifyIntake("Fix the crash on empty input", chart, { difficulty: "hard" })).level).toBe("L2");
    expect((await classifyIntake("Add OAuth login", chart, { difficulty: "easy" })).level).toBe("L3");
    expect((await classifyIntake("Fix the typo", chart, { difficulty: "easy" })).level).toBe("L0");
    const throwing = () => {
      throw new Error("jev down");
    };
    expect((await classifyIntake("Fix the crash on empty input", chart, throwing)).level).toBe("L1");
    const slow = () => new Promise<undefined>((r) => setTimeout(() => r({ difficulty: "hard" } as never), 1_000));
    expect((await classifyIntake("Fix the crash on empty input", chart, slow, 20)).level).toBe("L1");
  });
});

// ---------------------------------------------------------------------------
// Rituals with a fake seat runner

type Reply = { [N in SeatOutputName]?: SeatOutput<N> } | "fail";

let tmp: string;
let store: OrgStore;
let chart: OrgChart;

beforeEach(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-rituals-"));
  store = await openOrgStore({ workspaceDir: "/ws/r", globalDir: tmp });
  const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
  if (!built.ok) {
    throw new Error("chart");
  }
  chart = built.chart;
});

afterEach(async () => {
  await store.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

function department(replies: Record<string, Reply[]>, calls: SeatRunRequest<SeatOutputName>[] = []): Department {
  const ownership = OwnershipMap.fromChart(chart);
  let clock = 10;
  const queue = new Map(Object.entries(replies).map(([k, v]) => [k, [...v]]));
  return {
    store,
    chart,
    ownership,
    env: workflowEnvFor(chart, ownership),
    worktrees: undefined as never,
    verifier: undefined as never,
    lander: undefined as never,
    now: () => ++clock,
    log: () => {},
    runSeat: (async (req: SeatRunRequest<SeatOutputName>) => {
      calls.push(req);
      const next = queue.get(req.seatId)?.shift();
      const base = { seat: req.seatId, stoppedReason: "completed", steps: 1, repaired: false, usage: { tokensIn: 0, tokensOut: 0, wallMs: 0, model: "x" }, reply: "" };
      if (!next || next === "fail" || !(req.output in next)) {
        return { ...base, ok: false, error: "scripted failure" };
      }
      return { ...base, ok: true, output: (next as Record<string, unknown>)[req.output] };
    }) as unknown as Department["runSeat"],
  };
}

describe("intake ritual", () => {
  it("L0 makes no model call and no write", async () => {
    const calls: SeatRunRequest<SeatOutputName>[] = [];
    const r = await runIntake(department({}, calls), { message: "fix the typo in docs/guide.md" });
    expect(r.kind).toBe("fast_path");
    expect(calls).toEqual([]);
    expect(await store.events()).toEqual([]);
  });

  it("opens an epic quoting the CEO, with a fallback title", async () => {
    const r = await runIntake(department({ "head-of-engineering": ["fail"] }), {
      message: "Make startup faster\nIt takes 9 seconds now.",
    });
    expect(r.kind).toBe("epic");
    if (r.kind === "epic") {
      expect(r.named).toBe(false);
      expect(r.epic).toMatchObject({ title: "Make startup faster", intent: "Make startup faster\nIt takes 9 seconds now.", state: "open" });
      expect((await store.history("epic", r.epic.id))[0].actor).toBe("head-of-engineering");
    }
  });
});

describe("planning ritual (ORG-025)", () => {
  const epic = async (): Promise<Epic> =>
    store.put(
      "epic",
      { schemaVersion: 1, id: "EP-1", title: "e", intent: "do it", state: "open", createdAt: 1, updatedAt: 1 },
      { actor: "head-of-engineering" },
    );

  it("files tickets, staffs them, drops forward deps, and gates ready", async () => {
    const dep = department({
      "product-manager": [
        {
          plan: {
            tickets: [
              { title: "A", type: "feature", description: "", acceptance: ["a works"], scope: ["src/a.ts"], deps: [1] },
              { title: "B", type: "feature", description: "", acceptance: ["b works"], scope: ["src/b.ts"], deps: [0, 0, 7] },
              { title: "C auth", type: "feature", description: "", acceptance: ["c"], scope: ["src/auth/c.ts"], deps: [] },
              { title: "D", type: "chore", description: "", acceptance: ["d"], scope: ["src/d.ts"], deps: [] },
            ],
          },
        },
      ],
      "engineering-manager": [
        {
          staffing: {
            tickets: [
              { index: 0, estimate: 2, assignee: "engineer-2" },
              { index: 1, estimate: 3, assignee: "tech-lead" },
              { index: 2, estimate: 5 },
            ],
          },
        },
      ],
    });
    const r = await runPlanning(dep, { epic: await epic(), risk: "L1" });
    expect(r.ok).toBe(true);
    const [a, b, c, d] = r.tickets;
    expect(a).toMatchObject({ state: "ready", assignee: "engineer-2", deps: [], estimate: 2 });
    // tech-lead is not an engineer seat: replaced by the least-loaded engineer.
    expect(b).toMatchObject({ state: "ready", deps: ["KX-1"], estimate: 3 });
    expect(b.assignee).toBe("engineer-1");
    expect(c).toMatchObject({ risk: "L3", state: "needs_design" });
    // No estimate from PM or EM: stays triaged, and says why.
    expect(d.state).toBe("triaged");
    expect(r.notReady).toEqual([{ id: "KX-4", reason: expect.stringContaining("needs an estimate") }]);
    expect(a.acceptance).toEqual([{ id: "ac-1", text: "a works", met: false }]);
    expect((await store.history("ticket", "KX-1"))[0].actor).toBe("product-manager");
  });

  it("fails closed when the plan never validates", async () => {
    const r = await runPlanning(department({ "product-manager": ["fail"] }), { epic: await epic(), risk: "L1" });
    expect(r).toMatchObject({ ok: false, tickets: [] });
    expect((await store.list("ticket")).rows).toEqual([]);
  });

  it("imports open chat plan steps as a PM section", () => {
    expect(
      planStepsSection({
        title: "Ship it",
        updatedAt: 1,
        steps: [
          { id: "1", title: "Write parser", status: "done" },
          { id: "2", title: "Add flag", status: "pending" },
        ],
      }),
    ).toEqual({ title: "Task plan from the chat: Ship it", body: "1. Add flag" });
    expect(sanitizeDeps([3, 0, 0, -1, 1.5, 1], 2)).toEqual([0, 1]);
  });
});

describe("command verifier", () => {
  it("detects the verify command", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-detect-"));
    try {
      expect(detectVerifyCommand(dir)).toBeUndefined();
      fs.writeFileSync(path.join(dir, "Cargo.toml"), "[package]\n");
      expect(detectVerifyCommand(dir)).toBe("cargo test --quiet");
      fs.writeFileSync(path.join(dir, "package.json"), '{"scripts":{"test":"vitest"}}');
      expect(detectVerifyCommand(dir)).toBe("npm test --silent");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("is unverified with no command, and refuses what the guard denies", async () => {
    const ide = {} as never;
    const none = await createCommandVerifier({ run: async () => ({ exitCode: 0, output: "" }) }).verify({
      root: "/nonexistent-knox-root",
      ide,
      purpose: "worktree",
    });
    expect(none.oracle).toBeUndefined();
    let ran = false;
    const refused = await createCommandVerifier({
      command: "rm -rf /",
      run: async () => {
        ran = true;
        return { exitCode: 0, output: "" };
      },
    }).verify({ root: "/tmp", ide, purpose: "worktree" });
    expect(ran).toBe(false);
    expect(refused.oracle).toBeUndefined();
    const red = await createCommandVerifier({ command: "npm test", run: async () => ({ exitCode: 1, output: "1 failing" }) }).verify({
      root: "/tmp",
      ide,
      purpose: "tests",
    });
    expect(red.oracle).toEqual({ kind: "test", passed: false, command: "npm test" });
  });
});
