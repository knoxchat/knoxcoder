/**
 * ORG-192: speed and disk of checkpoint trees against `git worktree add`.
 * Not part of the suite: KNOX_TREE_BENCH=<scratch dir> npx vitest run … treeBench
 */
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

import { describe, it } from "vitest";

import { TreeStore } from "../../org/trees/treeStore";

const scratch = process.env.KNOX_TREE_BENCH;

const git = (cwd: string, ...args: string[]) => execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@localhost", ...args], { cwd, maxBuffer: 1 << 30, stdio: "pipe" });
const du = (dir: string) => Number(execFileSync("du", ["-sk", dir]).toString().split("\t")[0]);
async function ms(fn: () => unknown): Promise<number> {
  const t = performance.now();
  await fn();
  return Math.round(performance.now() - t);
}
const median = (xs: number[]) => [...xs].sort((a, b) => a - b)[xs.length >> 1];

function synthetic(root: string, count: number, avg: number) {
  const word = "static int knox_fn(struct dev *d, u32 reg) { return readl(d->base + reg); }\n";
  for (let i = 0; i < count; i++) {
    // 15 files to a directory, about the kernel's shape.
    const dir = Math.floor(i / 15);
    const rel = path.join(root, `d${dir % 40}`, `s${dir}`, `f${i}.c`);
    const size = avg / 2 + ((i * 2654435761) >>> 0) % avg;
    fs.mkdirSync(path.dirname(rel), { recursive: true });
    fs.writeFileSync(rel, `// ${i}\n${word.repeat(Math.ceil(size / word.length))}`);
  }
}

async function bench(name: string, root: string, dir: string, reps: number) {
  const store = new TreeStore(path.join(dir, "store"), { maxStoreBytes: 8 * 1024 ** 3 });
  const count = git(root, "ls-files").toString().split("\n").length - 1;
  const first = await ms(() => store.freeze(root));
  await new Promise((r) => setTimeout(r, 2_500));
  await store.freeze(root);
  const gitTimes: number[] = [];
  const freezeTimes: number[] = [];
  const outTimes: number[] = [];
  const captureTimes: number[] = [];
  for (let i = 0; i < reps; i++) {
    const g = path.join(dir, `g${i}`);
    const c = path.join(dir, `c${i}`);
    gitTimes.push(await ms(() => git(root, "worktree", "add", "-q", "--detach", g)));
    let base: Awaited<ReturnType<TreeStore["freeze"]>>;
    freezeTimes.push(await ms(async () => (base = await store.freeze(root))));
    outTimes.push(await ms(() => store.checkout(base, c, { folder: root })));
    fs.writeFileSync(path.join(c, "new.txt"), "x");
    captureTimes.push(await ms(() => store.changes(base, c)));
    git(root, "worktree", "remove", "--force", g);
    fs.rmSync(c, { recursive: true, force: true });
  }
  const second = median(freezeTimes) + median(outTimes);
  fs.appendFileSync(path.join(scratch!, "results.jsonl"), `${JSON.stringify({ name, files: count, firstFreeze: first, gitWorktreeAdd: median(gitTimes), freeze: median(freezeTimes), checkout: median(outTimes), second, ratio: +(second / median(gitTimes)).toFixed(2), capture: median(captureTimes), storeKB: du(path.join(dir, "store")), treeKB: du(path.join(dir, "store", "objects")) })}\n`);
}

describe.skipIf(!scratch)("tree bench (ORG-192)", () => {
  for (const [name, count, avg, reps] of [["small", 200, 4_000, 7], ["large", 10_000, 8_000, 5], ["kernel", 85_000, 14_000, 3]] as const) {
    it(name, async () => {
      const dir = path.join(scratch!, name);
      const root = path.join(dir, "repo");
      fs.mkdirSync(root, { recursive: true });
      synthetic(root, count, avg);
      git(root, "init", "-q");
      git(root, "add", "-A");
      git(root, "commit", "-q", "-m", "init");
      await bench(name, root, dir, reps);
      fs.rmSync(dir, { recursive: true, force: true });
    }, 1_200_000);
  }
});
