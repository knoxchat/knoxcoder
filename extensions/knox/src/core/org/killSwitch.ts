/**
 * Kill switch (ORG-106).
 *
 *  - Pause department: every open epic → `paused`, and every running seat is
 *    aborted. The dispatcher writes a code Handoff for each unfinished
 *    ticket (ORG-060) and nothing escalates. Worktrees stay, so Resume picks
 *    the work up where it stopped.
 *  - Stand down: Pause, wait for the lanes to stop, then discard the
 *    worktree of every ticket still in flight. Its change request is
 *    abandoned (no approval carries over) and the ticket parks `blocked` on
 *    a stand-down memo, so the CEO moves it back to `ready` when wanted. A
 *    ticket mid-land is left alone: the merge queue finishes or restores it
 *    under its own mutex. Needs an explicit confirm.
 */

import type { OrgActionResult } from "../protocol/org";
import { applyCeoAction, type BoardContext } from "./board";
import { ORG_SCHEMA_VERSIONS, type Memo, type TicketState } from "./types";
import { CEO_ACTOR, transitionTicket } from "./workflow";

/** States whose ticket has (or may have) a worktree with unlanded work. */
export const IN_FLIGHT_STATES: readonly TicketState[] = ["in_progress", "changes_requested", "in_review", "approved", "qa", "security_review", "queued"];

export interface KillSwitchPorts {
  /** Abort every running seat session of this window. */
  abortRuns: () => void;
  /** Resolves when the aborted runs have stopped (Handoffs written). */
  waitForRuns?: () => Promise<void>;
  /** Discard one ticket's worktree and branch (idempotent). */
  release?: (ticketId: string) => Promise<void>;
}

export async function pauseDepartment(ctx: BoardContext, ports: Pick<KillSwitchPorts, "abortRuns">): Promise<OrgActionResult> {
  const paused = await applyCeoAction(ctx, { action: "pause" });
  ports.abortRuns();
  return paused;
}

export async function standDown(ctx: BoardContext, ports: KillSwitchPorts, confirm: boolean): Promise<OrgActionResult & { discarded?: string[] }> {
  if (!confirm) {
    return { ok: false, error: "Stand down discards in-flight work; confirm it first.", changed: [] };
  }
  const paused = await pauseDepartment(ctx, ports);
  await ports.waitForRuns?.().catch(() => undefined);
  const now = () => ctx.now?.() ?? Date.now();
  const inFlight = (await ctx.store.list("ticket", { states: IN_FLIGHT_STATES })).rows.sort((a, b) => a.id.localeCompare(b.id, undefined, { numeric: true }));
  const changed = [...paused.changed];
  if (!inFlight.length) {
    return { ok: true, changed, discarded: [] };
  }
  const memo: Memo = {
    schemaVersion: ORG_SCHEMA_VERSIONS.memo as 1,
    id: await ctx.store.nextId("memo"),
    from: "ceo",
    to: { kind: "seat", seat: "head-of-engineering" },
    subject: "Department stood down",
    body: `The CEO stood the department down. Worktrees discarded and change requests abandoned for: ${inFlight.map((t) => t.id).join(", ")}. Move a ticket to ready to start it again from the current tree.`,
    links: inFlight.map((t) => t.id).slice(0, 50),
    createdAt: now(),
  };
  const saved = await ctx.store.put("memo", memo, { actor: "ceo", reason: "stand down" });
  changed.push(saved.id);
  const discarded: string[] = [];
  const errors: string[] = [];
  for (const t of inFlight) {
    try {
      for (const cr of (await ctx.store.list("changeRequest")).rows.filter((c) => c.ticketId === t.id && c.state !== "landed" && c.state !== "abandoned")) {
        await ctx.store.put("changeRequest", { ...cr, state: "abandoned", updatedAt: Math.max(now(), cr.updatedAt) }, { actor: "ceo", reason: "stand down" });
        changed.push(cr.id);
      }
      await ports.release?.(t.id);
      discarded.push(t.id);
      await transitionTicket(ctx.store, ctx.env, { ticketId: t.id, to: "blocked", blockedBy: [saved.id], actor: CEO_ACTOR, reason: "stood down", now: now() });
      changed.push(t.id);
    } catch (error) {
      errors.push(`${t.id}: ${error instanceof Error ? error.message : String(error)}`);
    }
  }
  return { ok: errors.length === 0, ...(errors.length ? { error: errors.join("\n") } : {}), changed, discarded };
}
