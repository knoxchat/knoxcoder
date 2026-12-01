/**
 * ORG-180 / ORG-181 — landing checkpoints on the real engine. The G numbers
 * are the gaps listed in docs/org/memory-checkpoint.md.
 */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";

import { listStoredBlobs, withIsolatedManager } from "../checkpointTestHarness";
import { registerCheckpointPinProvider } from "../store/checkpointPins";
import { gcUnreferencedCheckpointBlobs } from "./persistence";
import { enforceMaxCheckpoints, removeFromHistoryAndDisk } from "./retention";
import { workspaceStorageKey } from "./workspace";

const temps: string[] = [];

afterEach(async () => {
  await Promise.all(temps.splice(0).map((dir) => fs.rm(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 })));
});

async function tempDir(prefix: string): Promise<string> {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), prefix));
  temps.push(dir);
  return dir;
}

interface Ctx {
  ws: string;
  other: string;
  manager: any;
  write(rel: string, data: string | Buffer, root?: string): Promise<void>;
  read(rel: string, root?: string): Promise<string>;
  exists(rel: string, root?: string): Promise<boolean>;
  store: string;
}

async function setup(fn: (ctx: Ctx) => Promise<void>): Promise<void> {
  const ws = await tempDir("knox-land-ws-");
  const other = await tempDir("knox-land-other-");
  const store = await tempDir("knox-land-store-");
  await withIsolatedManager(
    ws,
    store,
    async (manager) => {
      // One store per folder, as in the product.
      manager.getStoragePath = () => path.join(store, workspaceStorageKey(manager.currentWorkspacePath));
      await fn({
        ws,
        other,
        manager,
        store,
        async write(rel, data, root = ws) {
          await fs.mkdir(path.dirname(path.join(root, rel)), { recursive: true });
          await fs.writeFile(path.join(root, rel), data);
        },
        read: (rel, root = ws) => fs.readFile(path.join(root, rel), "utf8"),
        exists: (rel, root = ws) => fs.access(path.join(root, rel)).then(() => true, () => false),
      });
    },
    { workspaceFolderPaths: [ws, other] },
  );
}

describe("what the agent checkpoint does (why landings do not use it)", () => {
  it("G1: gives a second landing in a session the first landing's checkpoint", () =>
    setup(async ({ manager, write }) => {
      manager.boundAgentSessionId = "chat-1";
      await write("a.txt", "0");
      const first = await manager.createAgentCheckpoint({ description: "land 1" });
      await write("a.txt", "1");
      expect(await manager.createAgentCheckpoint({ description: "land 2" })).toBe(first);
    }));

  it("G2: leaves files out once AI-tracked files exist", () =>
    setup(async ({ manager, write }) => {
      await write("a.txt", "a");
      await write("b.txt", "b");
      await manager.trackAIFiles(["a.txt"]);
      const id = await manager.createAgentCheckpoint({ description: "land" });
      expect([...(await manager.reconstructStateAtCheckpoint(id)).keys()]).not.toContain("b.txt");
    }));

  it("G3: captures the active folder only", () =>
    setup(async ({ manager, write, other }) => {
      await write("b.txt", "b", other);
      const id = await manager.createAgentCheckpoint({ description: "land in the other repo" });
      expect([...(await manager.reconstructStateAtCheckpoint(id)).keys()]).not.toContain("b.txt");
    }));

  it("G4: does not capture .zip, large, or ignored files", () =>
    setup(async ({ manager, write }) => {
      manager.maxFileSize = 10;
      await write("a.zip", "PK");
      await write("big.txt", "x".repeat(11));
      await write("node_modules/x.js", "x");
      const id = await manager.createAgentCheckpoint({ description: "land" });
      expect([...(await manager.reconstructStateAtCheckpoint(id)).keys()]).toEqual([]);
    }));
});

describe("createLandingCheckpoint (ORG-181)", () => {
  it("takes a new checkpoint for each landing and covers everything (G1, G2)", () =>
    setup(async ({ ws, manager, write }) => {
      manager.boundAgentSessionId = "chat-1";
      await write("a.txt", "0");
      await write("b.txt", "b");
      await manager.trackAIFiles(["a.txt"]);
      const first = await manager.createLandingCheckpoint({ root: ws, description: "land 1", paths: ["a.txt"], tags: ["org"] });
      await write("a.txt", "1");
      const second = await manager.createLandingCheckpoint({ root: ws, description: "land 2", paths: ["a.txt"] });
      expect(first.problem ?? second.problem).toBeUndefined();
      expect(second.id).not.toBe(first.id);
      expect([...(await manager.reconstructStateAtCheckpoint(first.id)).keys()].sort()).toEqual(["a.txt", "b.txt"]);
      expect(manager.getCheckpointInfo(first.id).tags).toEqual(["org"]);
    }));

  it("captures the folder the landing writes to, and goes back (G3)", () =>
    setup(async ({ ws, other, manager, write, read }) => {
      await write("x.txt", "mine");
      await write("x.txt", "theirs", other);
      const cp = await manager.createLandingCheckpoint({ root: other, description: "land", paths: ["x.txt"] });
      expect(cp.id).toBeDefined();
      expect(manager.currentWorkspacePath).toBe(ws);
      await write("x.txt", "landed", other);
      await write("x.txt", "edited");
      const r = await manager.restoreLandingCheckpoint({ root: other, checkpointId: cp.id, paths: ["x.txt"] });
      expect(r.success).toBe(true);
      expect(await read("x.txt", other)).toBe("theirs");
      expect(await read("x.txt")).toBe("edited");
      expect(manager.currentWorkspacePath).toBe(ws);
      expect((await manager.createLandingCheckpoint({ root: "/nowhere", description: "x", paths: [] })).problem).toContain("not an open workspace folder");
    }));

  it("undoes files a normal capture leaves out: bytes, mode, and absence (G4, G5)", () =>
    setup(async ({ ws, manager, write, read, exists }) => {
      manager.maxFileSize = 10;
      const zip = Buffer.from([0x50, 0x4b, 0, 0xff, 0xfe, 1]);
      await write("a.zip", zip);
      await write("big.txt", "x".repeat(50));
      await write("node_modules/x.js", "dep");
      await write("run.sh", "#!/bin/sh\n");
      const run = path.join(ws, "run.sh");
      // Windows only honors the write bit; 0755 comes back as 0666.
      await fs.chmod(run, process.platform === "win32" ? 0o444 : 0o755);
      const runMode = (await fs.stat(run)).mode & 0o777;
      await write("other.txt", "v1");
      const paths = ["a.zip", "big.txt", "node_modules/x.js", "run.sh", "new/deep.jar"];
      const cp = await manager.createLandingCheckpoint({ root: ws, description: "land", paths });
      expect(cp.problem).toBeUndefined();

      await write("a.zip", "changed");
      await fs.rm(path.join(ws, "big.txt"));
      await write("node_modules/x.js", "changed");
      await fs.rm(run);
      await write("run.sh", "echo no\n");
      await write("new/deep.jar", "jar");
      await write("other.txt", "user edit");

      const r = await manager.restoreLandingCheckpoint({ root: ws, checkpointId: cp.id, paths });
      expect(r).toMatchObject({ success: true, failedFiles: [] });
      expect(await fs.readFile(path.join(ws, "a.zip"))).toEqual(zip);
      expect(await read("big.txt")).toBe("x".repeat(50));
      expect(await read("node_modules/x.js")).toBe("dep");
      expect((await fs.stat(run)).mode & 0o777).toBe(runMode);
      expect(await exists("new")).toBe(false);
      expect(await read("other.txt")).toBe("user edit"); // G5: nothing else is touched
    }));

  it("a full restore from the graph undoes them too", () =>
    setup(async ({ ws, manager, write, read, exists }) => {
      await write("a.txt", "a");
      await write("a.zip", "before");
      const cp = await manager.createLandingCheckpoint({ root: ws, description: "land", paths: ["a.zip", "b.zip"] });
      await write("a.zip", "after");
      await write("b.zip", "new");
      const preview = await manager.previewRestore(cp.id);
      expect(preview.files.map((f: any) => `${f.action} ${f.relativePath}`).sort()).toEqual(["delete b.zip", "overwrite a.zip"]);
      const r = await manager.restoreCheckpoint(cp.id, { conflictResolution: "overwrite" });
      expect(r.success).toBe(true);
      expect(await read("a.zip")).toBe("before");
      expect(await exists("b.zip")).toBe(false);
    }));

  it("a later capture does not take a covered-only file for deleted", () =>
    setup(async ({ ws, manager, write, read }) => {
      await write("a.txt", "a");
      await write("a.zip", "zip");
      await manager.createLandingCheckpoint({ root: ws, description: "land", paths: ["a.zip"] });
      await write("a.txt", "b");
      const later = await manager.createManualCheckpoint({ description: "later" });
      await write("a.txt", "c");
      await manager.restoreCheckpoint(later, { conflictResolution: "overwrite" });
      expect(await read("a.zip")).toBe("zip");
    }));

  it("refuses paths an undo cannot cover, and writes no checkpoint", () =>
    setup(async ({ ws, other, manager, write }) => {
      await write("real.txt", "x");
      await fs.symlink(path.join(ws, "real.txt"), path.join(ws, "link.txt"));
      await fs.symlink(other, path.join(ws, "linkdir"));
      await fs.mkdir(path.join(ws, "dir"));
      for (const bad of ["link.txt", "linkdir/x.txt", "dir", "real.txt/below", "../escape.txt"]) {
        const cp = await manager.createLandingCheckpoint({ root: ws, description: "land", paths: ["real.txt", bad] });
        expect(cp.id, bad).toBeUndefined();
        expect(cp.problem, bad).toContain("an undo cannot cover it");
      }
      expect(manager.checkpointHistory).toEqual([]);
    }));

  it("keeps its bytes through GC, and through retention while it is referenced (G6)", () =>
    setup(async ({ ws, manager, write, read }) => {
      await write("a.zip", "before");
      await write("a.txt", "0");
      const cp = await manager.createLandingCheckpoint({ root: ws, description: "land", paths: ["a.zip"] });
      for (let i = 1; i <= 4; i++) {
        await write("a.txt", String(i));
        await manager.createManualCheckpoint({ description: `cp ${i}` });
      }
      await gcUnreferencedCheckpointBlobs(manager);
      expect((await listStoredBlobs(manager.getStoragePath())).length).toBeGreaterThan(0);

      const unregister = registerCheckpointPinProvider("test", () => [cp.id]);
      try {
        manager.maxCheckpoints = 2;
        await enforceMaxCheckpoints(manager);
        expect(manager.checkpointHistory.map((c: any) => c.id)).toContain(cp.id);
        expect(manager.checkpointHistory.length).toBe(2);
        await write("a.zip", "after");
        expect((await manager.restoreLandingCheckpoint({ root: ws, checkpointId: cp.id, paths: ["a.zip"] })).success).toBe(true);
        expect(await read("a.zip")).toBe("before");
      } finally {
        unregister();
      }
      const failing = registerCheckpointPinProvider("test", () => {
        throw new Error("unreadable");
      });
      manager.maxCheckpoints = 1;
      await enforceMaxCheckpoints(manager);
      expect(manager.checkpointHistory.length).toBe(2);
      failing();
      await enforceMaxCheckpoints(manager);
      expect(manager.checkpointHistory.length).toBe(1);
    }));

  it("survives an earlier checkpoint being folded into it", () =>
    setup(async ({ ws, manager, write, read }) => {
      await write("a.txt", "0");
      const first = await manager.createManualCheckpoint({ description: "first" });
      await write("a.zip", "before");
      const cp = await manager.createLandingCheckpoint({ root: ws, description: "land", paths: ["a.zip"] });
      expect(await removeFromHistoryAndDisk(manager, first)).toBe(true);
      await write("a.zip", "after");
      expect((await manager.restoreLandingCheckpoint({ root: ws, checkpointId: cp.id, paths: ["a.zip"] })).success).toBe(true);
      expect(await read("a.zip")).toBe("before");
    }));
});

describe("materializeWorktree (G7)", () => {
  it("writes binary and UTF-16 files byte for byte", () =>
    setup(async ({ manager, write }) => {
      const png = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0xff, 0xfe]);
      const be = Buffer.concat([Buffer.from([0xfe, 0xff]), Buffer.from("hello", "utf16le").swap16()]);
      const le = Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from("hello", "utf16le")]);
      await write("i.png", png);
      await write("be.txt", be);
      await write("le.txt", le);
      const id = await manager.createManualCheckpoint({ description: "cp" });
      const dest = path.join(await tempDir("knox-land-dest-"), "tree");
      const r = await manager.materializeWorktree(id, { destDir: dest });
      expect(r.success).toBe(true);
      expect(await fs.readFile(path.join(dest, "i.png"))).toEqual(png);
      expect(await fs.readFile(path.join(dest, "be.txt"))).toEqual(be);
      expect(await fs.readFile(path.join(dest, "le.txt"))).toEqual(le);
    }));
});

describe("recipe blobs of a landing (ORG-186)", () => {
  it("keeps texts in the named folder's store under their sha-256, and only while something pins them", () =>
    setup(async ({ ws, other, manager }) => {
      const { createHash } = await import("node:crypto");
      const { registerBlobPinProvider } = await import("../store/blobPins");
      const text = "verified é\n";
      const hash = createHash("sha256").update(text).digest("hex");
      await manager.putLandingBlobs({ root: other, contents: [text] });
      expect((await manager.readLandingBlob({ root: other, hash }))?.toString("utf8")).toBe(text);
      expect(await manager.readLandingBlob({ root: ws, hash })).toBeUndefined();
      expect(manager.currentWorkspacePath).toBe(ws);
      await expect(manager.putLandingBlobs({ root: "/nowhere", contents: [text] })).rejects.toThrow(/not an open workspace folder/);

      await manager.putLandingBlobs({ root: ws, contents: [text] });
      const off = registerBlobPinProvider("test", async () => new Set([hash]) as never);
      await gcUnreferencedCheckpointBlobs(manager);
      expect(await manager.readLandingBlob({ root: ws, hash })).toBeDefined();
      off();
      await gcUnreferencedCheckpointBlobs(manager);
      expect(await manager.readLandingBlob({ root: ws, hash })).toBeUndefined();
    }));
});
