import { describe, expect, it } from "vitest";

import {
  delayMs,
  FixAttemptTracker,
  normalizeDiagnosticAttemptKey,
  waitForEventOrTimeout,
} from "./diagnostics";

describe("normalizeDiagnosticAttemptKey", () => {
  it("maps a raw fs path onto the same key as a file URI", () => {
    expect(normalizeDiagnosticAttemptKey("/tmp/a.ts")).toBe(
      normalizeDiagnosticAttemptKey("file:///tmp/a.ts"),
    );
    expect(normalizeDiagnosticAttemptKey("/tmp/a.ts")).toBe("file:///tmp/a.ts");
    expect(normalizeDiagnosticAttemptKey("C:\\src\\a.ts")).toBe(
      "file:///C:/src/a.ts",
    );
  });

  it("lets resetAttemptCounter hit the same tracker slot as checkAndFix", () => {
    const tracker = new FixAttemptTracker(3);
    tracker.increment(normalizeDiagnosticAttemptKey("file:///tmp/a.ts"));
    expect(tracker.getCount("file:///tmp/a.ts")).toBe(1);
    tracker.reset(normalizeDiagnosticAttemptKey("/tmp/a.ts"));
    expect(tracker.getCount("file:///tmp/a.ts")).toBe(0);
  });
});

describe("waitForEventOrTimeout", () => {
  it("resolves event and honors abort", async () => {
    let fire: (() => void) | undefined;
    const evented = waitForEventOrTimeout({
      timeoutMs: 1_000,
      extraBufferMs: 0,
      subscribe: (cb) => {
        fire = cb;
        return () => undefined;
      },
    });
    fire?.();
    expect(await evented).toBe("event");

    const ac = new AbortController();
    const pending = waitForEventOrTimeout({
      timeoutMs: 1_000,
      abortSignal: ac.signal,
      subscribe: () => () => undefined,
    });
    ac.abort();
    expect(await pending).toBe("aborted");
  });

  it("times out when nothing fires", async () => {
    await expect(
      waitForEventOrTimeout({
        timeoutMs: 5,
        extraBufferMs: 0,
        subscribe: () => () => undefined,
      }),
    ).resolves.toBe("timeout");
  });

  it("delayMs returns aborted when the signal is already aborted", async () => {
    const ac = new AbortController();
    ac.abort();
    expect(await delayMs(50, ac.signal)).toBe("aborted");
  });
});
