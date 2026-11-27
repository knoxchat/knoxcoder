import { afterEach, describe, expect, it, vi } from "vitest";

import {
  FETCH_MAX_TRIES,
  withExponentialBackoff,
} from "./withExponentialBackoff";

function rateLimitError(): Error {
  const err = new Error("rate limited") as Error & {
    response: { status: number; headers: { get: () => null } };
  };
  err.response = { status: 429, headers: { get: () => null } };
  return err;
}

describe("withExponentialBackoff", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("uses FETCH_MAX_TRIES = 2 so streamRetry is the outer loop", () => {
    expect(FETCH_MAX_TRIES).toBe(2);
  });

  it("retries a 429 once then returns", async () => {
    vi.useFakeTimers();
    let n = 0;
    const pending = withExponentialBackoff(
      async () => {
        n += 1;
        if (n === 1) {
          throw rateLimitError();
        }
        return "ok";
      },
      FETCH_MAX_TRIES,
      0.01,
      () => 0,
    );
    await vi.runAllTimersAsync();
    await expect(pending).resolves.toBe("ok");
    expect(n).toBe(2);
  });

  it("does not retry a non-429 error", async () => {
    await expect(
      withExponentialBackoff(async () => {
        throw new Error("nope");
      }),
    ).rejects.toThrow("nope");
  });
});
