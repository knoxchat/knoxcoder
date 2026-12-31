import { describe, expect, it } from "vitest";

import { pathMatchesGlob } from "./ownership";
import { dependsOn, globsMayOverlap, scopeOverlap, unorderedOverlaps } from "./scopeOverlap";
import type { Ticket } from "./types";

describe("globsMayOverlap (ORG-063)", () => {
  const cases: [string, string, boolean][] = [
    ["src/cli.ts", "src/cli.ts", true],
    ["src/cli.ts", "src/server.ts", false],
    ["src/**", "src/cli.ts", true],
    ["src/**", "test/**", false],
    ["src/cli/**", "src/server/**", false],
    ["src/*.ts", "src/cli.ts", true],
    ["src/*.ts", "src/cli.js", false],
    ["src/*.ts", "src/a/b.ts", false],
    ["src/**/*.test.ts", "src/a/b/c.test.ts", true],
    ["src/**/*.test.ts", "test/a.test.ts", false],
    ["**", "anything/at/all", true],
    ["*.md", "docs/guide.md", true], // bare filename globs match at any depth
    ["*.md", "src/a.ts", false],
    ["src/a*.ts", "src/b*.ts", false],
    ["src/a*.ts", "src/*b.ts", true],
    ["src/*.ts", "src/*.js", false],
    ["src/cli", "src/cli/x.ts", false],
  ];
  it.each(cases)("%s ∩ %s → %s", (a, b, expected) => {
    expect(globsMayOverlap(a, b)).toBe(expected);
    expect(globsMayOverlap(b, a)).toBe(expected);
  });

  it("never calls two globs disjoint when a path matches both (soundness corpus)", () => {
    const paths = ["src/cli.ts", "src/a/b.ts", "src/a/b.test.ts", "test/a.test.ts", "docs/x.md", "README.md", "src/ab.ts", "a/b/c/d.ts"];
    const globs = ["src/**", "src/*.ts", "src/a/**", "**/*.test.ts", "*.md", "src/a*.ts", "src/*b.ts", "a/**/d.ts", "test/**", "**", "src/cli.ts"];
    for (const a of globs) {
      for (const b of globs) {
        const shared = paths.some((p) => pathMatchesGlob(p, a) && pathMatchesGlob(p, b));
        if (shared) {
          expect(globsMayOverlap(a, b), `${a} ∩ ${b}`).toBe(true);
        }
      }
    }
  });
});

const t = (id: string, scope: string[], deps: string[] = []): Ticket =>
  ({ id, scope, deps }) as unknown as Ticket;

describe("ticket overlaps", () => {
  it("finds the first overlapping glob pair", () => {
    expect(scopeOverlap(["src/a/**", "docs/**"], ["docs/x.md"])).toEqual(["docs/**", "docs/x.md"]);
    expect(scopeOverlap(["src/a/**"], ["src/b/**"])).toBeUndefined();
  });

  it("ignores pairs ordered by a dependency, even transitively", () => {
    const a = t("KX-1", ["src/**"]);
    const b = t("KX-2", ["src/x.ts"], ["KX-3"]);
    const c = t("KX-3", ["docs/**"], ["KX-1"]);
    const d = t("KX-4", ["src/y.ts"]);
    const byId = new Map([a, b, c, d].map((x) => [x.id, x]));
    expect(dependsOn(b, "KX-1", byId)).toBe(true);
    expect(unorderedOverlaps([a, b, c, d])).toEqual([
      { a: "KX-1", b: "KX-4", globs: ["src/**", "src/y.ts"] },
    ]);
  });
});
