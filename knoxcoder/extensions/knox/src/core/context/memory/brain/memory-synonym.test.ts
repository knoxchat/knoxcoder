/**
 * REL-16 — Synonym expansion precision.
 */
import { describe, expect, it } from "vitest";

import { expandQuerySynonyms, getSynonymAdditions } from "./EnhancedSemantic.js";

describe("REL-16 synonym expansion", () => {
  it("matches whole tokens only", () => {
    expect(getSynonymAdditions("config")).toEqual(
      expect.arrayContaining(["settings"]),
    );
    expect(getSynonymAdditions("deploy")).toEqual(
      expect.arrayContaining(["release"]),
    );
    expect(getSynonymAdditions("deployed things")).not.toEqual(
      expect.arrayContaining(["release"]),
    );
    expect(getSynonymAdditions("released")).not.toContain("deploy");
  });

  it("expands at most one group and at most 3 synonyms", () => {
    const additions = getSynonymAdditions("fix authentication bug");
    expect(additions).toContain("login");
    expect(additions).not.toContain("error");
    expect(additions.length).toBeLessThanOrEqual(3);
  });

  it("does not expand continuation queries", () => {
    expect(getSynonymAdditions("continue with auth", { continuation: true })).toEqual([]);
    expect(expandQuerySynonyms("config", { continuation: true })).toBe("config");
  });

  it("pairs words that mean the same thing, not words that share a topic (FIX-26)", () => {
    expect(getSynonymAdditions("accessible name for the dialog")).toEqual(
      expect.arrayContaining(["a11y"]),
    );
    expect(getSynonymAdditions("bump the k8s manifests")).toEqual(
      expect.arrayContaining(["kubernetes"]),
    );
    // An invoice is not "cents" and a settings card is not "storybook": those
    // pairs were written for one benchmark query each and are gone.
    expect(getSynonymAdditions("calculate the invoice total with tax")).toEqual([]);
    expect(getSynonymAdditions("build an icon-only close button for the dialog")).toEqual([]);
    expect(getSynonymAdditions("create a settings card with a toggle")).not.toEqual(
      expect.arrayContaining(["design-system"]),
    );
  });

  it("keeps bare settings in the config group", () => {
    // Bare "settings" still means config/preferences, not the UI kit.
    expect(getSynonymAdditions("open settings")).toEqual(
      expect.arrayContaining(["configuration", "preferences"]),
    );
    expect(getSynonymAdditions("open settings")).not.toEqual(
      expect.arrayContaining(["design-system"]),
    );
    // Bare "token" is auth/API, not design-system tokens.
    const authToken = getSynonymAdditions("how should login and token refresh work");
    expect(authToken).not.toContain("design-system");
    expect(authToken).not.toContain("components");
    expect(authToken).not.toContain("storybook");
  });
});
