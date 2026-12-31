/**
 * Turn-scoped mutable injects / JEV snapshot.
 *
 * Concurrent turns used to share process-global strings (codebase card,
 * rust policy, JEV profile). AsyncLocalStorage isolates one turn; tests
 * that never wrap still use the process fallback.
 */

import { AsyncLocalStorage } from "node:async_hooks";

export interface TurnScopeState {
  codebaseCard: string;
  turnContext: string;
  rustPolicyEnabled: boolean;
  rustUserTask: string;
  serialContext: string;
  lastCompactionResult: unknown;
  /** True after the turn's owner (loop or LLM pre-pass) compacted. */
  compactionRan: boolean;
  /**
   * Guard so `runAgentLoop` can enter a forked store, then clear this so a
   * nested subagent loop forks again instead of mutating the parent.
   */
  enteringLoop: boolean;
  jevUserMessage: string;
  jevConfirmedProfile: unknown;
}

function emptyTurnScope(): TurnScopeState {
  return {
    codebaseCard: "",
    turnContext: "",
    rustPolicyEnabled: false,
    rustUserTask: "",
    serialContext: "",
    lastCompactionResult: null,
    compactionRan: false,
    enteringLoop: false,
    jevUserMessage: "",
    jevConfirmedProfile: undefined,
  };
}

const als = new AsyncLocalStorage<TurnScopeState>();
let fallback = emptyTurnScope();

export function getTurnScope(): TurnScopeState {
  return als.getStore() ?? fallback;
}

export function isInTurnScope(): boolean {
  return als.getStore() !== undefined;
}

export function resetTurnScopeFallbackForTests(): void {
  fallback = emptyTurnScope();
}

export function runWithTurnScope<T>(fn: () => T): T {
  const inherited = als.getStore();
  const next: TurnScopeState = inherited
    ? { ...inherited }
    : { ...fallback };
  return als.run(next, fn);
}

export function runWithTurnScopeAsync<T>(fn: () => Promise<T>): Promise<T> {
  const inherited = als.getStore();
  const next: TurnScopeState = inherited
    ? { ...inherited }
    : { ...fallback };
  return als.run(next, fn);
}

export function runWithTurnScopeAsyncGen<T, TReturn>(
  fn: () => AsyncGenerator<T, TReturn>,
): AsyncGenerator<T, TReturn> {
  const inherited = als.getStore();
  const next: TurnScopeState = inherited
    ? { ...inherited }
    : { ...fallback };
  return als.run(next, fn);
}
