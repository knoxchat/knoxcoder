import { execSync, exec } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { IDE } from "..";
import { localPathOrUriToPath, localPathToUri } from "../util/pathToUri";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import type { Ticket } from "./types";
import { createIdeLander } from "./ports";
import {
  createGitTicketWorktreeManager,
  parseUnifiedDiffstat,
  sparsePathsForScope,
  ticketBranchName,
  ticketSlug,
  ticketWorktreePath,
} from "./worktrees";

function hostIde(root: string): IDE {
  return {
    getWorkspaceDirs: async () => [localPathToUri(root)],
    getGitRootPath: async () => root,
    subprocess: (command: string, cwd?: string) =>
      new Promise<[string, string]>((resolve, reject) => {
        exec(command, { cwd: cwd ? localPathOrUriToPath(cwd) : root }, (error, stdout, stderr) => {
          if (error) {
            reject(stderr || error.message);
          } else {
            resolve([stdout, stderr]);
          }
        });
      }),
    readFile: async (uri: string) => fs.readFileSync(localPathOrUriToPath(uri), "utf8"),
    writeFile: async (uri: string, text: string) => {
      const p = localPathOrUriToPath(uri);
      fs.mkdirSync(path.dirname(p), { recursive: true });
      fs.writeFileSync(p, text);
    },
    fileExists: async (uri: string) => fs.existsSync(localPathOrUriToPath(uri)),
    removeFile: async (uri: string) => fs.rmSync(localPathOrUriToPath(uri), { force: true }),
  } as unknown as IDE;
}

const ticket = (id: string, state: Ticket["state"] = "in_progress"): Ticket => ({
  schemaVersion: 1,
  id,
  type: "feature",
  title: "Add --verbose flag!",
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
});

describe("worktree naming", () => {
  it("slugs titles and names branches per ticket", () => {
    expect(ticketSlug("Add --verbose flag!")).toBe("add-verbose-flag");
    expect(ticketSlug("日本語")).toBe("ticket");
    expect(ticketBranchName({ id: "KX-12", title: "Fix: crash on empty input" })).toBe(
      "knox/kx-12-fix-crash-on-empty-input",
    );
    expect(() => ticketBranchName({ id: "CR-1", title: "x" })).toThrow();
  });

  it("keeps worktrees under the org dir, never .knox", () => {
    const p = ticketWorktreePath("/ws/repo", "KX-3", "/home/u/.knoxcoder");
    expect(p.startsWith(path.join("/home/u/.knoxcoder/org/"))).toBe(true);
    expect(p.endsWith(path.join("/worktrees/kx-3"))).toBe(true);
  });

  it("derives sparse cones only from literal directories", () => {
    expect(sparsePathsForScope(["src/cli/**", "src/cli/a.ts", "test/cli/*.test.ts"])).toEqual(["src/cli", "test/cli"]);
    expect(sparsePathsForScope(["src/**", "src/cli/**"])).toEqual(["src"]);
    expect(sparsePathsForScope(["**/*.ts"])).toBeUndefined();
    expect(sparsePathsForScope(["README.md"])).toBeUndefined();
  });

  it("counts diff lines per file", () => {
    const patch = [
      "diff --git a/src/a.ts b/src/a.ts",
      "--- a/src/a.ts",
      "+++ b/src/a.ts",
      "@@ -1,2 +1,2 @@",
      "-old",
      "+new",
      "+more",
      " same",
      "diff --git a/src/b.ts b/src/b.ts",
      "new file mode 100644",
      "--- /dev/null",
      "+++ b/src/b.ts",
      "@@ -0,0 +1 @@",
      "+b",
    ].join("\n");
    expect(parseUnifiedDiffstat(patch)).toEqual({
      "src/a.ts": { added: 2, removed: 1 },
      "src/b.ts": { added: 1, removed: 0 },
    });
  });
});

describe("git ticket worktrees", () => {
  let tmp: string;
  let repo: string;
  let globalDir: string;
  let store: OrgStore;

  beforeEach(async () => {
    tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-wt-"));
    repo = path.join(tmp, "repo");
    globalDir = path.join(tmp, "global");
    fs.mkdirSync(path.join(repo, "src"), { recursive: true });
    fs.writeFileSync(path.join(repo, "src", "a.ts"), "export const a = 1;\n");
    const g = (cmd: string) => execSync(`git ${cmd}`, { cwd: repo, stdio: "pipe" });
    g("init -q -b main");
    g("-c user.name=t -c user.email=t@t add -A");
    g("-c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -m init");
    // Uncommitted user edit that the worktree must see.
    fs.writeFileSync(path.join(repo, "src", "a.ts"), "export const a = 2;\n");
    store = await openOrgStore({ workspaceDir: repo, globalDir });
  });

  afterEach(async () => {
    await store.close();
    fs.rmSync(tmp, { recursive: true, force: true });
  });

  it("seeds, captures only the ticket's change, reuses, and GCs", async () => {
    const ide = hostIde(repo);
    const manager = createGitTicketWorktreeManager({ ide, workspaceDir: repo, globalDir });
    const wt = await manager.open(ticket("KX-1"));
    expect(wt.reused).toBe(false);
    expect(wt.branch).toBe("knox/kx-1-add-verbose-flag");
    expect(wt.path).toBe(ticketWorktreePath(repo, "KX-1", globalDir));
    expect(fs.readFileSync(path.join(wt.path, "src", "a.ts"), "utf8")).toBe("export const a = 2;\n");

    const empty = await manager.capture(wt);
    expect(empty.files).toEqual([]);

    fs.writeFileSync(path.join(wt.path, "src", "b.ts"), "export const b = 1;\n");
    const change = await manager.capture(wt);
    expect(change.files).toEqual(["src/b.ts"]);
    expect(change.diffstat).toEqual({ "src/b.ts": { added: 1, removed: 0 } });
    expect(change.diffHash).toMatch(/^[0-9a-f]{64}$/);
    // The user's tree is untouched.
    expect(fs.existsSync(path.join(repo, "src", "b.ts"))).toBe(false);

    // A fresh manager (restart) reuses the checkout and the same base.
    const again = await createGitTicketWorktreeManager({ ide, workspaceDir: repo, globalDir }).open(ticket("KX-1"));
    expect(again.reused).toBe(true);
    expect(again.baseCommit).toBe(wt.baseCommit);

    await store.put("ticket", ticket("KX-1", "done"), { actor: "release" });
    await store.put("ticket", ticket("KX-2", "in_progress"), { actor: "release" });
    expect(await manager.gc(store)).toEqual(["KX-1"]);
    expect(fs.existsSync(wt.path)).toBe(false);
    const branches = execSync("git branch --list knox/*", { cwd: repo }).toString();
    expect(branches).not.toContain("knox/kx-1-");
  });

  it("reads file versions and re-baselines a worktree on the moved tree (ORG-061)", async () => {
    const ide = hostIde(repo);
    const manager = createGitTicketWorktreeManager({ ide, workspaceDir: repo, globalDir });
    const wt = await manager.open(ticket("KX-1"));
    fs.writeFileSync(path.join(wt.path, "src", "a.ts"), "export const a = 3;\n");
    fs.writeFileSync(path.join(wt.path, "src", "n.ts"), "new\n");
    const v = await manager.versions(wt, ["src/a.ts", "src/n.ts", "src/missing.ts"]);
    expect(v.get("src/a.ts")).toEqual({ base: "export const a = 2;\n", result: "export const a = 3;\n", binary: false });
    expect(v.get("src/n.ts")).toEqual({ base: undefined, result: "new\n", binary: false });
    expect(v.get("src/missing.ts")).toEqual({ base: undefined, result: undefined, binary: false });

    // Something else lands on the user's tree; the worktree moves onto it.
    fs.writeFileSync(path.join(repo, "src", "other.ts"), "landed\n");
    const moved = await manager.rebase(wt, new Map([["src/a.ts", "export const a = 4;\n"]]));
    expect(moved.baseCommit).not.toBe(wt.baseCommit);
    expect(fs.readFileSync(path.join(moved.path, "src", "other.ts"), "utf8")).toBe("landed\n");
    expect(fs.existsSync(path.join(moved.path, "src", "n.ts"))).toBe(false);
    const change = await manager.capture(moved);
    expect(change.files).toEqual(["src/a.ts"]);
    expect(change.patch).toContain("+export const a = 4;");
    expect(change.patch).toContain("-export const a = 2;");
    await manager.release("KX-1");
  });

  it("opens a disposable queue tree that never touches the user's files (ORG-061)", async () => {
    const ide = hostIde(repo);
    const lander = createIdeLander(ide, repo, { globalDir });
    const tree = await lander.queueTree("CR-1");
    expect(fs.readFileSync(path.join(tree.target.root, "src", "a.ts"), "utf8")).toBe("export const a = 2;\n");
    await tree.write(new Map([["src/a.ts", "export const a = 9;\n"], ["src/q.ts", "q\n"]]));
    expect(fs.readFileSync(path.join(tree.target.root, "src", "q.ts"), "utf8")).toBe("q\n");
    expect(fs.readFileSync(path.join(repo, "src", "a.ts"), "utf8")).toBe("export const a = 2;\n");
    expect(await lander.read("src/a.ts")).toBe("export const a = 2;\n");
    expect(await lander.read("src/nope.ts")).toBeUndefined();
    await tree.dispose();
    expect(fs.existsSync(tree.target.root)).toBe(false);
    expect(execSync("git branch --list knox/queue-*", { cwd: repo }).toString().trim()).toBe("");
  });
});
