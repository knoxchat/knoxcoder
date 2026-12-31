/**
 * What this turn's own verification says about it (docs/mem-impl.md, FIX-40).
 *
 * The agent records a structured verdict for every build and test it runs
 * (`SoulEvent.oracle`, MC-13). Memory attribution used to ignore them and
 * guess the outcome from tool names and from the wording of the answer.
 *
 * Rules:
 *   - only build and test verdicts count. A clean LSP pass says the file
 *     parses, not that the change works; a `user` verdict is the next turn's.
 *   - the last verdict of the turn decides: fail, fix, pass is a pass.
 *   - no verdict means unknown (undefined), never a pass.
 */
import type { SoulEvent } from "./types.js";

export interface SoulTurnOutcome {
  /** true = the last build/test of the turn passed, false = it failed. */
  turnSucceeded?: boolean;
  /** The user corrected the agent during the turn. */
  userCorrected?: boolean;
}

export function soulTurnOutcome(
  events: ReadonlyArray<SoulEvent & { episodicId?: number }>,
  /** Events with an episodic id at or below this belong to earlier turns. */
  afterEpisodicId = 0,
): SoulTurnOutcome {
  const out: SoulTurnOutcome = {};
  for (const event of events) {
    if (afterEpisodicId > 0 && (event.episodicId ?? 0) <= afterEpisodicId) continue;
    if (event.kind === "user_correction") {
      out.userCorrected = true;
      continue;
    }
    if (event.kind === "build:pass") {
      out.turnSucceeded = true;
      continue;
    }
    if (event.kind === "build:fail") {
      out.turnSucceeded = false;
      continue;
    }
    const oracle = event.oracle;
    if (oracle && (oracle.kind === "build" || oracle.kind === "test")) {
      out.turnSucceeded = oracle.passed;
    }
  }
  return out;
}
