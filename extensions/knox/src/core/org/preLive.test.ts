/** ORG-150 … ORG-160: the host-path gaps found before the first live run. */

import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, describe, expect, it } from "vitest";

import type { ILLM } from "..";
import { call, git, json, makeRepo, openHost, realIde, removeRepo, seatModel, type HostRepo } from "../eval/org/hostFixtures";
import { OrgViewRuntime, registerOrgHandlers, runDepartment } from "../core/org";
import type { CoreRuntime } from "../core/runtime";
import { captureWorktreePatch } from "../tools/subagent/isolation";
import { forRepo, type Department } from "./department";
import { driveTicket } from "./driveTicket";
import { journalPath, readJournal, recoverLandings, writeJournal } from "./landingJournal";
import { buildOrgChart, DEFAULT_EPIC_TOKENS } from "./orgChart";
import { createCommandVerifier, createIdeLander, nodeCommandRunner, whyDidNotRun } from "./ports";
import { repoProblem } from "./preflight";
import { movableEpics, epicsToContinue } from "./resume";
import { acquireRunLease, foreignLeaseHolder, RUN_LEASE_FILE } from "./runLease";
import { loadBuiltinCharters } from "./roles/charter";
import type { OrgStore } from "./store/orgStore";
import { touchesManifest } from "./treeSetup";
import type { ChangeRequest, Ticket } from "./types";
import { createGitTicketWorktreeManager, gcQueueTrees, orgWorktreesDir } from "./worktrees";

const posix = process.platform !== "win32";
const ticket = (id: string, state: Ticket["state"], extra: Partial<Ticket> = {}): Ticket =>
  ({
    schemaVersion: 1,
    id,
    type: "feature",
    title: "Change greet",
    description: "",
    acceptance: [{ id: "ac-1", text: "works", met: false }],
    scope: ["src/**"],
    priority: "P2",
    risk: "L1",
    state,
    reporter: "product-manager",
    deps: [],
    createdAt: 1,
    updatedAt: 1,
    ...extra,
  }) as Ticket;

let repo: HostRepo;
let stores: OrgStore[] = [];
let runtimes: OrgViewRuntime[] = [];
afterEach(async () => {
  await Promise.all(runtimes.map((r) => r.dispose()));
  await Promise.all(stores.map((s) => s.close().catch(() => undefined)));
  stores = [];
  runtimes = [];
  // The Windows whyDidNotRun case never opens a checkout.
  if (repo) {
    await removeRepo(repo);
  }
});

const manager = (over: Partial<Parameters<typeof createGitTicketWorktreeManager>[0]> = {}) =>
  createGitTicketWorktreeManager({ ide: realIde(repo.root), workspaceDir: repo.root, globalDir: repo.globalDir, ...over });

describe("verifier (ORG-155): could not run is not red", () => {
  const run = async (command: string, timeoutMs = 10_000) => {
    repo = makeRepo();
    return createCommandVerifier({ command, timeoutMs }).verify({ root: repo.root, ide: realIde(repo.root), purpose: "worktree" });
  };
  it.runIf(posix)("a timeout kills the whole tree and is not verified", async () => {
    const marker = path.join(os.tmpdir(), `knox-org-timeout-${process.pid}`);
    const r = await run(`(sleep 2; touch ${marker}) & wait`, 300);
    expect(r.oracle).toBeUndefined();
    expect(r.output).toContain("timed out");
    await new Promise((resolve) => setTimeout(resolve, 2_500));
    expect(fs.existsSync(marker)).toBe(false);
  });
  it.runIf(posix)("a missing command is not verified; a failing one is red", async () => {
    expect((await run("knox-no-such-command")).oracle).toBeUndefined();
    fs.rmSync(repo.tmp, { recursive: true, force: true });
    expect((await run("exit 1")).oracle).toMatchObject({ passed: false });
  });
  it("a missing command on Windows is told from a failing one by cmd's own message", () => {
    const cmd = "'vitest' is not recognized as an internal or external command,\r\noperable program or batch file.\r\n";
    expect(whyDidNotRun(1, cmd, "win32")).toBe("a command was not found");
    expect(whyDidNotRun(1, `> app@1 test\r\n> vitest\r\n\r\n${cmd}npm error code 1\r\n`, "win32")).toBe("a command was not found");
    expect(whyDidNotRun(1, `${cmd}1 failing\r\n`, "win32")).toBeUndefined();
    expect(whyDidNotRun(1, cmd, "linux")).toBeUndefined();
    expect(whyDidNotRun(127, "", "linux")).toBe("a command was not found");
  });
  it.runIf(posix)("any amount of output is fine, and the tail is kept", async () => {
    const r = await run("head -c 20000000 /dev/zero | tr '\\0' x; echo; echo LAST");
    expect(r.oracle).toMatchObject({ passed: true });
    expect(r.output.endsWith("LAST\n")).toBe(true);
    expect(r.output.length).toBeLessThan(10_000);
  });
  it.runIf(posix)("Kill stops it and is nobody's verdict", async () => {
    repo = makeRepo();
    const c = new AbortController();
    setTimeout(() => c.abort(), 200);
    await expect(createCommandVerifier({ command: "sleep 30", signal: c.signal }).verify({ root: repo.root, ide: realIde(repo.root), purpose: "tests" })).rejects.toThrow("stopped");
  });
});

describe("runnable checkouts (ORG-151)", () => {
  it("verifies green in a ticket worktree and a queue tree, and never touches the user's packages", async () => {
    repo = makeRepo();
    const v = createCommandVerifier({});
    const m = manager();
    const wt = await m.open(ticket("KX-1", "in_progress"));
    expect((await v.verify({ root: wt.path, ide: wt.ide, purpose: "worktree" })).oracle?.passed).toBe(true);
    expect((await m.capture(wt)).files).toEqual([]);
    // What a package manager does to node_modules stays in the worktree.
    fs.rmSync(path.join(wt.path, "node_modules"), { recursive: true, force: true });
    expect(repo.read("node_modules/dep/index.js")).toContain("hi");
    const moved = await m.rebase(wt, new Map([["src/greet.js", "exports.greet = () => require('dep').hello; // x\n"]]));
    expect((await v.verify({ root: moved.path, ide: moved.ide, purpose: "worktree" })).oracle?.passed).toBe(true);
    expect((await m.capture(moved)).files).toEqual(["src/greet.js"]);
    const tree = await createIdeLander(realIde(repo.root), repo.root, { globalDir: repo.globalDir }).queueTree("x");
    expect((await v.verify(tree.target)).oracle?.passed).toBe(true);
    await tree.dispose();
    await m.release("KX-1");
    expect(repo.read("node_modules/dep/index.js")).toContain("hi");
    expect(fs.readdirSync(orgWorktreesDir(repo.root, repo.globalDir))).toEqual([]);
  });

  it.runIf(posix)("a workspace package resolves to the worktree's copy, not the user's", async () => {
    repo = makeRepo({ "packages/lib/package.json": '{"name":"lib","main":"i.js"}\n', "packages/lib/i.js": "module.exports = 'old';\n", "use.js": "console.log(require('lib'));\n" });
    fs.symlinkSync("../packages/lib", path.join(repo.root, "node_modules/lib"));
    const wt = await manager().open(ticket("KX-1", "in_progress"));
    fs.writeFileSync(path.join(wt.path, "packages/lib/i.js"), "module.exports = 'new';\n");
    expect((await nodeCommandRunner("node use.js", wt.path, 10_000)).output.trim()).toBe("new");
    expect((await nodeCommandRunner("node use.js", repo.root, 10_000)).output.trim()).toBe("old");
  });

  it("links listed paths and runs the setup command; a failed setup is said with the verify output", async () => {
    repo = makeRepo();
    repo.write(".git/info/exclude", "data\n");
    repo.write("data/x.txt", "x");
    const m = manager({ setup: { setup: "node -e \"require('fs').writeFileSync('gen.txt','g')\"", link: ["data"] } });
    const wt = await m.open(ticket("KX-1", "in_progress"));
    expect(fs.readFileSync(path.join(wt.path, "data/x.txt"), "utf8")).toBe("x");
    expect(fs.existsSync(path.join(wt.path, "gen.txt"))).toBe(true);
    await m.release("KX-1");
    expect(repo.read("data/x.txt")).toBe("x");
    const bad = await manager({ setup: { setup: "node -e \"process.exit(3)\"" } }).open(ticket("KX-2", "in_progress"));
    const v = await createCommandVerifier({ command: "node -e \"process.exit(1)\"" }).verify({ root: bad.path, ide: bad.ide, purpose: "worktree", note: bad.warning });
    expect(v.output).toContain("setup command failed (exit 3)");
  });

  it("a listed path cannot leave the workspace", () => {
    repo = makeRepo();
    for (const bad of ["../x", "/etc", "a/../../b", ".git", "C:\\x"]) {
      expect(buildOrgChart({ version: 1, worktree: { link: [bad] } }, loadBuiltinCharters(), { preset: "standard" }).ok).toBe(false);
    }
    expect(touchesManifest(["a/package-lock.json"])).toBe(true);
    expect(touchesManifest(["src/package.ts"])).toBe(false);
  });
});

describe("git capture (ORG-150 / ORG-154)", () => {
  it("captures a change over 1 MiB, non-ASCII names, and the user's large uncommitted edits", async () => {
    repo = makeRepo();
    repo.write("src/greet.js", "// local edit\n");
    repo.write("test.js", "x".repeat(80).concat("\n").repeat(16_000));
    const m = manager();
    const wt = await m.open(ticket("KX-1", "in_progress"));
    expect(fs.readFileSync(path.join(wt.path, "src/greet.js"), "utf8")).toBe("// local edit\n");
    fs.writeFileSync(path.join(wt.path, "src/big.js"), "y".repeat(80).concat("\n").repeat(16_000));
    fs.writeFileSync(path.join(wt.path, "src/naïve.js"), "1\n");
    const c = await m.capture(wt);
    expect(c.files).toEqual(["src/big.js", "src/naïve.js"]);
    expect(Object.keys(c.diffstat).sort()).toEqual(["src/big.js", "src/naïve.js"]);
    expect(c.patch.length).toBeGreaterThan(1_000_000);
  });

  it("a diff or seed that cannot be read is an error, never an empty change", async () => {
    repo = makeRepo();
    const small = realIde(repo.root, { maxBuffer: 2_000 });
    const m = manager({ ide: small });
    const wt = await m.open(ticket("KX-1", "in_progress"));
    fs.writeFileSync(path.join(wt.path, "src/big.js"), "y".repeat(80).concat("\n").repeat(200));
    await expect(m.capture(wt)).rejects.toThrow(/could not capture/);
    repo.write("test.js", "x\n".repeat(5_000));
    await expect(m.open(ticket("KX-2", "in_progress"))).rejects.toThrow(/uncommitted edits/);
  });

  it("work the engineer committed is still the change, also after a restart", async () => {
    repo = makeRepo();
    const m = manager();
    const wt = await m.open(ticket("KX-1", "in_progress"));
    fs.writeFileSync(path.join(wt.path, "src/greet.js"), "committed\n");
    git(wt.path, "commit", "-qam", "wip");
    const before = await m.capture(wt);
    expect(before.files).toEqual(["src/greet.js"]);
    const again = manager();
    const reopened = await again.open(ticket("KX-1", "in_progress"));
    expect(reopened.reused).toBe(true);
    expect((await again.capture(reopened)).diffHash).toBe(before.diffHash);
    // A worktree with no recorded base still works against HEAD.
    expect((await captureWorktreePatch(realIde(repo.root), { worktreePath: wt.path } as never)).files).toEqual([]);
  });

  it("a second repo's worktree comes from that repo (ORG-141)", async () => {
    repo = makeRepo();
    const other = makeRepo({ "only-here.txt": "2\n" });
    try {
      const ide = realIde(repo.root, { roots: [repo.root, other.root] });
      const wt = await createGitTicketWorktreeManager({ ide, workspaceDir: other.root, globalDir: repo.globalDir }).open(ticket("KX-1", "in_progress"));
      expect(fs.existsSync(path.join(wt.path, "only-here.txt"))).toBe(true);
    } finally {
      fs.rmSync(other.tmp, { recursive: true, force: true });
    }
  });

  it("queue trees a crash left behind are collected; live ones are not (ORG-156)", async () => {
    repo = makeRepo();
    const ide = realIde(repo.root);
    const live = await createIdeLander(ide, repo.root, { globalDir: repo.globalDir }).queueTree("live");
    const dead = path.join(orgWorktreesDir(repo.root, repo.globalDir), "queue-dead-1");
    git(repo.root, "worktree", "add", "-q", "-b", "knox/queue-dead-1", dead, "HEAD");
    expect(await gcQueueTrees(ide, repo.root, repo.globalDir)).toEqual(["queue-dead-1"]);
    expect(fs.existsSync(dead)).toBe(false);
    expect(git(repo.root, "branch", "--list", "knox/queue-dead-*").trim()).toBe("");
    expect(fs.existsSync(live.target.root)).toBe(true);
    await live.dispose();
  });
});

describe("preflight and budget (ORG-152 / ORG-153)", () => {
  it("refuses a folder that is not the root of a repo with a commit", async () => {
    repo = makeRepo();
    expect(await repoProblem(repo.root)).toBeUndefined();
    // The same folder under another name: a link, an 8.3 short name (%TEMP% on CI), a lower-case drive.
    const alias = path.join(repo.tmp, "alias");
    fs.symlinkSync(repo.root, alias, posix ? "dir" : "junction");
    expect(await repoProblem(alias)).toBeUndefined();
    if (!posix) {
      expect(await repoProblem(path.join(os.tmpdir(), path.basename(repo.tmp), "repo"))).toBeUndefined();
      expect(await repoProblem(repo.root[0].toLowerCase() + repo.root.slice(1))).toBeUndefined();
    }
    expect(await repoProblem(path.join(repo.root, "src"))).toContain("Open the repository root");
    expect(await repoProblem(repo.tmp)).toContain("not a git repository");
    const bare = path.join(repo.tmp, "empty");
    fs.mkdirSync(bare);
    git(bare, "init", "-q");
    expect(await repoProblem(bare)).toContain("no commit");
  });

  it("the epic cap comes from org.yaml, 2M by default, 0 = none", () => {
    repo = makeRepo();
    const tokens = (value: unknown) => {
      const r = buildOrgChart(value, loadBuiltinCharters(), { preset: "standard" });
      return r.ok ? r.chart.epicTokens : r.errors;
    };
    expect(tokens(undefined)).toBe(DEFAULT_EPIC_TOKENS);
    expect(tokens({ version: 1, budget: { epicTokens: 5_000 } })).toBe(5_000);
    expect(tokens({ version: 1, budget: { epicTokens: 0 } })).toBe(0);
  });
});

describe("interrupted land (ORG-158)", () => {
  const BEFORE = "exports.greet = () => require('dep').hello;\n";
  const AFTER = "exports.greet = () => 'hi';\n";
  async function crashed(tree: Record<string, string | undefined>, state: Ticket["state"] = "landing") {
    repo = makeRepo();
    const h = await openHost(repo, seatModel({}));
    stores.push(h.store);
    await h.store.put("ticket", ticket("KX-1", state, { assignee: "engineer-1" }), { actor: "release" });
    const hash = "a".repeat(64);
    await h.store.put(
      "changeRequest",
      {
        schemaVersion: 1, id: "CR-1", ticketId: "KX-1", author: "engineer-1", branch: "b", worktree: "/w", baseCommit: "abcdef1", headDiffHash: hash,
        diffstat: { "src/greet.js": { added: 1, removed: 1 }, "src/new.js": { added: 1, removed: 0 } }, oracles: [{ kind: "test", passed: true, command: "npm test" }], state: "open", createdAt: 1, updatedAt: 1,
      } as ChangeRequest,
      { actor: "engineer-1" },
    );
    await h.store.put("review", { schemaVersion: 1, id: "RV-1", changeRequestId: "CR-1", diffHash: hash, reviewer: "tech-lead", verdict: "approve", findings: [], createdAt: 2 } as never, { actor: "tech-lead" });
    await h.store.put("testReport", { schemaVersion: 1, id: "TR-1", ticketId: "KX-1", changeRequestId: "CR-1", diffHash: hash, seat: "qa", runs: [{ command: "npm test", oracle: { kind: "test", passed: true, command: "npm test" } }], newTests: ["test.js"], createdAt: 3 } as never, { actor: "qa" });
    writeJournal(h.dep, {
      version: 1, checkpointId: "cp-1", at: 5, runs: [{ kind: "test", passed: true, command: "npm test" }],
      changes: [{ crId: "CR-1", ticketId: "KX-1", files: [{ path: "src/greet.js", before: BEFORE, after: AFTER }, { path: "src/new.js", after: "1\n" }] }],
    });
    for (const [rel, text] of Object.entries(tree)) {
      if (text === undefined) {
        fs.rmSync(path.join(repo.root, rel), { force: true });
      } else {
        repo.write(rel, text);
      }
    }
    return h;
  }
  const state = async (s: OrgStore) => (await s.get("ticket", "KX-1"))?.state;

  it("every file written: the land is finished from the record", async () => {
    const { dep, store } = await crashed({ "src/greet.js": AFTER, "src/new.js": "1\n" });
    expect((await recoverLandings(dep))[0]).toMatchObject({ outcome: "finished" });
    expect(await state(store)).toBe("landed");
    expect((await store.get("changeRequest", "CR-1"))?.state).toBe("landed");
    expect(readJournal(dep)).toBeUndefined();
    expect(await recoverLandings(dep)).toEqual([]);
  });

  it("half written: the written files are put back and the ticket bounces", async () => {
    const { dep, store } = await crashed({ "src/greet.js": AFTER });
    expect((await recoverLandings(dep))[0]).toMatchObject({ outcome: "undone" });
    expect(repo.read("src/greet.js")).toBe(BEFORE);
    expect(await state(store)).toBe("in_progress");
    expect(readJournal(dep)).toBeUndefined();
  });

  it("nothing written while still queued: the approval stands", async () => {
    const { dep, store } = await crashed({}, "queued");
    expect((await recoverLandings(dep))[0]).toMatchObject({ outcome: "undone", reason: "nothing had been written" });
    expect(await state(store)).toBe("queued");
  });

  it("a file the user edited since: nothing is touched, and the CEO is told", async () => {
    const { dep, store } = await crashed({ "src/greet.js": "user text\n", "src/new.js": "1\n" });
    expect((await recoverLandings(dep))[0]).toMatchObject({ outcome: "left" });
    expect(repo.read("src/greet.js")).toBe("user text\n");
    expect(repo.read("src/new.js")).toBe("1\n");
    expect(await state(store)).toBe("in_progress");
    expect((await store.list("memo")).rows[0]).toMatchObject({ to: { kind: "seat", seat: "ceo" }, subject: "Interrupted land: KX-1" });
  });

  it("`landing` with no journal is released to the author, not left stuck", async () => {
    const { dep, store } = await crashed({});
    fs.rmSync(journalPath(dep));
    expect((await recoverLandings(dep))[0]).toMatchObject({ outcome: "left", reason: "no landing journal" });
    expect(await state(store)).toBe("in_progress");
  });
});

describe("one window at a time (ORG-157)", () => {
  it("a second process is refused while the first lives, and takes over when it dies", async () => {
    repo = makeRepo();
    const store = path.join(repo.tmp, "org.sqlite");
    const child = spawn(process.execPath, ["-e", "setTimeout(()=>{}, 60000)"], { stdio: "ignore" });
    const file = path.join(repo.tmp, RUN_LEASE_FILE);
    const exited = new Promise((resolve) => child.once("exit", resolve));
    fs.writeFileSync(file, JSON.stringify({ pid: child.pid, host: os.hostname(), token: "other", since: Date.now(), beat: Date.now() }));
    expect(foreignLeaseHolder(store)).toEqual({ pid: child.pid, host: os.hostname() });
    expect(await acquireRunLease(store)).toMatchObject({ ok: false, error: expect.stringContaining("another window") });
    child.kill("SIGKILL");
    await exited;
    const a = await acquireRunLease(store);
    const b = await acquireRunLease(store);
    if (!a.ok || !b.ok) {
      throw new Error("lease refused");
    }
    expect(foreignLeaseHolder(store)).toBeUndefined();
    await a.lease.release();
    expect(fs.existsSync(file)).toBe(true);
    await b.lease.release();
    expect(fs.existsSync(file)).toBe(false);
  });
});

describe("runs never get stuck (ORG-155 / ORG-160)", () => {
  function fakeCore(over: Record<string, unknown> = {}) {
    const toasts: string[] = [];
    const ide = realIde(repo.root, { toasts });
    const core = {
      ide,
      configHandler: {
        loadConfig: async () => ({ config: { selectedModelByRole: { chat: { title: "m" } }, tools: [] } }),
        llmFromTitle: async () => seatModel({}) as unknown as ILLM,
        ...over,
      },
      send: () => "",
    } as unknown as CoreRuntime;
    const runtime = new OrgViewRuntime(ide, () => {}, { globalDir: repo.globalDir });
    runtimes.push(runtime);
    return { core, runtime, toasts };
  }
  const message = "Build a new authentication subsystem across modules";

  it("a config that fails to load frees the window, and a failure is shown as the message", async () => {
    repo = makeRepo();
    let boom = true;
    const { core, runtime, toasts } = fakeCore({
      loadConfig: async () => {
        if (boom) {
          throw new Error("bad config");
        }
        return { config: { selectedModelByRole: { chat: { title: "m" } }, tools: [] } };
      },
    });
    expect(await runDepartment(core, runtime, { message })).toEqual({ kind: "error", error: "bad config" });
    expect(runtime.activeRun).toBeUndefined();
    boom = false;
    repo.write("package.json", "{}\n"); // nothing to verify with
    process.env.KNOX_GLOBAL_DIR = repo.globalDir;
    try {
      expect(await runDepartment(core, runtime, { message })).toMatchObject({ kind: "started" });
      expect(await runDepartment(core, runtime, { message })).toMatchObject({ kind: "error" });
      await runtime.activeRunDone;
    } finally {
      delete process.env.KNOX_GLOBAL_DIR;
    }
    expect(runtime.activeRun).toBeUndefined();
    expect(toasts.join("\n")).toContain("cannot verify this workspace");
  });

  it("a ticket the CEO moved back to ready continues its epic", async () => {
    repo = makeRepo();
    const { runtime } = fakeCore();
    const loaded = await runtime.load();
    if (!loaded.ok) {
      throw new Error("off");
    }
    const { store, env } = loaded.ctx;
    await store.put("epic", { schemaVersion: 1, id: "EP-1", title: "e", intent: "e", state: "open", createdAt: 1, updatedAt: 1 } as never, { actor: "ceo" });
    await store.put("ticket", ticket("KX-1", "ready", { epicId: "EP-1" }), { actor: "ceo" });
    expect(await epicsToContinue({ store, env }, { action: "transition", ticketId: "KX-1", to: "ready" }, { ok: true, changed: ["KX-1"] })).toEqual(["EP-1"]);
    expect(await movableEpics({ store })).toEqual(["EP-1"]);
  });

  it("what the CEO answers during a run is picked up after it, not dropped", async () => {
    repo = makeRepo();
    process.env.KNOX_GLOBAL_DIR = repo.globalDir;
    try {
      const { core, toasts } = fakeCore();
      const handlers = new Map<string, (msg: { data: unknown }) => Promise<unknown>>();
      (core as unknown as { messenger: unknown }).messenger = { on: (name: string, fn: (msg: { data: unknown }) => Promise<unknown>) => handlers.set(name, fn) };
      const runtime = registerOrgHandlers(core);
      runtimes.push(runtime);
      const loaded = await runtime.load();
      if (!loaded.ok) {
        throw new Error("off");
      }
      const { store } = loaded.ctx;
      await store.put("epic", { schemaVersion: 1, id: "EP-1", title: "e", intent: "e", state: "open", createdAt: 1, updatedAt: 1 } as never, { actor: "ceo" });
      await store.put("ticket", ticket("KX-1", "escalated", { epicId: "EP-1", assignee: "engineer-1", estimate: 1 } as never), { actor: "ceo" });
      runtime.activeRun = "busy";
      expect(await handlers.get("org/action")!({ data: { action: "transition", ticketId: "KX-1", to: "ready" } })).toMatchObject({ ok: true });
      expect([...runtime.pendingEpics]).toEqual(["EP-1"]);
      // The run ends; the next thing that happens picks the epic up.
      runtime.activeRun = undefined;
      repo.write("package.json", "{}\n");
      await handlers.get("org/action")!({ data: { action: "comment", id: "KX-1", body: "go" } });
      for (let i = 0; i < 100 && !toasts.length; i++) {
        await new Promise((resolve) => setTimeout(resolve, 50));
      }
      await runtime.activeRunDone;
      expect(toasts.join("\n")).toContain("cannot verify this workspace");
      expect(runtime.pendingEpics.size).toBe(0);
      // Nothing open: `continue` says so instead of starting an empty run.
      await store.put("ticket", { ...(await store.get("ticket", "KX-1"))!, state: "cancelled" }, { actor: "ceo" });
      expect(await handlers.get("org/action")!({ data: { action: "continue" } })).toMatchObject({ ok: false });
    } finally {
      delete process.env.KNOX_GLOBAL_DIR;
    }
  }, 30_000);

  it("a change the queue keeps sending back escalates after three bounces (ORG-159)", async () => {
    repo = makeRepo();
    let integrated = 0;
    const edit = call("builtin_create_new_file", { filepath: "src/a.js", contents: "1\n" });
    const h = await openHost(
      repo,
      seatModel({
        "engineer-1": [edit, json({ summary: "x" }), json({ summary: "x" }), json({ summary: "x" }), json({ summary: "x" })],
        "tech-lead": Array.from({ length: 6 }, () => json({ verdict: "approve", summary: "ok", findings: [] })),
        qa: Array.from({ length: 6 }, () => json({ verdict: "pass", summary: "ok" })),
      }),
    );
    stores.push(h.store);
    const inner = h.dep.verifier;
    const dep: Department = {
      ...h.dep,
      verifier: {
        verify: async (t) => {
          if (t.purpose === "integrated") {
            integrated++;
            return { command: "npm test", output: "flaky", oracle: { kind: "test", passed: false, command: "npm test" } };
          }
          return inner.verify(t);
        },
      },
    };
    expect(forRepo(dep, undefined)).toBe(dep);
    await h.store.put("ticket", ticket("KX-1", "ready", { assignee: "engineer-1", estimate: 1 } as never), { actor: "engineering-manager" });
    const run = await driveTicket(dep, "KX-1");
    expect(run).toMatchObject({ state: "escalated", stopped: "bounces exhausted" });
    expect(integrated).toBe(3);
  }, 60_000);
});
