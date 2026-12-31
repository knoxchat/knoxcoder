/** ORG-181 — the lander takes a covering checkpoint and undoes only its own write. */
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { IDE } from "..";
import { realIde } from "../eval/org/hostFixtures";
import { createIdeLander } from "./ports";

let root: string;
beforeEach(() => {
  root = fs.mkdtempSync(path.join(os.tmpdir(), "org-lander-"));
});
afterEach(() => fs.rmSync(root, { recursive: true, force: true }));

const put = (rel: string, text: string) => fs.writeFileSync(path.join(root, rel), text);
const get = (rel: string) => (fs.existsSync(path.join(root, rel)) ? fs.readFileSync(path.join(root, rel), "utf8") : undefined);

describe("lander checkpoint and restore (ORG-181)", () => {
  it("restores what the write put there, whole or torn, and nothing else", async () => {
    put("a.txt", "a0");
    put("b.txt", "b0");
    put("c.txt", "c0");
    put("other.txt", "o0");
    const lander = createIdeLander(realIde(root), root);
    const files = [
      { path: "a.txt", before: "a0", after: "a1" },
      { path: "b.txt", before: "b0", after: "b1 long" },
      { path: "c.txt", before: "c0", after: "c1" },
      { path: "new.txt", after: "n1" },
    ];
    const cp = await lander.checkpoint("land", { paths: files.map((f) => f.path) });
    put("a.txt", "a1");
    put("b.txt", "b1 l"); // the disk filled up
    put("new.txt", "n1");
    put("other.txt", "user edit");
    expect(await lander.restore(cp.id!, files)).toEqual({ ok: true });
    expect([get("a.txt"), get("b.txt"), get("c.txt"), get("new.txt"), get("other.txt")]).toEqual(["a0", "b0", "c0", undefined, "user edit"]);
  });

  it("leaves a file the user changed since, and says so", async () => {
    put("a.txt", "a0");
    put("b.txt", "b0");
    const lander = createIdeLander(realIde(root), root);
    const files = [
      { path: "a.txt", before: "a0", after: "a1" },
      { path: "b.txt", before: "b0", after: "b1" },
    ];
    const cp = await lander.checkpoint("land", { paths: ["a.txt", "b.txt"] });
    put("a.txt", "a1");
    put("b.txt", "mine");
    const r = await lander.restore(cp.id!, files);
    expect(r).toEqual({ ok: false, message: "changed since and left alone: b.txt" });
    expect([get("a.txt"), get("b.txt")]).toEqual(["a0", "mine"]);
  });

  it("passes the paths and tags on, and reports why there is no checkpoint", async () => {
    const asked: unknown[] = [];
    const ide = { ...realIde(root), createLandingCheckpoint: async (p: unknown) => (asked.push(p), { problem: "storage is full" }) } as IDE;
    expect(await createIdeLander(ide, root).checkpoint("land", { paths: ["a", "a", "b"], tags: ["ticket:KX-1"] })).toEqual({ problem: "storage is full" });
    expect(asked).toEqual([{ root, description: "land", paths: ["a", "b"], tags: ["org", "ticket:KX-1"] }]);
    const none = { ...realIde(root), createLandingCheckpoint: undefined } as unknown as IDE;
    expect((await createIdeLander(none, root).checkpoint("land", { paths: [] })).problem).toContain("cannot take landing checkpoints");
  });
});
