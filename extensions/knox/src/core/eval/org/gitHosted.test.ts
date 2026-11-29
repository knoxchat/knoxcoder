/**
 * ORG-146: git-hosted mode against a real git remote (a bare repo) and a
 * fake `gh`. A reviewed change head becomes one push decision; approve
 * pushes only the change's patch on a branch from the remote base (the
 * user's uncommitted work stays local), opens the PR, and comments the
 * reviews. A new head asks again; a declined head never does; the setting
 * off, a protected path, a secret, or a moved head pushes nothing.
 */

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { applyCeoAction, type BoardContext } from "../../org/board";
import { resetDecisionEffects } from "../../org/decisionEffects";
import { workflowEnvFor } from "../../org/department";
import { mirroredPrUrl, proposePrMirrors, registerPrMirror, type CommandResult } from "../../org/gitHosted";
import { buildOrgChart } from "../../org/orgChart";
import { OwnershipMap } from "../../org/ownership";
import { loadBuiltinCharters } from "../../org/roles/charter";
import { openOrgStore, type OrgStore } from "../../org/store/orgStore";
import type { ChangeRequest } from "../../org/types";
import { diffHash } from "../../org/worktrees";

let tmp: string;
let ws: string;
let remote: string;
let store: OrgStore;
let ctx: BoardContext;
let enabled: boolean;
let ghCalls: string[][];
let clock = 1_800_000_000_000;

const git = (cwd: string, ...args: string[]) => execFileSync("git", args, { cwd, encoding: "utf8", env: { ...process.env, GIT_AUTHOR_NAME: "t", GIT_AUTHOR_EMAIL: "t@example.com", GIT_COMMITTER_NAME: "t", GIT_COMMITTER_EMAIL: "t@example.com" } }).trim();

async function changeRequest(id: string, n: number, patch: string, over: Partial<ChangeRequest> = {}): Promise<ChangeRequest> {
  const patchPath = path.join(tmp, `${id}-${n}.patch`);
  fs.writeFileSync(patchPath, patch);
  await store.put(
    "ticket",
    { schemaVersion: 1, id: "KX-1", type: "feature", title: "Greet loudly", description: "Say hello louder.", acceptance: [{ id: "ac-1", text: "HELLO", met: false }], scope: ["src/**"], priority: "P2", risk: "L1", state: "queued", reporter: "product-manager", deps: [], createdAt: 1, updatedAt: 1 },
    { actor: "product-manager" },
  ).catch(() => undefined);
  return store.put(
    "changeRequest",
    {
      schemaVersion: 1,
      id,
      ticketId: "KX-1",
      author: "engineer-1",
      branch: "knox/kx-1-greet-loudly",
      worktree: "/wt",
      baseCommit: git(ws, "rev-parse", "HEAD"),
      headDiffHash: diffHash(patch),
      diffstat: { "src/hello.txt": { added: 1, removed: 1 } },
      patchPath,
      oracles: [],
      state: "approved",
      createdAt: n,
      updatedAt: n,
      ...over,
    },
    { actor: "engineer-1" },
  );
}

const PATCH1 = `diff --git a/src/hello.txt b/src/hello.txt
--- a/src/hello.txt
+++ b/src/hello.txt
@@ -1 +1 @@
-hello
+HELLO
`;
const PATCH2 = PATCH1.replace("+HELLO", "+HELLO!");

beforeEach(async () => {
  resetDecisionEffects();
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-gh-"));
  remote = path.join(tmp, "remote.git");
  ws = path.join(tmp, "ws");
  git(tmp, "init", "-q", "--bare", "-b", "main", remote);
  git(tmp, "clone", "-q", remote, ws);
  fs.mkdirSync(path.join(ws, "src"));
  fs.writeFileSync(path.join(ws, "src/hello.txt"), "hello\n");
  git(ws, "checkout", "-q", "-b", "main");
  git(ws, "add", ".");
  git(ws, "commit", "-q", "-m", "init");
  git(ws, "push", "-q", "origin", "main");
  git(ws, "remote", "set-head", "origin", "main");
  // The user's uncommitted work, which must never be pushed.
  fs.writeFileSync(path.join(ws, "src/local-only.txt"), "my notes\n");
  store = await openOrgStore({ workspaceDir: ws, globalDir: tmp, now: () => ++clock });
  const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
  if (!built.ok) throw new Error("chart");
  const ownership = OwnershipMap.fromChart(built.chart);
  ctx = { store, chart: built.chart, ownership, env: workflowEnvFor(built.chart, ownership), now: () => ++clock };
  enabled = true;
  ghCalls = [];
  registerPrMirror({
    enabled: async () => enabled,
    workspaceDir: async () => ws,
    tmpRoot: () => tmp,
    run: async (cmd, args, cwd): Promise<CommandResult> => {
      if (cmd === "gh") {
        ghCalls.push(args);
        if (args[1] === "view") return { ok: ghCalls.filter((c) => c[1] === "create").length > 0, stdout: "https://github.example/o/r/pull/7\n", stderr: "" };
        if (args[1] === "create") return { ok: true, stdout: "https://github.example/o/r/pull/7\n", stderr: "" };
        return { ok: true, stdout: "", stderr: "" };
      }
      try {
        return { ok: true, stdout: git(cwd, ...args), stderr: "" };
      } catch (error) {
        return { ok: false, stdout: "", stderr: String((error as { stderr?: unknown }).stderr ?? error) };
      }
    },
  });
});

afterEach(async () => {
  resetDecisionEffects();
  await store.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

const approve = (id: string) => applyCeoAction(ctx, { action: "answerDecision", id, optionId: "approve" });

describe("git-hosted mode (ORG-146)", () => {
  it("asks once per head, pushes only the patch from the remote base, opens the PR, and comments the reviews", async () => {
    await changeRequest("CR-1", 1, PATCH1);
    await store.put("review", { schemaVersion: 1, id: "RV-1", changeRequestId: "CR-1", diffHash: diffHash(PATCH1), reviewer: "tech-lead", verdict: "approve", findings: [], createdAt: 2 }, { actor: "tech-lead" });
    const [d1] = await proposePrMirrors({ ...ctx, now: ctx.now! });
    expect(d1.effect).toMatchObject({ kind: "pr.mirror", ref: "CR-1", data: { head: diffHash(PATCH1), remote: "origin" } });
    expect(await proposePrMirrors({ ...ctx, now: ctx.now! })).toEqual([]);

    // Nothing is pushed before the CEO says so.
    expect(() => git(ws, "ls-remote", "--exit-code", "origin", "knox/kx-1-greet-loudly")).toThrow();
    const r = await approve(d1.id);
    expect(r.ok).toBe(true);
    const memo = (await store.list("memo")).rows.find((m) => m.subject.startsWith("CR-1") || m.subject.startsWith(`${d1.id}`));
    expect(memo?.body).toMatch(/pushed as knox\/kx-1-greet-loudly/);
    git(ws, "fetch", "-q", "origin", "knox/kx-1-greet-loudly");
    expect(git(ws, "show", "FETCH_HEAD:src/hello.txt")).toBe("HELLO");
    expect(git(ws, "ls-tree", "-r", "--name-only", "FETCH_HEAD")).toBe("src/hello.txt");
    expect(git(ws, "log", "-1", "--format=%s", "FETCH_HEAD")).toBe("KX-1: Greet loudly");
    expect(git(ws, "rev-parse", "FETCH_HEAD^")).toBe(git(ws, "rev-parse", "origin/main"));
    expect(ghCalls.map((c) => c.slice(0, 2).join(" "))).toEqual(["pr view", "pr create", "pr comment"]);
    expect(ghCalls[2].at(-1)).toContain("**tech-lead**: approve");
    expect(await mirroredPrUrl(store, "CR-1")).toBe("https://github.example/o/r/pull/7");
    // The user's tree is untouched and the temporary worktree is gone.
    expect(fs.readFileSync(path.join(ws, "src/hello.txt"), "utf8")).toBe("hello\n");
    expect(git(ws, "worktree", "list").split("\n")).toHaveLength(1);

    // A rework is a new head: a new decision, which updates the same branch and PR.
    await changeRequest("CR-1", 3, PATCH2);
    const [d2] = await proposePrMirrors({ ...ctx, now: ctx.now! });
    expect(d2.effect?.data?.head).toBe(diffHash(PATCH2));
    expect((await approve(d2.id)).ok).toBe(true);
    git(ws, "fetch", "-q", "origin", "knox/kx-1-greet-loudly");
    expect(git(ws, "show", "FETCH_HEAD:src/hello.txt")).toBe("HELLO!");
    expect(ghCalls.filter((c) => c[1] === "create")).toHaveLength(1);
  });

  it("pushes nothing when declined, off, moved, protected, or secret", async () => {
    await changeRequest("CR-1", 1, PATCH1);
    const [d] = await proposePrMirrors({ ...ctx, now: ctx.now! });
    await applyCeoAction(ctx, { action: "answerDecision", id: d.id, optionId: "decline" });
    expect(await proposePrMirrors({ ...ctx, now: ctx.now! })).toEqual([]);

    await changeRequest("CR-1", 2, PATCH2);
    const [off] = await proposePrMirrors({ ...ctx, now: ctx.now! });
    enabled = false;
    await approve(off.id);
    enabled = true;
    const outcome = (await store.list("memo")).rows.find((m) => m.links.includes(off.id));
    expect(outcome?.body).toMatch(/git-hosted mode is off/);

    await changeRequest("CR-1", 3, PATCH1.replace("+HELLO", "+HI"));
    const [moved] = await proposePrMirrors({ ...ctx, now: ctx.now! });
    await changeRequest("CR-1", 4, PATCH1.replace("+HELLO", "+HEY"));
    await approve(moved.id);
    expect((await store.list("memo")).rows.find((m) => m.links.includes(moved.id))?.body).toMatch(/new head/);

    const secret = PATCH1.replace("+HELLO", `+token = "ghp_${"a".repeat(36)}"`);
    await changeRequest("CR-2", 5, secret, { ticketId: "KX-1" });
    const [sd] = (await proposePrMirrors({ ...ctx, now: ctx.now! })).filter((x) => x.effect?.ref === "CR-2");
    await approve(sd.id);
    expect((await store.list("memo")).rows.find((m) => m.links.includes(sd.id))?.body).toMatch(/secret/);

    await changeRequest("CR-3", 6, PATCH1, { diffstat: { ".knoxcoder/org/org.yaml": { added: 1, removed: 0 } } });
    expect((await proposePrMirrors({ ...ctx, now: ctx.now! })).some((x) => x.effect?.ref === "CR-3")).toBe(false);
    expect(() => git(ws, "ls-remote", "--exit-code", "origin", "knox/kx-1-greet-loudly")).toThrow();
    expect(ghCalls).toEqual([]);
  });
});
