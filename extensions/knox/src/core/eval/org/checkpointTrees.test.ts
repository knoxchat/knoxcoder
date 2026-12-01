/**
 * ORG-190 / ORG-191: the Department on its real host ports with checkpoint
 * trees: no repository, no commit, and no `git` anywhere on PATH (I-12).
 */
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterAll, afterEach, beforeAll, describe, expect, it } from "vitest";

import { createCheckpointTicketWorktreeManager, isCheckpointTree, openCheckpointQueueTree, treeStoreFor } from "../../org/checkpointTrees";
import { forRepo } from "../../org/department";
import { listLandingRecords } from "../../org/landings";
import { enqueueLand, resetMergeQueues } from "../../org/mergeQueue";
import { createIdeLander } from "../../org/ports";
import { resetPreflight } from "../../org/preflight";
import { continueEpic, runEpic } from "../../org/runEpic";
import { upsertChangeRequest } from "../../org/stages/common";
import type { OrgStore } from "../../org/store/orgStore";
import { createTicketWorktreeManager } from "../../org/ticketTrees";
import type { Ticket } from "../../org/types";
import { orgWorktreesDir } from "../../org/worktrees";
import { editFileTool, readFileTool } from "../../tools/index";
import { localPathToUri } from "../../util/pathToUri";
import { call, git, json, makeRepo, openHost, realIde, removeRepo, seatModel, type HostRepo } from "./hostFixtures";

const posix = process.platform !== "win32";
const realPath = process.env.PATH;
let bin: string;
const ORG = { version: 1, worktree: { trees: "checkpoint" } };

/** PATH with node, npm, and sh, and nothing else. On Windows, where a link to npm.cmd cannot work: PATH less every folder with a git. */
beforeAll(() => {
  if (!posix) {
    bin = realPath!
      .split(path.delimiter)
      .filter((d) => d && !["git.exe", "git.cmd", "git.bat", "git.com"].some((g) => fs.existsSync(path.join(d, g))))
      .join(path.delimiter);
    return;
  }
  bin = fs.mkdtempSync(path.join(os.tmpdir(), "knox-nogit-"));
  for (const name of ["node", "npm", "sh", "env"]) {
    const at = execFileSync("sh", ["-c", `command -v ${name}`], { encoding: "utf8" }).trim();
    fs.symlinkSync(fs.realpathSync(at), path.join(bin, name));
  }
});
afterAll(() => {
  if (posix) {
    fs.rmSync(bin, { recursive: true, force: true });
  }
});

let repo: HostRepo;
let stores: OrgStore[] = [];
afterEach(async () => {
  process.env.PATH = realPath;
  await Promise.all(stores.map((s) => s.close().catch(() => undefined)));
  stores = [];
  resetPreflight();
  resetMergeQueues();
  await removeRepo(repo);
});

const withoutGit = () => {
  process.env.PATH = bin;
  expect(() => execFileSync("git", ["--version"])).toThrow();
};

const scripts = () => ({
  "head-of-engineering": [json({ title: "Add bye" }), json({ summary: "Shipped bye().", risks: [], asks: [] })],
  "product-manager": [
    json({ tickets: [{ title: "Add bye", type: "feature", description: "greet.js gains bye().", acceptance: ["bye() returns 'bye'"], scope: ["src/**", "test.js"] }] }),
    json({ criteria: [{ id: "ac-1", met: true, evidence: "ev-1" }] }),
  ],
  "engineering-manager": [json({ tickets: [{ index: 0, estimate: 1, assignee: "engineer-1" }] })],
  "engineer-1": [
    call(readFileTool.function.name, { filepath: "src/greet.js" }),
    call(editFileTool.function.name, { filepath: "src/greet.js", old_string: "exports.greet", new_string: "exports.bye = () => 'bye';\nexports.greet" }),
    call(readFileTool.function.name, { filepath: "test.js" }),
    call(editFileTool.function.name, { filepath: "test.js", old_string: "const { greet } = require('./src/greet');\nif (greet() !== 'hi')", new_string: "const { greet, bye } = require('./src/greet');\nif (greet() !== 'hi' || bye() !== 'bye')" }),
    json({ summary: "Added bye() and its test." }),
  ],
  "tech-lead": [json({ verdict: "approve", summary: "ok", findings: [] })],
  qa: [json({ verdict: "pass", summary: "covered" })],
});

async function host(...[r, llm, o]: Parameters<typeof openHost>) {
  const h = await openHost(r, llm, { org: ORG, ...o });
  stores.push(h.store);
  return h;
}

const MESSAGE = "Add a bye function to src/greet.js with a test";
const treesDir = () => orgWorktreesDir(repo.root, repo.globalDir);

function ticketRow(id: string, over: Partial<Ticket> = {}): Ticket {
  return {
    schemaVersion: 1, id, type: "feature", title: "Binary work", description: "d", acceptance: [{ id: "ac-1", text: "works", met: false }], scope: ["**"], priority: "P2", risk: "L1", estimate: 2,
    state: "queued", reporter: "product-manager", assignee: "engineer-1", deps: [], createdAt: 1, updatedAt: 1, ...over,
  };
}

/** A ticket whose checkout is edited by `edit`, approved and tested, ready to land. */
async function queued(h: Awaited<ReturnType<typeof host>>, id: string, edit: (at: string) => void): Promise<Ticket> {
  const ticket = ticketRow(id);
  await h.store.put("ticket", ticket, { actor: "product-manager" });
  const wt = await h.dep.worktrees.open(ticket);
  edit(wt.path);
  const oracle = { kind: "test" as const, passed: true, command: "npm test" };
  const cr = await upsertChangeRequest(h.dep, { ticket, author: "engineer-1", worktree: wt, change: await h.dep.worktrees.capture(wt), oracle, actor: "engineer-1" });
  expect(cr.source).toBe("checkpoint");
  await h.store.put("review", { schemaVersion: 1, id: await h.store.nextId("review"), changeRequestId: cr.id, diffHash: cr.headDiffHash, reviewer: "tech-lead", verdict: "approve", findings: [], createdAt: 1 }, { actor: "tech-lead" });
  await h.store.put("testReport", { schemaVersion: 1, id: await h.store.nextId("testReport"), ticketId: id, changeRequestId: cr.id, diffHash: cr.headDiffHash, seat: "qa", runs: [{ command: "npm test", oracle }], newTests: [], createdAt: 1 }, { actor: "qa" });
  return ticket;
}

describe("an epic on checkpoint trees", () => {
  it("lands verified bytes in a plain folder with no git on PATH (I-12)", async () => {
    repo = makeRepo({}, { git: false });
    withoutGit();
    const { dep, store } = await host(repo, seatModel(scripts()));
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
    expect(cr).toMatchObject({ source: "checkpoint", baseCommit: expect.stringMatching(/^[0-9a-f]{64}$/) });
    expect(listLandingRecords(dep)[0].work).toMatchObject({ base: cr.baseCommit, status: "live" });
    // The installed dependency was there to test with, and is untouched.
    expect(repo.read("node_modules/dep/index.js")).toBe("exports.hello = 'hi';\n");
    expect(fs.readdirSync(treesDir())).toEqual([]);
    expect(fs.existsSync(path.join(repo.root, ".git"))).toBe(false);
    // Nothing is kept once no ticket needs it.
    const store2 = treeStoreFor({ ide: realIde(repo.root), workspaceDir: repo.root, globalDir: repo.globalDir });
    expect(fs.readdirSync(path.join(store2.dir, "manifests"))).toEqual([]);
  }, 60_000);

  it("works in a repository with no commit, and in a subfolder of one", async () => {
    for (const where of ["no commit", "subfolder"]) {
      repo = makeRepo({}, { git: false });
      git(where === "subfolder" ? repo.tmp : repo.root, "init", "-q");
      const { dep, store } = await host(repo, seatModel({}));
      await dep.preflight!();
      await store.close();
      stores = [];
      await removeRepo(repo);
      resetPreflight();
    }
  }, 60_000);

  it("still stops on a workspace that cannot be verified, and says nothing about git", async () => {
    repo = makeRepo({}, { git: false });
    const { dep } = await host(repo, seatModel({}), { verifyCommand: "knox-no-such-command" });
    await expect(runEpic(dep, { message: MESSAGE })).rejects.toThrow(/cannot verify this workspace/);
    // The default still asks for a repository.
    const asGit = await host(repo, seatModel({}), { org: undefined });
    await expect(asGit.dep.preflight!()).rejects.toThrow(/not a git repository/);
  }, 60_000);

  it("a killed run is picked up by a new process from the same checkout", async () => {
    repo = makeRepo({}, { git: false });
    withoutGit();
    const controller = new AbortController();
    const first = await host(repo, seatModel(scripts(), (seat) => seat === "tech-lead" && controller.abort()), { signal: controller.signal });
    await runEpic(first.dep, { message: MESSAGE, signal: controller.signal });
    expect((await first.store.list("ticket")).rows[0].state).toBe("in_review");
    const at = path.join(treesDir(), "kx-1");
    expect(isCheckpointTree(at)).toBe(true);
    const edited = fs.readFileSync(path.join(at, "src/greet.js"), "utf8");
    await first.store.close();
    stores = [];

    const second = await host(repo, seatModel({ ...scripts(), "product-manager": [json({ criteria: [{ id: "ac-1", met: true, evidence: "ev-1" }] })], "head-of-engineering": [json({ summary: "done", risks: [], asks: [] })] }));
    await continueEpic(second.dep, (await second.store.list("epic")).rows[0].id);
    expect((await second.store.list("ticket")).rows[0].state).toBe("done");
    expect(repo.read("src/greet.js")).toBe(edited);
  }, 60_000);
});

describe("what text cannot carry (ORG-189)", () => {
  const PNG = Buffer.from([0x89, 0x50, 0, 1, 0xff, 0xfe]);
  const NEXT = Buffer.from([0x89, 0x50, 0, 2, 0xff, 0xfd]);

  it("lands binary bytes, executable bits, additions, and deletions exactly", async () => {
    repo = makeRepo({}, { git: false });
    fs.writeFileSync(path.join(repo.root, "i.png"), PNG);
    fs.writeFileSync(path.join(repo.root, "gone.bin"), PNG);
    withoutGit();
    const h = await host(repo, seatModel({}));
    await queued(h, "KX-1", (at) => {
      fs.writeFileSync(path.join(at, "i.png"), NEXT);
      fs.rmSync(path.join(at, "gone.bin"));
      fs.writeFileSync(path.join(at, "new.bin"), PNG);
      fs.writeFileSync(path.join(at, "run.sh"), "#!/bin/sh\n", { mode: 0o755 });
      fs.writeFileSync(path.join(at, "src/greet.js"), `${repo.read("src/greet.js")}// more\n`);
    });
    repo.write("user.txt", "mine");
    expect(await enqueueLand(h.dep, "KX-1")).toMatchObject({ outcome: "landed" });
    expect(fs.readFileSync(path.join(repo.root, "i.png"))).toEqual(NEXT);
    expect(fs.readFileSync(path.join(repo.root, "new.bin"))).toEqual(PNG);
    expect(fs.existsSync(path.join(repo.root, "gone.bin"))).toBe(false);
    expect(fs.readFileSync(path.join(repo.root, "run.sh"), "utf8")).toBe("#!/bin/sh\n");
    if (posix) {
      expect(fs.statSync(path.join(repo.root, "run.sh")).mode & 0o111).not.toBe(0);
    }
    expect(repo.read("src/greet.js")).toContain("// more");
    expect(repo.read("user.txt")).toBe("mine");
  }, 60_000);

  it("bounces when the user changed the same binary, even where both read as the same text", async () => {
    repo = makeRepo({}, { git: false });
    fs.writeFileSync(path.join(repo.root, "i.png"), PNG);
    const h = await host(repo, seatModel({}));
    await queued(h, "KX-1", (at) => fs.writeFileSync(path.join(at, "i.png"), NEXT));
    const mine = Buffer.from([0x89, 0x50, 0, 1, 0xfc, 0xfe]); // the same lossy UTF-8 text as PNG
    expect(mine.toString("utf8")).toBe(PNG.toString("utf8"));
    fs.writeFileSync(path.join(repo.root, "i.png"), mine);
    const r = await enqueueLand(h.dep, "KX-1");
    expect(r).toMatchObject({ outcome: "bounced", conflicts: [{ path: "i.png" }] });
    expect(fs.readFileSync(path.join(repo.root, "i.png"))).toEqual(mine);
    // The author reworks on the user's bytes.
    const wt = await h.dep.worktrees.open((await h.store.get("ticket", "KX-1"))!);
    expect(fs.readFileSync(path.join(wt.path, "i.png"))).toEqual(mine);
  }, 60_000);

  it("undoes a write that fails half way", async () => {
    repo = makeRepo({}, { git: false });
    fs.writeFileSync(path.join(repo.root, "i.png"), PNG);
    const h = await host(repo, seatModel({}));
    await queued(h, "KX-1", (at) => {
      fs.writeFileSync(path.join(at, "i.png"), NEXT);
      fs.writeFileSync(path.join(at, "src/greet.js"), `${repo.read("src/greet.js")}// more\n`);
    });
    const write = h.dep.lander.writeBytes!;
    h.dep.lander.writeBytes = async (files) => {
      await write(files);
      return { ok: false, message: "disk full" };
    };
    const before = repo.read("src/greet.js");
    expect(await enqueueLand(h.dep, "KX-1")).toMatchObject({ outcome: "bounced" });
    expect(fs.readFileSync(path.join(repo.root, "i.png"))).toEqual(PNG);
    expect(repo.read("src/greet.js")).toBe(before);
  }, 60_000);
});

describe("checkouts", () => {
  const opts = (over = {}) => ({ ide: realIde(repo.root), workspaceDir: repo.root, globalDir: repo.globalDir, ...over });

  it("keeps the kind a ticket started with", async () => {
    repo = makeRepo();
    const t1 = ticketRow("KX-1");
    const t2 = ticketRow("KX-2");
    const asGit = createTicketWorktreeManager("git", opts());
    expect((await asGit.open(t1)).source).toBeUndefined();
    const later = createTicketWorktreeManager("checkpoint", opts());
    expect((await later.open(t1)).source).toBeUndefined();
    expect((await later.open(t2)).source).toBe("checkpoint");
    const back = createTicketWorktreeManager("git", opts());
    expect((await back.open(t2)).source).toBe("checkpoint");
    await back.release("KX-1");
    await back.release("KX-2");
    expect(fs.readdirSync(treesDir())).toEqual([]);
    expect(git(repo.root, "branch", "--list", "knox/*").trim()).toBe("");
  }, 60_000);

  it("is made again when it has no sidecar, and follows the tree on a rebase", async () => {
    repo = makeRepo({}, { git: false });
    const t = ticketRow("KX-1");
    const wt = await createCheckpointTicketWorktreeManager(opts()).open(t);
    fs.writeFileSync(path.join(wt.path, "half.txt"), "crash");
    fs.rmSync(`${wt.path}.json`);
    const m = createCheckpointTicketWorktreeManager(opts());
    const again = await m.open(t);
    expect(fs.existsSync(path.join(again.path, "half.txt"))).toBe(false);
    repo.write("src/landed.js", "// landed\n");
    const moved = await m.rebase(again, new Map([["src/mine.js", "// mine\n"]]));
    expect(moved.baseCommit).not.toBe(again.baseCommit);
    expect((await m.capture(moved)).files).toEqual(["src/mine.js"]);
    expect(fs.existsSync(path.join(moved.path, "src/landed.js"))).toBe(true);
  }, 60_000);

  it("never writes through a link or outside the checkout", async () => {
    repo = makeRepo({}, { git: false });
    const tree = await openCheckpointQueueTree(opts(), "t");
    try {
      await expect(tree.write(new Map([["../out.txt", "x"]]))).rejects.toThrow(/not a path/);
      await expect(tree.write(new Map([["node_modules/dep/index.js", "x"]]))).rejects.toThrow(/symlink/);
      expect(repo.read("node_modules/dep/index.js")).toBe("exports.hello = 'hi';\n");
    } finally {
      await tree.dispose();
    }
    expect(fs.readdirSync(treesDir())).toEqual([]);
  }, 60_000);

  it("git run in a checkout finds no repository the org dir is inside", async () => {
    repo = makeRepo({}, { git: false });
    git(repo.tmp, "init", "-q"); // the org dir's parent
    const tree = await openCheckpointQueueTree(opts(), "t");
    try {
      expect(() => execFileSync("git", ["rev-parse", "--show-toplevel"], { cwd: tree.target.root, stdio: "pipe" })).toThrow(/not a git repository/);
    } finally {
      await tree.dispose();
    }
  }, 60_000);

  it("GC keeps open tickets' bases and live queue trees", async () => {
    repo = makeRepo({}, { git: false });
    const h = await host(repo, seatModel({}));
    const t = ticketRow("KX-1", { state: "in_progress" });
    await h.store.put("ticket", t, { actor: "product-manager" });
    const wt = await h.dep.worktrees.open(t);
    repo.write("later.txt", "x");
    const tree = await openCheckpointQueueTree(opts(), "t");
    fs.mkdirSync(path.join(treesDir(), "ckqueue-dead-1"));
    expect(await h.dep.worktrees.gc(h.store)).toEqual([]);
    expect(fs.existsSync(path.join(treesDir(), "ckqueue-dead-1"))).toBe(false);
    expect(fs.existsSync(tree.target.root)).toBe(true);
    fs.writeFileSync(path.join(wt.path, "n.txt"), "n");
    expect((await h.dep.worktrees.capture(wt)).files).toEqual(["n.txt"]);
    await tree.dispose();
    expect(forRepo(h.dep, undefined)).toBe(h.dep);
  }, 60_000);

  it("the lander reads and writes bytes and modes", async () => {
    repo = makeRepo({}, { git: false });
    const lander = createIdeLander(realIde(repo.root), repo.root, { globalDir: repo.globalDir, trees: "checkpoint" });
    fs.chmodSync(path.join(repo.root, "test.js"), 0o755);
    await lander.writeBytes!(new Map([["test.js", Buffer.from([0, 1])], ["package.json", undefined]]));
    expect(fs.readFileSync(path.join(repo.root, "test.js"))).toEqual(Buffer.from([0, 1]));
    if (posix) {
      expect(fs.statSync(path.join(repo.root, "test.js")).mode & 0o777).toBe(0o755);
    }
    expect(fs.existsSync(path.join(repo.root, "package.json"))).toBe(false);
    expect(await lander.hash!("package.json")).toBeUndefined();
    await lander.setModes!(new Map([["test.js", false]]));
    expect(fs.statSync(path.join(repo.root, "test.js")).mode & 0o111).toBe(0);
    expect(localPathToUri(repo.root)).toContain("file://");
  });
});
