/**
 * Decision effects: what happens when the CEO approves a proposal.
 *
 * The department never changes its own authority, ships a skill, tags a
 * release, or hires a seat by itself. It files a DecisionRequest with an
 * `effect`; the CEO answers in the inbox; only an `approve` answer runs the
 * effect, through a handler registered in code (the host registers the ones
 * that touch disk or git). An unknown kind, or no handler, applies nothing
 * and says so. The outcome is recorded as a memo to the proposing seat.
 */

import type { BoardContext } from "./board";
import { ORG_SCHEMA_VERSIONS, type DecisionEffectKind, type DecisionRequest, type Memo } from "./types";

export interface DecisionEffectOutcome {
  ok: boolean;
  message: string;
  /** Artifacts the effect created or changed. */
  changed?: string[];
}

export type DecisionEffectHandler = (
  ctx: BoardContext,
  effect: NonNullable<DecisionRequest["effect"]>,
  decision: DecisionRequest,
) => Promise<DecisionEffectOutcome>;

const handlers = new Map<DecisionEffectKind, DecisionEffectHandler>();

/**
 * `budget.extend` (ORG-102): raise an epic's token budget by the
 * amount the decision carries. Built in (no disk or git), so it is not
 * cleared with the registered handlers.
 */
const budgetExtend: DecisionEffectHandler = async (ctx, effect) => {
  const tokens = Number(effect.data?.tokens);
  if (!Number.isInteger(tokens) || tokens <= 0) {
    return { ok: false, message: "the proposal carries no token amount" };
  }
  if (effect.ref.startsWith("RM-")) {
    // ORG-140: the roadmap-wide cap.
    const r = await ctx.store.get("roadmap", effect.ref).catch(() => undefined);
    if (!r) {
      return { ok: false, message: `no roadmap ${effect.ref}` };
    }
    const next = (r.budget?.tokens ?? 0) + tokens;
    await ctx.store.put("roadmap", { ...r, budget: { ...(r.budget ?? {}), tokens: next }, updatedAt: Math.max(ctx.now?.() ?? Date.now(), r.updatedAt) }, { actor: "ceo", reason: `budget +${tokens} tokens` });
    return { ok: true, message: `${r.id} budget raised to ${next} tokens`, changed: [r.id] };
  }
  const epic = await ctx.store.get("epic", effect.ref).catch(() => undefined);
  if (!epic) {
    return { ok: false, message: `no epic ${effect.ref}` };
  }
  const next = (epic.budget?.tokens ?? 0) + tokens;
  await ctx.store.put("epic", { ...epic, budget: { ...(epic.budget ?? {}), tokens: next }, updatedAt: ctx.now?.() ?? Date.now() }, { actor: "ceo", reason: `budget +${tokens} tokens` });
  return { ok: true, message: `${epic.id} budget raised to ${next} tokens`, changed: [epic.id] };
};
/** `roadmap.adopt` (ORG-140): the draft roadmap becomes the active one. */
const roadmapAdopt: DecisionEffectHandler = async (ctx, effect) => (await import("./roadmap.js")).adoptRoadmap(ctx, effect.ref);
const BUILTIN: ReadonlyMap<DecisionEffectKind, DecisionEffectHandler> = new Map([
  ["budget.extend", budgetExtend],
  ["roadmap.adopt", roadmapAdopt],
]);

/** Register (or replace) the handler for a kind. Returns an unregister function. */
export function registerDecisionEffect(kind: DecisionEffectKind, handler: DecisionEffectHandler): () => void {
  handlers.set(kind, handler);
  return () => {
    if (handlers.get(kind) === handler) {
      handlers.delete(kind);
    }
  };
}

/** @internal Tests. */
export function resetDecisionEffects(): void {
  handlers.clear();
}

/** Run the effect of an approved decision. Undefined when there is nothing to run. */
export async function applyDecisionEffect(ctx: BoardContext, decision: DecisionRequest): Promise<DecisionEffectOutcome | undefined> {
  if (!decision.effect || decision.answer?.optionId !== "approve") {
    return undefined;
  }
  const handler = handlers.get(decision.effect.kind) ?? BUILTIN.get(decision.effect.kind);
  let outcome: DecisionEffectOutcome;
  if (!handler) {
    outcome = { ok: false, message: `no handler for ${decision.effect.kind} in this build; nothing was applied` };
  } else {
    try {
      outcome = await handler(ctx, decision.effect, decision);
    } catch (error) {
      outcome = { ok: false, message: error instanceof Error ? error.message : String(error) };
    }
  }
  const memo: Memo = {
    schemaVersion: ORG_SCHEMA_VERSIONS.memo as 1,
    id: await ctx.store.nextId("memo"),
    from: "ceo",
    to: { kind: "seat", seat: decision.from === "ceo" ? "head-of-engineering" : decision.from },
    subject: `${decision.id} ${decision.effect.kind}: ${outcome.ok ? "applied" : "not applied"}`.slice(0, 200),
    body: outcome.message.slice(0, 16_000),
    links: [decision.id],
    createdAt: ctx.now?.() ?? Date.now(),
  };
  await ctx.store.put("memo", memo, { actor: "ceo", reason: "decision effect" }).catch(() => undefined);
  return outcome;
}
