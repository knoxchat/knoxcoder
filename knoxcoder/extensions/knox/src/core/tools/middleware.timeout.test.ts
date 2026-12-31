import { describe, expect, it } from "vitest";

import type { Tool, ToolExtras } from "..";
import { BuiltInToolNames } from "./builtIn";
import { ToolCallError, ToolCallErrorCode } from "./errors";
import {
  executeToolWithMiddleware,
  resolveToolTimeoutMs,
} from "./middleware";
import {
  DEFAULT_AWAIT_TIMEOUT_MS,
  TOOL_TIMEOUT_SLACK_MS,
} from "./shellJobs";

function namedTool(name: string): Tool {
  return {
    type: "function",
    displayTitle: name,
    readonly: name === BuiltInToolNames.ReadFile,
    group: "test",
    function: {
      name,
      description: "test",
      parameters: {
        type: "object",
        properties: { filepath: { type: "string" } },
      },
    },
  };
}

const extras = {} as ToolExtras;

function hang(): Promise<never> {
  return new Promise(() => {});
}

describe("resolveToolTimeoutMs (HL-14)", () => {
  it("gives await_shell at least the requested wait plus slack", () => {
    const ms = resolveToolTimeoutMs(
      BuiltInToolNames.AwaitShell,
      undefined,
      { timeout_ms: 180_000 },
    );
    expect(ms).toBeGreaterThanOrEqual(180_000);
    expect(ms).toBeGreaterThanOrEqual(DEFAULT_AWAIT_TIMEOUT_MS);
  });

  it("extends past 10 min when the model asks for a longer slice", () => {
    const requested = 1_200_000;
    const ms = resolveToolTimeoutMs(
      BuiltInToolNames.AwaitShell,
      undefined,
      { timeout_ms: requested },
    );
    expect(ms).toBe(requested + TOOL_TIMEOUT_SLACK_MS);
  });

  it("keeps poll (timeout_ms=0) on the base override", () => {
    const ms = resolveToolTimeoutMs(
      BuiltInToolNames.AwaitShell,
      undefined,
      { timeout_ms: 0 },
    );
    expect(ms).toBe(DEFAULT_AWAIT_TIMEOUT_MS);
  });

  it("extends pty_read to the requested wait", () => {
    const ms = resolveToolTimeoutMs(
      BuiltInToolNames.PtyRead,
      undefined,
      { timeout_ms: 60_000 },
    );
    expect(ms).toBeGreaterThanOrEqual(60_000);
  });

  it("gives builtin_build the await-shell budget so test/gate can finish", () => {
    expect(resolveToolTimeoutMs(BuiltInToolNames.Build, undefined)).toBe(
      DEFAULT_AWAIT_TIMEOUT_MS,
    );
  });
});

describe("mutating tool timeout retries", () => {
  const retryOnce = {
    logging: false,
    circuitBreaker: false as const,
    validateArgs: false,
    timeout: { timeoutMs: 30 },
    retry: {
      maxRetries: 3,
      baseDelayMs: 5,
      jitter: false,
    },
  };

  it("does not retry a timed-out write tool", async () => {
    let calls = 0;
    const err = await executeToolWithMiddleware(
      async () => {
        calls += 1;
        return hang();
      },
      namedTool(BuiltInToolNames.EditFile),
      { filepath: "a.ts" },
      extras,
      retryOnce,
    ).catch((error: unknown) => error);
    expect(err).toBeInstanceOf(ToolCallError);
    expect((err as ToolCallError).code).toBe(ToolCallErrorCode.EXECUTION_TIMEOUT);
    expect((err as ToolCallError).retryable).toBe(false);
    expect(calls).toBe(1);
  });

  it("still retries a timed-out readonly tool", async () => {
    let calls = 0;
    const err = await executeToolWithMiddleware(
      async () => {
        calls += 1;
        return hang();
      },
      namedTool(BuiltInToolNames.ReadFile),
      { filepath: "a.ts" },
      extras,
      {
        ...retryOnce,
        retry: { maxRetries: 1, baseDelayMs: 5, jitter: false },
      },
    ).catch((error: unknown) => error);
    expect(err).toBeInstanceOf(ToolCallError);
    expect((err as ToolCallError).code).toBe(ToolCallErrorCode.EXECUTION_TIMEOUT);
    expect((err as ToolCallError).retryable).toBe(true);
    expect(calls).toBe(2);
  });

  it("aborts retry backoff when the signal fires", async () => {
    const controller = new AbortController();
    let calls = 0;
    const pending = executeToolWithMiddleware(
      async () => {
        calls += 1;
        throw new ToolCallError({
          code: ToolCallErrorCode.NETWORK_ERROR,
          message: "net down",
          toolName: BuiltInToolNames.ReadFile,
          retryable: true,
        });
      },
      namedTool(BuiltInToolNames.ReadFile),
      { filepath: "a.ts" },
      { abortSignal: controller.signal } as ToolExtras,
      {
        logging: false,
        circuitBreaker: false as const,
        validateArgs: false,
        timeout: false as const,
        retry: { maxRetries: 5, baseDelayMs: 10_000, jitter: false },
      },
    );
    await new Promise((resolve) => setTimeout(resolve, 20));
    controller.abort();
    const err = await pending.catch((error: unknown) => error);
    expect(err).toBeInstanceOf(ToolCallError);
    expect((err as ToolCallError).code).toBe(ToolCallErrorCode.CANCELLED);
    expect(calls).toBe(1);
  });
});
