/** ORG-188 / ORG-189 — trees and their change text, against real folders and real `git apply`. */
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import fsp from "node:fs/promises";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { exactText, treePatch } from "./treeDiff";
import { inSparse, isTreePath, manifestHash, TreeStore, type TreeCipher } from "./treeStore";

let tmp: string;
let user: string;
let store: TreeStore;

beforeEach(() => {
  tmp = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "knox-trees-")));
  user = path.join(tmp, "user");
  fs.mkdirSync(user);
  store = new TreeStore(path.join(tmp, "store"));
});
afterEach(() => fs.rmSync(tmp, { recursive: true, force: true }));

function put(root: string, rel: string, data: string | Buffer, mode?: number) {
  const at = path.join(root, rel);
  fs.mkdirSync(path.dirname(at), { recursive: true });
  fs.writeFileSync(at, data);
  if (mode !== undefined) {
    fs.chmodSync(at, mode);
  }
}

/** rel → kind, mode bit, bytes hash, for every path but `.git`. */
function listing(root: string, dir = ""): Record<string, string> {
  const out: Record<string, string> = {};
  for (const e of fs.readdirSync(path.join(root, dir), { withFileTypes: true })) {
    const rel = dir ? `${dir}/${e.name}` : e.name;
    if (e.name === ".git") {
      continue;
    }
    const abs = path.join(root, rel);
    if (e.isDirectory()) {
      Object.assign(out, listing(root, rel));
    } else if (e.isSymbolicLink()) {
      out[rel] = `link ${fs.readlinkSync(abs)}`;
    } else {
      out[rel] = `${fs.statSync(abs).mode & 0o111 ? "x" : "-"} ${createHash("sha256").update(fs.readFileSync(abs)).digest("hex")}`;
    }
  }
  return out;
}

/** Small deterministic generator, so a failure names its seed. */
function rng(seed: number) {
  let s = seed;
  return (n: number) => {
    s = (Math.imul(s, 1103515245) + 12345) & 0x7fffffff;
    return s % n;
  };
}

const NAMES = ["a", "b c", "ünï", "日本", "x.y", "UP", "-dash", "q'uote", "#h", "sp ace b"];
function randomBytes(r: (n: number) => number): Buffer {
  switch (r(6)) {
    case 0:
      return Buffer.alloc(0);
    case 1:
      return Buffer.from(Array.from({ length: 1 + r(300) }, () => r(256)));
    case 2:
      return Buffer.from([0xff, 0xfe, ...Buffer.from("utf16 le", "utf16le")]);
    case 3:
      return Buffer.from(`\ufeffbom\r\ncrlf\r\n`);
    case 4:
      return Buffer.from(Array.from({ length: r(40) }, (_, i) => `line ${i} ${r(9)}`).join("\n"));
    default:
      return Buffer.from(Array.from({ length: 1 + r(40) }, (_, i) => `line ${i} ${r(9)}\n`).join(""));
  }
}
function randomTree(root: string, r: (n: number) => number) {
  for (let i = 0; i < 25; i++) {
    const depth = r(4);
    const rel = [...Array.from({ length: depth }, () => `d${r(3)}`), `${NAMES[r(NAMES.length)]}${r(20)}`].join("/");
    if (!fs.existsSync(path.join(root, rel))) {
      put(root, rel, randomBytes(r), r(4) ? 0o644 : 0o755);
    }
  }
  if (!fs.existsSync(path.join(root, "link"))) {
    fs.symlinkSync("d0", path.join(root, "link"));
  }
}

describe("round trip (ORG-188)", () => {
  it("gives back every byte, mode, and link, over random trees", async () => {
    for (let seed = 1; seed <= 25; seed++) {
      const root = path.join(tmp, `u${seed}`);
      fs.mkdirSync(root);
      randomTree(root, rng(seed));
      const dest = path.join(tmp, `d${seed}`);
      const base = await store.freeze(root);
      await store.checkout(base, dest, { folder: root });
      expect(listing(dest), `seed ${seed}`).toEqual(listing(root));
      expect(await store.changes(base, dest)).toEqual([]);
      // Frozen again from the copy, it is the same tree.
      expect((await store.freeze(dest)).hash).toBe(base.hash);
      expect(store.load(base.hash)?.manifest).toEqual(base.manifest);
    }
  });

  it("is a moment in time: a later save does not reach a checkout", async () => {
    put(user, "a.txt", "1");
    const base = await store.freeze(user);
    put(user, "a.txt", "2");
    await store.checkout(base, path.join(tmp, "d"), { folder: user });
    expect(fs.readFileSync(path.join(tmp, "d/a.txt"), "utf8")).toBe("1");
  });

  it("sees a same-size edit, even right after a freeze", async () => {
    put(user, "a.txt", "one");
    const first = await store.freeze(user);
    put(user, "a.txt", "two");
    expect((await store.freeze(user)).hash).not.toBe(first.hash);
  });

  it("skips unchanged files, and stores their bytes again when they are gone", async () => {
    put(user, "a.txt", "bytes");
    const old = new Date(Date.now() - 60_000);
    fs.utimesSync(path.join(user, "a.txt"), old, old);
    const base = await store.freeze(user);
    const sha = base.manifest.files["a.txt"].sha;
    fs.rmSync(path.join(tmp, "store/objects"), { recursive: true });
    const fresh = new TreeStore(path.join(tmp, "store"));
    expect((await fresh.freeze(user)).hash).toBe(base.hash);
    expect((await fresh.read(sha)).toString()).toBe("bytes");
  });

  it("never leaves a partial tree", async () => {
    put(user, "a.txt", "aaa");
    put(user, "b.txt", "bbb");
    const base = await store.freeze(user);
    const blob = path.join(tmp, "store/objects", base.manifest.files["b.txt"].sha.slice(0, 2), base.manifest.files["b.txt"].sha);
    fs.writeFileSync(blob, "rot");
    const dest = path.join(tmp, "d");
    await expect(store.checkout(base, dest, { folder: user })).rejects.toThrow(/corrupt/);
    expect(fs.existsSync(dest)).toBe(false);
    fs.rmSync(blob);
    await expect(store.checkout(base, dest, { folder: user })).rejects.toThrow(/missing/);
    expect(fs.existsSync(dest)).toBe(false);
    put(user, "c.txt", "c");
    const again = await store.freeze(user);
    put(user, "b.txt", "bbb "); // touched, so it is read again
    put(user, "b.txt", "bbb");
    await store.freeze(user);
    await store.checkout(again, dest, { folder: user });
  });

  it("copies a file too large to store, and refuses when it moved or the change touches it", async () => {
    const small = new TreeStore(path.join(tmp, "s2"), { maxFileBytes: 4 });
    put(user, "big.bin", "123456");
    const base = await small.freeze(user);
    expect(base.manifest.files["big.bin"]).toMatchObject({ disk: true });
    const dest = path.join(tmp, "d");
    await small.checkout(base, dest, { folder: user });
    expect(fs.readFileSync(path.join(dest, "big.bin"), "utf8")).toBe("123456");
    put(dest, "big.bin", "654321");
    await expect(small.changes(base, dest)).rejects.toThrow(/cannot touch it/);
    put(user, "big.bin", "1234567");
    await expect(small.checkout(base, path.join(tmp, "e"), { folder: user })).rejects.toThrow(/changed while/);
  });

  it("holds no way out of the checkout", async () => {
    put(user, "in/a.txt", "a");
    fs.symlinkSync("in/a.txt", path.join(user, "ok"));
    fs.symlinkSync("../secret", path.join(user, "up"));
    fs.symlinkSync(path.join(user, "in"), path.join(user, "abs"));
    const base = await store.freeze(user);
    expect(Object.keys(base.manifest.files)).toEqual(["in/a.txt", "ok"]);
    const dest = path.join(tmp, "d");
    await store.checkout(base, dest, { folder: user });
    fs.symlinkSync("/etc", path.join(dest, "etc"));
    await expect(store.changes(base, dest)).rejects.toThrow(/symlink/);
    fs.rmSync(path.join(dest, "etc"));
    fs.rmSync(path.join(dest, "ok"));
    await expect(store.changes(base, dest)).rejects.toThrow(/symlink/);
    for (const bad of ["../x", "/x", "a/../b", "a//b", ".git/hooks/x", "a/.GIT/x", "C:/x", "a\\b", "a\nb", ""]) {
      expect(isTreePath(bad), bad).toBe(false);
    }
    // A manifest on disk is not trusted either.
    const evil = { version: 1 as const, files: { "../x": { sha: "a".repeat(64), kind: "file" as const, size: 1 } } };
    fs.writeFileSync(path.join(tmp, "store/manifests", `${manifestHash(evil)}.json`), JSON.stringify(evil));
    expect(store.load(manifestHash(evil))).toBeUndefined();
  });

  it("keeps manifests and content private, sealed when encryption is on, and readable after it is turned off", async () => {
    const flip = (b: Uint8Array) => Buffer.concat([Buffer.from("SEAL"), Buffer.from(b).map((x) => x ^ 0x5a)]);
    const open = (b: Uint8Array) => Buffer.from(b.subarray(4)).map((x) => x ^ 0x5a);
    let cipher: TreeCipher | undefined = { seal: flip, open };
    const sealed = new TreeStore(path.join(tmp, "sealed"), { cipher: async () => cipher });
    put(user, "a.txt", "plain words");
    const base = await sealed.freeze(user);
    const sha = base.manifest.files["a.txt"].sha;
    const blob = path.join(tmp, "sealed/objects", sha.slice(0, 2), sha);
    expect(fs.readFileSync(blob).includes("plain words")).toBe(false);
    if (process.platform !== "win32") {
      expect(fs.statSync(blob).mode & 0o777).toBe(0o600);
      expect(fs.statSync(path.join(tmp, "sealed/manifests", `${base.hash}.json`)).mode & 0o777).toBe(0o600);
    }
    cipher = { open };
    expect((await sealed.read(sha)).toString()).toBe("plain words");
    cipher = undefined;
    await expect(sealed.read(sha)).rejects.toThrow(/corrupt/);
    cipher = { open };
    expect((await sealed.read(sha)).toString()).toBe("plain words");
  });

  it("writes content that many files share once", async () => {
    for (let i = 0; i < 64; i++) {
      put(user, `f${i}.txt`, "the same bytes");
    }
    const rename = vi.spyOn(fsp, "rename");
    try {
      const base = await store.freeze(user);
      const blobs = rename.mock.calls.filter(([, to]) => String(to).endsWith(base.manifest.files["f0.txt"].sha));
      expect(blobs).toHaveLength(1);
      await store.checkout(base, path.join(tmp, "d"), { folder: user });
    } finally {
      rename.mockRestore();
    }
  });

  it("stops at the storage cap", async () => {
    put(user, "a.txt", "0123456789");
    await expect(new TreeStore(path.join(tmp, "s3"), { maxStoreBytes: 5 }).freeze(user)).rejects.toThrow(/storage is full/);
  });

  it("GC drops what no kept manifest names", async () => {
    put(user, "a.txt", "a");
    const one = await store.freeze(user);
    put(user, "a.txt", "bb");
    const two = await store.freeze(user);
    expect(await store.gc([two.hash])).toEqual({ manifests: 1, blobs: 1 });
    expect(store.load(one.hash)).toBeUndefined();
    await store.checkout(two, path.join(tmp, "d"), { folder: user });
  });
});

describe("what belongs to a tree", () => {
  const paths = async (root = user) => Object.keys((await store.freeze(root)).manifest.files);

  it("lists what git lists, over nested ignore files", async () => {
    execFileSync("git", ["init", "-q"], { cwd: user });
    put(user, ".gitignore", "*.log\n!keep.log\n/build/\ntmp/*\n!tmp/keep\n**/gen/*.js\nfoo\n\\#odd\n");
    put(user, "sub/.gitignore", "!important.log\n/local\n*.tmp\n");
    put(user, ".git/info/exclude", "excluded.txt\n");
    for (const f of ["a.ts", "x.log", "keep.log", "build/o.js", "sub/build/o.js", "tmp/x", "tmp/keep", "a/gen/x.js", "a/gen/x.ts", "foo", "sub/foo/y", "sub/important.log", "sub/x.log", "sub/local", "sub/deep/local", "sub/a.tmp", "sub/deep/b.tmp", "#odd", "excluded.txt", "sp ace.ts", "日本.ts"]) {
      put(user, f, f);
    }
    put(user, "node_modules/x/index.js", "x");
    const git = execFileSync("git", ["ls-files", "-z", "-o", "--exclude-standard"], { cwd: user, encoding: "utf8" }).split("\0").filter((f) => f && !f.startsWith("node_modules/")).sort();
    expect(await paths()).toEqual(git);
  });

  it("is the same with and without a repository", async () => {
    put(user, ".gitignore", "*.log\n");
    put(user, "a.ts", "a");
    put(user, "b.log", "b");
    const without = await paths();
    execFileSync("git", ["init", "-q"], { cwd: user });
    expect(await paths()).toEqual(without);
    expect(without).toEqual([".gitignore", "a.ts"]);
  });

  it("leaves caches out of a folder with no ignore file, and keeps included paths in an ignored one", async () => {
    put(user, "a.py", "a");
    put(user, "__pycache__/a.pyc", "x");
    expect(await paths()).toEqual(["a.py"]);
    put(user, ".gitignore", "out/\n");
    put(user, "out/kept.js", "k");
    put(user, "out/other.js", "o");
    expect(Object.keys((await store.freeze(user, { include: ["out/kept.js"] })).manifest.files)).toEqual([".gitignore", "__pycache__/a.pyc", "a.py", "out/kept.js"]);
  });

  it("checks out a cone, and a path outside it is not a deletion", async () => {
    for (const f of ["root.txt", "a/one.txt", "a/b/two.txt", "a/c/three.txt", "z/four.txt"]) {
      put(user, f, f);
    }
    const base = await store.freeze(user);
    const dest = path.join(tmp, "d");
    await store.checkout(base, dest, { folder: user, sparse: ["a/b"] });
    expect(Object.keys(listing(dest)).sort()).toEqual(["a/b/two.txt", "a/one.txt", "root.txt"]);
    expect(await store.changes(base, dest, { sparse: ["a/b"] })).toEqual([]);
    expect(inSparse("z/four.txt", ["a/b"])).toBe(false);
  });

  it("a file the change un-ignores or ignores is still judged against the base", async () => {
    put(user, ".gitignore", "x.log\n");
    put(user, "a.ts", "a");
    const base = await store.freeze(user);
    const dest = path.join(tmp, "d");
    await store.checkout(base, dest, { folder: user });
    put(dest, ".gitignore", "x.log\na.ts\n");
    put(dest, "a.ts", "changed");
    expect((await store.changes(base, dest)).map((c) => c.path)).toEqual([".gitignore", "a.ts"]);
  });
});

describe("change text (ORG-189)", () => {
  it("applies with git to exactly the same files, over random changes", async () => {
    for (let seed = 1; seed <= 25; seed++) {
      const r = rng(seed * 7919);
      const root = path.join(tmp, `u${seed}`);
      fs.mkdirSync(root);
      randomTree(root, r);
      const base = await store.freeze(root);
      const dest = path.join(tmp, `d${seed}`);
      await store.checkout(base, dest, { folder: root });
      const textual = (p: string) => exactText(fs.readFileSync(p)) !== undefined;
      for (const rel of Object.keys(base.manifest.files)) {
        const at = path.join(dest, rel);
        if (base.manifest.files[rel].kind === "link" || !textual(at)) {
          continue;
        }
        const roll = r(5);
        if (roll === 0) {
          fs.rmSync(at);
        } else if (roll === 1) {
          const lines = fs.readFileSync(at, "utf8").split("\n");
          lines.splice(r(lines.length), 1 + r(2), "changed", "twice");
          fs.writeFileSync(at, lines.join("\n"));
        } else if (roll === 2) {
          fs.chmodSync(at, fs.statSync(at).mode & 0o111 ? 0o644 : 0o755);
        } else if (roll === 3) {
          const text = fs.readFileSync(at, "utf8");
          fs.writeFileSync(at, text.endsWith("\n") ? text.slice(0, -1) : `${text}\n`);
        }
      }
      put(dest, `new${seed}.txt`, "brand\nnew\n");
      const changes = await store.changes(base, dest);
      const patch = await treePatch(store, changes);
      const file = path.join(tmp, `p${seed}.patch`);
      fs.writeFileSync(file, patch);
      execFileSync("git", ["apply", "--whitespace=nowarn", file], { cwd: root, env: { ...process.env, GIT_CEILING_DIRECTORIES: tmp } });
      expect(listing(root), `seed ${seed}`).toEqual(listing(dest));
      // The header names every changed file, in order.
      expect([...patch.matchAll(/^diff --git a\/(.+) b\/\1$/gm)].map((m) => m[1])).toEqual(changes.map((c) => c.path));
    }
  });

  it("covers binary bytes by hash, so the change hash does too", async () => {
    put(user, "i.png", Buffer.from([0, 1, 2]));
    const base = await store.freeze(user);
    const dest = path.join(tmp, "d");
    await store.checkout(base, dest, { folder: user });
    put(dest, "i.png", Buffer.from([0, 0xff, 2]));
    const one = await treePatch(store, await store.changes(base, dest));
    put(dest, "i.png", Buffer.from([0, 0xfe, 2]));
    const two = await treePatch(store, await store.changes(base, dest));
    expect(one).toContain("Binary files a/i.png and b/i.png differ");
    expect(one).not.toBe(two);
    expect(exactText(Buffer.from([0x61, 0xff]))).toBeUndefined();
    expect(exactText(Buffer.from("\ufeffé"))).toBe("\ufeffé");
  });

  it("shows a huge rewrite whole, and it still applies", async () => {
    put(user, "big.txt", Array.from({ length: 15_000 }, (_, i) => `a${i}\n`).join(""));
    const base = await store.freeze(user);
    const dest = path.join(tmp, "d");
    await store.checkout(base, dest, { folder: user });
    put(dest, "big.txt", Array.from({ length: 15_000 }, (_, i) => `b${i}\n`).join("") + "end");
    const file = path.join(tmp, "p.patch");
    fs.writeFileSync(file, await treePatch(store, await store.changes(base, dest)));
    execFileSync("git", ["apply", file], { cwd: user, env: { ...process.env, GIT_CEILING_DIRECTORIES: tmp } });
    expect(listing(user)).toEqual(listing(dest));
  }, 60_000);
});
