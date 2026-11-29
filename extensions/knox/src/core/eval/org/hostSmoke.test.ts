/**
 * ORG-161: the Department on its real host ports, with a scripted model.
 *
 * The other evals run in memory, so they cannot see a checkout without
 * dependencies, a git diff over the buffer cap, or a process that dies mid
 * run. Here a CEO sentence becomes landed, verified bytes in a real repo.
 */

import fs from "node:fs";
import path from "node:path";

import { afterEach, describe, expect, it } from "vitest";

import { resetPreflight } from "../../org/preflight";
import { continueEpic, runEpic } from "../../org/runEpic";
import type { OrgStore } from "../../org/store/orgStore";
import { orgWorktreesDir } from "../../org/worktrees";
import { editFileTool, readFileTool } from "../../tools/index";
import type { ScriptedTurn } from "../harness";
import { call, git, json, makeRepo, openHost, seatModel, type HostRepo } from "./hostFixtures";

const pmPlan = json({
  tickets: [{ title: "Add bye", type: "feature", description: "greet.js gains bye().", acceptance: ["bye() returns 'bye'"], scope: ["src/**", "test.js"] }],
});
const pmAccept = json({ criteria: [{ id: "ac-1", met: true, evidence: "ev-1" }] });
const engineer = [
  call(readFileTool.function.name, { filepath: "src/greet.js" }),
  call(editFileTool.function.name, { filepath: "src/greet.js", old_string: "exports.greet", new_string: "exports.bye = () => 'bye';\nexports.greet" }),
  call(readFileTool.function.name, { filepath: "test.js" }),
  call(editFileTool.function.name, { filepath: "test.js", old_string: "const { greet } = require('./src/greet');\nif (greet() !== 'hi')", new_string: "const { greet, bye } = require('./src/greet');\nif (greet() !== 'hi' || bye() !== 'bye')" }),
  json({ summary: "Added bye() and its test." }),
];

const scripts = (over: Partial<Record<string, ScriptedTurn[]>> = {}) =>
  ({
    "head-of-engineering": [json({ title: "Add bye" }), json({ summary: "Shipped bye().", risks: [], asks: [] })],
    "product-manager": [pmPlan, pmAccept],
    "engineering-manager": [json({ tickets: [{ index: 0, estimate: 1, assignee: "engineer-1" }] })],
    "engineer-1": engineer,
    "tech-lead": [json({ verdict: "approve", summary: "ok", findings: [] })],
    qa: [json({ verdict: "pass", summary: "covered" })],
    ...over,
  }) as Record<string, ScriptedTurn[]>;

const MESSAGE = "Add a bye function to src/greet.js with a test";

let repo: HostRepo;
let stores: OrgStore[] = [];
afterEach(async () => {
  await Promise.all(stores.map((s) => s.close().catch(() => undefined)));
  stores = [];
  resetPreflight();
  fs.rmSync(repo.tmp, { recursive: true, force: true });
});

async function host(...args: Parameters<typeof openHost>) {
  const h = await openHost(...args);
  stores.push(h.store);
  return h;
}

describe("the Department on real git, real commands, real files", () => {
  it("lands a change that needs an installed dependency and leaves the repo clean", async () => {
    repo = makeRepo();
    const { dep, store } = await host(repo, seatModel(scripts()));
    // An uncommitted edit of the user's must survive the land and be part of what was verified.
    repo.write("src/user.js", "// mine\n");
    const result = await runEpic(dep, { message: MESSAGE });
    if (result.kind !== "epic") {
      throw new Error("expected an epic");
    }
    const ticket = (await store.list("ticket")).rows[0];
    expect({ state: ticket.state, stopped: result.tickets[0]?.stopped }).toEqual({ state: "done", stopped: undefined });
    expect(repo.read("src/greet.js")).toContain("exports.bye");
    expect(repo.read("src/user.js")).toBe("// mine\n");
    const cr = (await store.list("changeRequest")).rows[0];
    expect(Object.keys(cr.diffstat).sort()).toEqual(["src/greet.js", "test.js"]);
    expect(cr.oracles.at(-1)).toMatchObject({ passed: true, command: "npm test --silent" });
    // Budget, dependencies, and leftovers.
    expect((await store.list("epic")).rows[0].budget).toEqual({ tokens: 2_000_000 });
    expect(repo.read("node_modules/dep/index.js")).toBe("exports.hello = 'hi';\n");
    expect(fs.readdirSync(orgWorktreesDir(repo.root, repo.globalDir))).toEqual([]);
    expect(git(repo.root, "branch", "--list", "knox/*").trim()).toBe("");
    expect(fs.readdirSync(path.dirname(store.info.path)).filter((f) => f.includes("journal"))).toEqual([]);
  }, 60_000);

  it("does not spend a model call on a workspace that cannot be verified, and asks about a red one", async () => {
    repo = makeRepo();
    const turns: string[] = [];
    const llm = seatModel(scripts(), (s) => turns.push(s));
    const missing = await host(repo, llm, { verifyCommand: "knox-no-such-command" });
    await expect(runEpic(missing.dep, { message: MESSAGE })).rejects.toThrow(/cannot verify this workspace/);
    repo.write("test.js", "process.exit(1);\n");
    const unattended = await host(repo, llm);
    await expect(runEpic(unattended.dep, { message: MESSAGE })).rejects.toThrow(/already fails in a fresh checkout/);
    expect(turns).toEqual([]);
    let asked = "";
    const attended = await host(repo, llm, {
      confirmRedBaseline: async (reason) => {
        asked = reason;
        return true;
      },
    });
    await attended.dep.preflight!();
    expect(asked).toContain("npm test --silent");
  }, 60_000);

  it("a killed run is picked up by a new process from the same worktree, commits included", async () => {
    repo = makeRepo();
    const controller = new AbortController();
    const first = await host(
      repo,
      // The reviewer's first turn is the kill.
      seatModel(scripts(), (seat) => seat === "tech-lead" && controller.abort()),
      { signal: controller.signal },
    );
    await runEpic(first.dep, { message: MESSAGE, signal: controller.signal });
    const stopped = (await first.store.list("ticket")).rows[0];
    expect(stopped.state).toBe("in_review");
    const worktree = path.join(orgWorktreesDir(repo.root, repo.globalDir), "kx-1");
    // The engineer may commit its work; the change is still taken against the baseline.
    git(worktree, "add", "-A");
    git(worktree, "commit", "-q", "-m", "wip");
    await first.store.close();

    const second = await host(repo, seatModel(scripts({ "product-manager": [pmAccept], "head-of-engineering": [json({ summary: "Done.", risks: [], asks: [] })] })));
    const r = await continueEpic(second.dep, stopped.epicId!);
    expect(r.tickets[0]).toMatchObject({ state: "done" });
    expect(repo.read("src/greet.js")).toContain("exports.bye");
  }, 60_000);

  it("Kill stops a verify that is running", async () => {
    repo = makeRepo();
    const controller = new AbortController();
    const { dep } = await host(repo, seatModel(scripts()), { signal: controller.signal, verifyCommand: "node -e \"setTimeout(() => {}, 60000)\"" });
    setTimeout(() => controller.abort(), 1_500);
    const t0 = Date.now();
    await expect(runEpic(dep, { message: MESSAGE, signal: controller.signal })).rejects.toThrow(/stopped/);
    expect(Date.now() - t0).toBeLessThan(15_000);
  }, 30_000);
});
