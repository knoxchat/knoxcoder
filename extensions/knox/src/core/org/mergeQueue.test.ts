import { describe, expect, it } from "vitest";

import { formatConflicts, rebaseChange, type RebaseInput } from "./mergeQueue";

const f = (path: string, base: string | undefined, result: string | undefined, current: string | undefined, binary = false): RebaseInput => ({
  path,
  base,
  result,
  current,
  binary,
});

const BASE = "a\nb\nc\nd\ne\nf\ng\n";

describe("rebaseChange (ORG-061)", () => {
  it("takes the change as-is when the tree has not moved", () => {
    const r = rebaseChange([f("x.ts", BASE, "A\nb\nc\nd\ne\nf\ng\n", BASE), f("new.ts", undefined, "n\n", undefined)]);
    expect(r).toEqual({
      ok: true,
      moved: [],
      files: new Map([
        ["new.ts", "n\n"],
        ["x.ts", "A\nb\nc\nd\ne\nf\ng\n"],
      ]),
    });
  });

  it("3-way merges non-overlapping edits onto a moved tree", () => {
    const ours = "A\nb\nc\nd\ne\nf\ng\n";
    const theirs = "a\nb\nc\nd\ne\nf\nG\n";
    const r = rebaseChange([f("x.ts", BASE, ours, theirs)]);
    expect(r.ok).toBe(true);
    if (r.ok) {
      expect(r.files.get("x.ts")).toBe("A\nb\nc\nd\ne\nf\nG\n");
      expect(r.moved).toEqual(["x.ts"]);
    }
  });

  it("accepts a tree that already has the same result, and keeps the tree when the change is a no-op", () => {
    const r = rebaseChange([f("same.ts", BASE, "z\n", "z\n"), f("noop.ts", BASE, BASE, "moved\n")]);
    expect(r).toMatchObject({ ok: true, moved: ["same.ts"] });
    if (r.ok) {
      expect(r.files.get("noop.ts")).toBe("moved\n");
    }
  });

  it("reports overlapping edits with both sides, and offers a partial rebase", () => {
    const r = rebaseChange([
      f("clash.ts", BASE, "a\nOURS\nc\nd\ne\nf\ng\n", "a\nTHEIRS\nc\nd\ne\nf\ng\n"),
      f("fine.ts", BASE, "A\nb\nc\nd\ne\nf\ng\n", BASE),
    ]);
    expect(r.ok).toBe(false);
    if (r.ok) {
      return;
    }
    expect(r.conflicts.map((c) => c.path)).toEqual(["clash.ts"]);
    expect(r.conflicts[0].reason).toMatch(/conflicting edits near line 2/);
    expect(r.conflicts[0].ours).toContain("+OURS");
    expect(r.conflicts[0].theirs).toContain("+THEIRS");
    // The author's worktree gets the merged file and the tree's version of the clash.
    expect(r.partial.get("fine.ts")).toBe("A\nb\nc\nd\ne\nf\ng\n");
    expect(r.partial.get("clash.ts")).toBe("a\nTHEIRS\nc\nd\ne\nf\ng\n");
    const text = formatConflicts(r.conflicts);
    expect(text).toContain("### clash.ts: conflicting edits near line 2");
    expect(text).toContain("What landed meanwhile");
  });

  it("refuses add/add, delete/modify, modify/delete, and moved binaries", () => {
    const r = rebaseChange([
      f("addadd.ts", undefined, "mine\n", "theirs\n"),
      f("delmod.ts", BASE, undefined, "changed\n"),
      f("moddel.ts", BASE, "changed\n", undefined),
      f("img.png", "\0old", "\0new", "\0other", true),
    ]);
    expect(r.ok).toBe(false);
    if (!r.ok) {
      expect(r.conflicts.map((c) => [c.path, c.reason])).toEqual([
        ["addadd.ts", "added here, and added differently on the tree"],
        ["delmod.ts", "deleted here, changed on the tree"],
        ["img.png", "binary file changed on the tree since the change was made"],
        ["moddel.ts", "changed here, deleted on the tree"],
      ]);
    }
  });

  it("lands a binary file when the tree has not moved under it", () => {
    const r = rebaseChange([f("img.png", "\0old", "\0new", "\0old", true)]);
    expect(r).toMatchObject({ ok: true, moved: [] });
  });

  it("deletes a file the change deletes when the tree still has the base", () => {
    const r = rebaseChange([f("gone.ts", BASE, undefined, BASE)]);
    expect(r.ok && r.files.has("gone.ts") && r.files.get("gone.ts") === undefined).toBe(true);
  });

  it("is deterministic regardless of input order", () => {
    const files = [f("b.ts", BASE, "B\n", BASE), f("a.ts", BASE, "A\n", BASE)];
    expect(rebaseChange(files)).toEqual(rebaseChange([...files].reverse()));
  });
});
