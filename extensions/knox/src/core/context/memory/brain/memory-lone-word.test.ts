/**
 * One common shared word is weak support on a long question
 * (docs/mem-impl.md, NEW-22 first part; found by the end-to-end eval).
 */
import { describe, expect, it } from "vitest";

import { COMMON_SOFTWARE_TERMS } from "./commonTerms.js";
import { GENERIC_TERMS, LONE_WORD_MIN_TERMS, loneOrdinaryWord } from "./coverage.js";

describe("loneOrdinaryWord", () => {
  const long = LONE_WORD_MIN_TERMS;

  it("one common word is not enough on a question with several specific terms", () => {
    expect(loneOrdinaryWord(["commit"], long)).toBe(true);
    // Generic words beside it add nothing.
    expect(loneOrdinaryWord(["commit", "last"], long)).toBe(true);
    // However it was matched: an expansion term or a synonym is still one word.
    expect(loneOrdinaryWord(["+commit"], long)).toBe(true);
    expect(loneOrdinaryWord(["~commit"], long)).toBe(true);
  });

  it("a short question, a second word, or a word that is not common keeps its share", () => {
    expect(loneOrdinaryWord(["commit"], long - 1)).toBe(false);
    expect(loneOrdinaryWord(["commit", "branch"], long)).toBe(false);
    expect(loneOrdinaryWord(["quokka"], long)).toBe(false);
    expect(loneOrdinaryWord(["err_quokka_lock"], long)).toBe(false);
    expect(loneOrdinaryWord(["47113"], long)).toBe(false);
    expect(loneOrdinaryWord([], long)).toBe(false);
  });

  it("the background list holds no generic term twice and only lower-case words", () => {
    for (const term of COMMON_SOFTWARE_TERMS) {
      expect(term, term).toMatch(/^[a-z]+$/);
      expect(GENERIC_TERMS.has(term), term).toBe(false);
    }
  });
});
