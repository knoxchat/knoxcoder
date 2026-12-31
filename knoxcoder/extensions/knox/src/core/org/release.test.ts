import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { applyCeoAction } from "./board";
import { resetDecisionEffects } from "./decisionEffects";
import { workflowEnvFor, type Department } from "./department";
import { buildOrgChart } from "./orgChart";
import { OwnershipMap } from "./ownership";
import { loadBuiltinCharters } from "./roles/charter";
import {
  apiChanges,
  changelogEntry,
  changelogWith,
  nextVersion,
  proposeBump,
  readWorkspaceVersion,
  registerReleaseTag,
  runReleaseRitual,
  unreleasedTickets,
  type GitRunner,
} from "./rituals/release";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import type { Ticket } from "./types";

const ticket = (n: number, type: Ticket["type"], state: Ticket["state"] = "done", title = `Ticket ${n}`): Ticket => ({
  schemaVersion: 1,
  id: `KX-${n}`,
  type,
  title,
  description: "d",
  acceptance: [],
  scope: ["src/**"],
  priority: "P2",
  risk: "L1",
  state,
  reporter: "product-manager",
  deps: [],
  createdAt: n,
  updatedAt: n,
});
const patch = (file: string, added: string[], removed: string[] = []) =>
  [`diff --git a/${file} b/${file}`, `--- a/${file}`, `+++ b/${file}`, "@@ -1 +1 @@", ...removed.map((l) => `-${l}`), ...added.map((l) => `+${l}`), ""].join("\n");

describe("release rules (ORG-110)", () => {
  it("finds exported API changes lexically, ignoring tests and moves", () => {
    expect(apiChanges(patch("src/a.ts", ["export function b() {}", "export const C = 1;"], ["export function a() {}"]))).toEqual({ removed: ["a"], added: ["C", "b"] });
    expect(apiChanges(patch("src/a.ts", ["export async function a(x: number) {}"], ["export function a() {}"]))).toEqual({ removed: [], added: ["a"] });
    expect(apiChanges(patch("src/lib.rs", ["pub fn new() -> Self {}"], ["pub(crate) struct Old;"]))).toEqual({ removed: ["Old"], added: ["new"] });
    expect(apiChanges(patch("test/a.test.ts", [], ["export function helper() {}"]))).toEqual({ removed: [], added: [] });
  });

  it("proposes a bump and the next version (0.x keeps breaking changes in the minor)", () => {
    expect(proposeBump([{ ticket: ticket(1, "bug") }]).bump).toBe("patch");
    expect(proposeBump([{ ticket: ticket(1, "bug") }, { ticket: ticket(2, "feature") }]).bump).toBe("minor");
    expect(proposeBump([{ ticket: ticket(1, "chore"), patch: patch("src/a.ts", [], ["export type A = 1;"]) }])).toEqual({ bump: "major", reasons: ["KX-1 removes exported A"] });
    expect(nextVersion("1.2.3", "major")).toBe("2.0.0");
    expect(nextVersion("v1.2.3", "minor")).toBe("1.3.0");
    expect(nextVersion("1.2.3-beta.1", "patch")).toBe("1.2.4");
    expect(nextVersion("0.4.1", "major")).toBe("0.5.0");
    expect(nextVersion("next", "patch")).toBeUndefined();
  });

  it("builds the changelog entry by code, grouped, and prepends it under the heading", () => {
    const entry = changelogEntry({
      version: "1.3.0",
      date: "2026-11-28",
      tickets: [ticket(2, "bug", "done", "Fix crash"), ticket(1, "feature", "done", "Add --verbose"), ticket(3, "chore")],
      adrs: [{ id: "RFC-1", adrNumber: 4, title: "Use YAML" } as never],
      summary: "Faster   and safer.",
      highlights: ["Verbose mode"],
    });
    expect(entry).toBe(
      "## 1.3.0 (2026-11-28)\n\nFaster and safer.\n\n- Verbose mode\n\n### Features\n\n- Add --verbose (KX-1)\n\n### Fixes\n\n- Fix crash (KX-2)\n\n### Other\n\n- Ticket 3 (KX-3)\n\n### Decisions\n\n- ADR 4: Use YAML (RFC-1)\n",
    );
    expect(changelogWith(undefined, "## 1.0.0\n")).toBe("# Changelog\n\n## 1.0.0\n");
    expect(changelogWith("# Changes\n\n## 0.9.0\n", "## 1.0.0\n")).toBe("# Changes\n\n## 1.0.0\n\n## 0.9.0\n");
  });

  it("reads the workspace version", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-ver-"));
    try {
      expect(readWorkspaceVersion(dir)).toBeUndefined();
      fs.writeFileSync(path.join(dir, "Cargo.toml"), '[package]\nname = "x"\nversion = "0.3.0"\n\n[dependencies]\nserde = { version = "1" }\n');
      expect(readWorkspaceVersion(dir)).toEqual({ version: "0.3.0", source: "Cargo.toml" });
      fs.writeFileSync(path.join(dir, "package.json"), '{"version":"2.1.0"}');
      expect(readWorkspaceVersion(dir)).toEqual({ version: "2.1.0", source: "package.json" });
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("release ritual and tag (ORG-110)", () => {
  let tmp: string;
  let store: OrgStore;
  let dep: Department;
  let clock = 1_000;
  const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
  if (!built.ok) {
    throw new Error("chart");
  }
  const chart = built.chart;
  const ownership = OwnershipMap.fromChart(chart);

  beforeEach(async () => {
    tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-rel-"));
    store = await openOrgStore({ workspaceDir: "/ws/rel", globalDir: tmp, now: () => ++clock });
    resetDecisionEffects();
    const sessions: string[] = [];
    dep = {
      store,
      chart,
      ownership,
      env: workflowEnvFor(chart, ownership),
      now: () => Date.UTC(2026, 10, 28),
      log: () => {},
      runSeat: (async (req: { seatId: string; output: string }) => {
        sessions.push(`${req.seatId}:${req.output}`);
        return { ok: true, output: { summary: "A small release.", highlights: ["Verbose flag"] } };
      }) as never,
    } as unknown as Department;
    await store.put("ticket", ticket(1, "feature", "done", "Add --verbose"), { actor: "product-manager" });
    await store.put("ticket", ticket(2, "bug", "landed", "Fix crash"), { actor: "release" });
    await store.put("ticket", ticket(3, "bug", "in_progress"), { actor: "engineer-1" });
  });
  afterEach(async () => {
    resetDecisionEffects();
    await store.close();
    fs.rmSync(tmp, { recursive: true, force: true });
  });

  it("proposes one release of what landed, and tags only on approve, locally", async () => {
    const r = await runReleaseRitual(dep, { workspaceDir: "/ws/rel", currentVersion: "1.2.3" });
    expect(r).toMatchObject({ version: "1.3.0", bump: "minor", decision: { from: "release", state: "open", effect: { kind: "release.tag", ref: "v1.3.0", data: { tickets: "KX-1,KX-2" } } } });
    expect(r.changelog).toContain("A small release.");
    expect(r.changelog).toContain("- Fix crash (KX-2)");
    expect(r.changelog).not.toContain("KX-3");
    expect(await runReleaseRitual(dep, { workspaceDir: "/ws/rel", currentVersion: "1.2.3" })).toEqual({ skipped: "a release proposal is already waiting for the CEO" });

    // A real repo for the handler.
    const repo = path.join(tmp, "repo");
    fs.mkdirSync(repo);
    const g = (...args: string[]) => execFileSync("git", args, { cwd: repo, encoding: "utf8" });
    g("init", "-q");
    g("config", "user.email", "t@example.com");
    g("config", "user.name", "t");
    fs.writeFileSync(path.join(repo, "a.txt"), "a\n");
    fs.writeFileSync(path.join(repo, "staged.txt"), "s\n");
    g("add", "a.txt");
    g("commit", "-q", "-m", "init");
    g("add", "staged.txt"); // the user's own staged work must not be committed with the release
    const calls: string[][] = [];
    const git: GitRunner = async (args, cwd) => {
      calls.push(args);
      try {
        return { ok: true, stdout: execFileSync("git", args, { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }), stderr: "" };
      } catch (error) {
        return { ok: false, stdout: "", stderr: String((error as { stderr?: unknown }).stderr ?? error) };
      }
    };
    registerReleaseTag({ workspaceDir: async () => repo, git });
    const ctx = { store, chart, ownership, env: dep.env, now: () => ++clock };
    const answered = await applyCeoAction(ctx, { action: "answerDecision", id: r.decision!.id, optionId: "approve" } as never);
    expect(answered.error).toBeUndefined();
    expect(g("tag", "-l").trim()).toBe("v1.3.0");
    expect(fs.readFileSync(path.join(repo, "CHANGELOG.md"), "utf8")).toMatch(/^# Changelog\n\n## 1\.3\.0 \(2026-11-28\)/);
    expect(g("show", "--name-only", "--pretty=format:", "HEAD").trim()).toBe("CHANGELOG.md");
    expect(g("diff", "--cached", "--name-only").trim()).toBe("staged.txt");
    expect(calls.some((c) => c[0] === "push")).toBe(false);
    // Released tickets are not proposed again.
    expect(await unreleasedTickets(dep)).toEqual([]);
  });

  it("refuses to tag over an existing tag or uncommitted CHANGELOG edits", async () => {
    const r = await runReleaseRitual(dep, { workspaceDir: "/ws/rel", currentVersion: "1.2.3" });
    const outcomes: string[] = [];
    registerReleaseTag({
      workspaceDir: async () => "/repo",
      git: async (args) => (args[0] === "rev-parse" ? { ok: true, stdout: "abc\n", stderr: "" } : { ok: true, stdout: "", stderr: "" }),
    });
    const ctx = { store, chart, ownership, env: dep.env, now: () => ++clock };
    const res = await applyCeoAction(ctx, { action: "answerDecision", id: r.decision!.id, optionId: "approve" } as never);
    outcomes.push(res.error ?? "");
    expect(outcomes[0]).toMatch(/tag v1\.3\.0 already exists/);
  });
});
