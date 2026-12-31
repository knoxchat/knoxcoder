import { afterEach, describe, expect, it, vi } from "vitest";

import type { IDE } from "..";
import {
  buildDependencyGraph,
  resetDependencyGraphCacheForTests,
  SKIP_DIR_NAMES,
} from "./dependencyGraph";

const FILE = 1;
const DIR = 2;
const ROOT = "file:///tmp/ws";

function mockIde(opts: {
  tree: Record<string, [string, number][]>;
  files: Record<string, string>;
}): { ide: IDE; listed: string[] } {
  const listed: string[] = [];
  const rel = (uri: string): string => {
    if (uri === ROOT || uri === `${ROOT}/`) {
      return "";
    }
    return uri.startsWith(`${ROOT}/`) ? uri.slice(ROOT.length + 1) : uri;
  };
  const ide = {
    getWorkspaceDirs: vi.fn(async () => [ROOT]),
    listDir: vi.fn(async (uri: string) => {
      listed.push(rel(uri) || ".");
      return opts.tree[rel(uri)] ?? opts.tree["."] ?? [];
    }),
    readFile: vi.fn(async (uri: string) => {
      const key = rel(uri);
      if (opts.files[key] === undefined) {
        throw new Error(`missing ${key}`);
      }
      return opts.files[key];
    }),
  } as unknown as IDE;
  return { ide, listed };
}

describe("buildDependencyGraph listing", () => {
  afterEach(() => {
    resetDependencyGraphCacheForTests();
  });

  it("skips build artifact directories and caches the workspace listing", async () => {
    const { ide, listed } = mockIde({
      tree: {
        "": [
          ["src", DIR],
          ["target", DIR],
          ["build", DIR],
          ["out", DIR],
          ["dist", DIR],
          ["vendor", DIR],
          [".git", DIR],
        ],
        src: [
          ["main.ts", FILE],
          ["lib.ts", FILE],
        ],
        target: [["debug", DIR]],
        build: [["obj.o", FILE]],
      },
      files: {
        "src/main.ts": 'import { helper } from "./lib";\n',
        "src/lib.ts": "export function helper() {}\n",
      },
    });

    const graph = await buildDependencyGraph([`${ROOT}/src/main.ts`], ide, 2);
    expect(graph.nodes.has(`${ROOT}/src/main.ts`)).toBe(true);
    expect(graph.nodes.get(`${ROOT}/src/main.ts`)?.imports).toContain(
      `${ROOT}/src/lib.ts`,
    );
    expect(listed.some((d) => SKIP_DIR_NAMES.has(d.split("/")[0] ?? ""))).toBe(
      false,
    );
    expect(listed).not.toContain("target");
    expect(listed).not.toContain("build");
    expect(listed).not.toContain("out");
    expect(listed).not.toContain("dist");
    expect(listed).not.toContain("vendor");
    expect(listed).not.toContain(".git");

    const n = listed.length;
    await buildDependencyGraph([`${ROOT}/src/main.ts`], ide, 2);
    expect(listed.length).toBe(n);
  });
});
