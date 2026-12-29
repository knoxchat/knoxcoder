/**
 * Stable project identity (docs/mem-impl.md, NEW-24).
 */
import fs from "fs";
import os from "os";
import path from "path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { normalizeRemoteUrl, pathProjectId, readOriginUrl, repoProjectId } from "./projectIdentity.js";

const testDir = path.join(os.tmpdir(), `brain-project-identity-${Date.now()}`);

function repo(name: string, url: string | null): string {
  const dir = path.join(testDir, name);
  fs.mkdirSync(path.join(dir, ".git"), { recursive: true });
  const origin = url ? `[remote "origin"]\n\turl = ${url}\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n` : "";
  fs.writeFileSync(path.join(dir, ".git", "config"), `[core]\n\tbare = false\n[remote "upstream"]\n\turl = https://example.com/other/thing.git\n${origin}`);
  return dir;
}

let BrainManager: typeof import("./BrainManager.js").BrainManager;
let BrainStore: typeof import("./BrainStore.js").BrainStore;

beforeAll(async () => {
  fs.mkdirSync(path.join(testDir, "memory"), { recursive: true });
  process.env.KNOX_GLOBAL_DIR = testDir;
  ({ BrainManager } = await import("./BrainManager.js"));
  ({ BrainStore } = await import("./BrainStore.js"));
  await BrainStore.get();
  await BrainStore.saveConfig("auto_extract_enabled", "false");
});

afterAll(async () => {
  await (await import("./store/connection.js")).close();
  fs.rmSync(testDir, { recursive: true, force: true });
});

describe("normalizeRemoteUrl", () => {
  it("gives one form for the ways one repository is written", () => {
    const want = "example.com/acme/widgets";
    for (const url of [
      "https://example.com/acme/widgets.git",
      "https://user:secret@example.com/acme/widgets",
      "git@example.com:acme/widgets.git",
      "ssh://git@EXAMPLE.com:22/acme/widgets.git/",
      "http://example.com/acme/widgets?ref=main",
    ]) {
      expect(normalizeRemoteUrl(url), url).toBe(want);
    }
    expect(normalizeRemoteUrl("")).toBe("");
    expect(normalizeRemoteUrl("not a url")).toBe("");
  });

  it("never keeps a credential", () => {
    expect(normalizeRemoteUrl("https://user:secret@example.com/acme/widgets")).not.toContain("secret");
  });
});

describe("reading the repository", () => {
  it("takes origin, not another remote; a folder without one has no repository id", () => {
    const a = repo("read-a", "git@example.com:acme/reader.git");
    expect(readOriginUrl(a)).toBe("git@example.com:acme/reader.git");
    expect(repoProjectId(a)).toMatch(/^[0-9a-f]{32}$/);
    expect(repoProjectId(repo("read-b", null))).toBe("");
    expect(repoProjectId(path.join(testDir, "no-such-folder"))).toBe("");
  });

  it("follows a worktree's .git file to the shared config", () => {
    const main = repo("wt-main", "https://example.com/acme/tree.git");
    const linked = path.join(testDir, "wt-linked");
    const gitDir = path.join(main, ".git", "worktrees", "linked");
    fs.mkdirSync(gitDir, { recursive: true });
    fs.mkdirSync(linked, { recursive: true });
    fs.writeFileSync(path.join(gitDir, "commondir"), "../..\n");
    fs.writeFileSync(path.join(linked, ".git"), `gitdir: ${gitDir}\n`);
    expect(repoProjectId(linked)).toBe(repoProjectId(main));
  });
});

describe("a project keeps its memories", () => {
  it("when its folder is moved", async () => {
    const before = repo("moved-before", "https://example.com/acme/moved.git");
    await BrainManager.trackSession("mv-1", "before the move", before);
    await BrainManager.store({ category: "fact", title: "Okapi queue", content: "The okapi queue drains every ninety seconds.", session_id: "mv-1", src: "user" } as never);

    const after = path.join(testDir, "moved-after");
    fs.renameSync(before, after);
    await BrainManager.trackSession("mv-2", "after the move", after);

    const db = await BrainStore.get();
    const ids = (await db.all("SELECT id, project_id FROM brain_sessions WHERE id IN ('mv-1', 'mv-2') ORDER BY id")) as Array<{ project_id: string }>;
    expect(ids[1].project_id).toBe(ids[0].project_id);
    // The first identity stays the id, so stores written before this keep theirs.
    expect(ids[0].project_id).toBe(pathProjectId(before));

    const built = await BrainManager.buildContextDetailed("how often does the okapi queue drain", "mv-2");
    expect(built.context).toContain("ninety seconds");
  });

  it("when a repository is added to a folder that had none", async () => {
    const dir = path.join(testDir, "late-repo");
    fs.mkdirSync(dir, { recursive: true });
    await BrainManager.trackSession("lr-1", "no repository yet", dir);
    repo("late-repo", "https://example.com/acme/late.git");
    await BrainManager.trackSession("lr-2", "with a repository", dir);
    const elsewhere = repo("late-repo-clone", "git@example.com:acme/late.git");
    await BrainManager.trackSession("lr-3", "a second clone", elsewhere);

    const db = await BrainStore.get();
    const ids = (await db.all("SELECT project_id FROM brain_sessions WHERE id IN ('lr-1', 'lr-2', 'lr-3')")) as Array<{ project_id: string }>;
    expect(new Set(ids.map((r) => r.project_id)).size).toBe(1);
  });

  it("and two different repositories stay two projects", async () => {
    await BrainManager.trackSession("two-1", "one", repo("two-one", "https://example.com/acme/one.git"));
    await BrainManager.trackSession("two-2", "two", repo("two-two", "https://example.com/acme/two.git"));
    const db = await BrainStore.get();
    const ids = (await db.all("SELECT project_id FROM brain_sessions WHERE id IN ('two-1', 'two-2')")) as Array<{ project_id: string }>;
    expect(new Set(ids.map((r) => r.project_id)).size).toBe(2);
  });
});
