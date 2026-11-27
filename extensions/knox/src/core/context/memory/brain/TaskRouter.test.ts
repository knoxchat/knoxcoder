import { describe, expect, it } from "vitest";

import { fitWindowForCall, rerouteForWindow } from "./TaskRouter";

describe("fitWindowForCall", () => {
  it("does not mark rerouted when the larger window has no llm handle", () => {
    const tiny = {
      model: "tiny",
      contextLength: 256,
      completionOptions: { maxTokens: 64 },
    };
    const reroute = rerouteForWindow({
      currentW: 256,
      needed: 2000,
      llm: tiny,
    });
    expect(reroute?.llm).toBeUndefined();

    const fit = fitWindowForCall({
      llm: tiny,
      systemTokens: 150,
      goalTokens: 50,
    });
    expect(fit.rerouted).toBe(false);
    expect(fit.llm).toBe(tiny);
  });

  it("reroutes when fallbackLlm is a real handle", () => {
    const tiny = {
      model: "tiny",
      contextLength: 256,
      completionOptions: { maxTokens: 64 },
    };
    const wide = {
      model: "wide",
      contextLength: 8000,
      completionOptions: { maxTokens: 256 },
    };
    const fit = fitWindowForCall({
      llm: tiny,
      fallbackLlm: wide,
      systemTokens: 150,
      goalTokens: 50,
    });
    expect(fit.rerouted).toBe(true);
    expect(fit.llm).toBe(wide);
  });
});
