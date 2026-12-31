import { describe, expect, it } from "vitest";

import { computeRetryDelayMs } from "./streamRetry";

describe("computeRetryDelayMs", () => {
  const opts = { baseDelayMs: 1000, maxDelayMs: 30_000 };

  it("applies full-range jitter when Retry-After is absent", () => {
    expect(computeRetryDelayMs(1, new Error("boom"), opts, () => 0)).toBe(500);
    expect(computeRetryDelayMs(1, new Error("boom"), opts, () => 1)).toBe(1500);
    expect(computeRetryDelayMs(2, new Error("boom"), opts, () => 0.5)).toBe(
      2000,
    );
  });

  it("honors Retry-After without extra jitter", () => {
    const error = {
      response: { headers: { get: (name: string) => (name === "retry-after" ? "3" : null) } },
    };
    expect(computeRetryDelayMs(1, error, opts, () => 1)).toBe(3000);
  });

  it("caps jittered backoff at maxDelayMs", () => {
    expect(
      computeRetryDelayMs(8, new Error("boom"), { baseDelayMs: 1000, maxDelayMs: 4000 }, () => 1),
    ).toBe(4000);
  });
});
