/**
 * Query classes (docs/mem-impl.md, NEW-11).
 */
import { describe, expect, it } from "vitest";

import { CLASS_FACTORS, classifyQuery, weightsForClass } from "./queryClass.js";

describe("classifyQuery", () => {
  it("a symbol, path, quoted string or error code is exact", () => {
    for (const q of [
      "where is fetchWithRetry called",
      "what does parse_config return",
      "open src/core/llm/index.ts",
      "why does `npm ci` fail",
      'the log says "connection reset by peer"',
      "TS2304 in the build",
      "fix the TimeoutError",
      "config.yaml keys",
    ]) {
      expect(classifyQuery(q), q).toBe("exact");
    }
  });

  it("a plain-word question is conceptual", () => {
    for (const q of ["How do we handle retries in the importer?", "why is the cache so slow", "我们为什么要用这个缓存策略"]) {
      expect(classifyQuery(q), q).toBe("conceptual");
    }
  });

  it("anything else is general", () => {
    for (const q of ["rate limiter", "why?", "deploy steps staging", ""]) {
      expect(classifyQuery(q), q).toBe("general");
    }
  });
});

describe("weightsForClass", () => {
  const base = { lexical: 1, ripgrep: 1, graph: 0.3, tree: 0.3 };

  it("scales the weights in force and leaves general untouched", () => {
    expect(weightsForClass(base, "general")).toEqual(base);
    const exact = weightsForClass(base, "exact");
    expect(exact.ripgrep).toBeGreaterThan(base.ripgrep);
    expect(exact.graph).toBeLessThan(base.graph);
    const conceptual = weightsForClass(base, "conceptual");
    expect(conceptual.graph).toBeGreaterThan(base.graph);
    expect(conceptual.ripgrep).toBeLessThan(base.ripgrep);
  });

  it("no factor moves a weight by more than half", () => {
    for (const f of Object.values(CLASS_FACTORS)) {
      for (const v of Object.values(f)) {
        expect(v).toBeGreaterThanOrEqual(0.5);
        expect(v).toBeLessThanOrEqual(1.5);
      }
    }
  });
});
