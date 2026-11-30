/**
 * Exact replay in the ticket tree (ORG-187): when a ticket matches a verified
 * recipe exactly, code writes the recipe's verified bytes into the ticket's
 * own tree before any engineer session. Then everything runs as usual:
 * capture, verify, review, QA, security, the merge queue. The user's tree is
 * not touched here, and nothing about it is a shortcut past a gate.
 *
 * It only ever tries once, on a fresh ticket. Drift, a red check, a path the
 * ticket or the assignee may not write, or a recipe that needs a command or
 * slots ends the attempt, the tree goes back to exactly its baseline, and the
 * engineer starts from the playbook.
 */

import { createHash } from "node:crypto";

import type { RecipeMatch } from "../context/memory/recipes/RecipeMatcher";
import { detectDrift, planReplay } from "../context/memory/recipes/replayer";
import type { Recipe } from "../context/memory/recipes/types";
import { localPathToUri } from "../util/pathToUri";
import { staffedSeat, type Department } from "./department";
import { ticketMemoryQuery } from "./memory";
import { checkSeatWrite, isSeatProtectedPath } from "./policy";
import { pathMatchesGlob } from "./ownership";
import type { VerifyResult } from "./ports";
import type { Ticket } from "./types";
import type { CapturedChange, TicketWorktree } from "./worktrees";

export type TicketReplay =
  | { kind: "applied"; recipeId: string; change: CapturedChange; verify: VerifyResult }
  | { kind: "skipped"; reason: string }
  /** It was written, did not hold, and was taken back. */
  | { kind: "discarded"; reason: string; worktree: TicketWorktree };

const sameText = (s: string) => s.replace(/\s+/g, " ").trim().toLowerCase();

/** The reason this recipe cannot be replayed for this ticket, or undefined. */
export function ticketReplayProblem(recipe: Recipe, match: Pick<RecipeMatch, "reason">, ticket: Ticket): string | undefined {
  // The fingerprint folds names and numbers away ("Button" / "Card"), and these
  // bytes are written as they are: only the very same request will do.
  if (match.reason !== "fingerprint_exact" || sameText(ticketMemoryQuery(ticket)) !== sameText(recipe.intentText)) {
    return "not an exact match";
  }
  const plan = planReplay(recipe);
  if (!plan.ok) {
    return plan.reason;
  }
  if (recipe.slots.length) {
    return "the recipe has slots to fill";
  }
  if (recipe.steps.some((s) => s.kind === "command")) {
    return "the recipe runs commands";
  }
  const outside = recipe.steps.find((s) => isSeatProtectedPath(s.path!) || !ticket.scope.some((g) => pathMatchesGlob(s.path!, g)));
  return outside ? `${outside.path} is outside the ticket's scope` : undefined;
}

export async function replayInTicketTree(dep: Department, ticket: Ticket, worktree: TicketWorktree, match: RecipeMatch): Promise<TicketReplay> {
  const { recipe } = match;
  const problem = ticketReplayProblem(recipe, match, ticket) ?? assigneeProblem(dep, ticket, recipe, worktree);
  if (problem) {
    return { kind: "skipped", reason: problem };
  }
  if ((await dep.worktrees.capture(worktree)).files.length) {
    return { kind: "skipped", reason: "the ticket tree already has changes" };
  }
  const read = async (rel: string): Promise<string | undefined> => {
    const uri = localPathToUri(`${worktree.path}/${rel}`);
    return (await worktree.ide.fileExists(uri)) ? worktree.ide.readFile(uri) : undefined;
  };
  const before = new Map<string, string | undefined>();
  const contents = new Map<string, string | undefined>();
  for (const step of recipe.steps) {
    before.set(step.path!, await read(step.path!));
    if (step.kind === "delete_file") {
      contents.set(step.path!, undefined);
      continue;
    }
    const bytes = await dep.recipes?.readBlob?.(step.blobHash!);
    if (bytes === undefined) {
      return { kind: "skipped", reason: `the bytes of ${step.path} are no longer kept` };
    }
    contents.set(step.path!, typeof bytes === "string" ? bytes : Buffer.from(bytes).toString("utf8"));
  }
  const { drifted } = await detectDrift(recipe, async (rel) => {
    const text = before.get(rel);
    return text === undefined ? undefined : createHash("sha256").update(text).digest("hex");
  });
  if (drifted.length) {
    return { kind: "skipped", reason: `changed since it was captured: ${drifted.join(", ")}` };
  }
  const write = async (files: ReadonlyMap<string, string | undefined>) => {
    for (const [rel, text] of files) {
      const uri = localPathToUri(`${worktree.path}/${rel}`);
      if (text !== undefined) {
        await worktree.ide.writeFile(uri, text);
      } else if (await worktree.ide.fileExists(uri)) {
        if (!worktree.ide.removeFile) {
          throw new Error("this editor cannot delete files");
        }
        await worktree.ide.removeFile(uri);
      }
    }
  };
  const discard = async (reason: string): Promise<TicketReplay> => {
    await write(before);
    const clean = !(await dep.worktrees.capture(worktree)).files.length;
    return { kind: "discarded", reason, worktree: clean ? worktree : await dep.worktrees.rebase(worktree, new Map()) };
  };
  try {
    await write(contents);
  } catch (error) {
    return discard(`could not write it (${error instanceof Error ? error.message : String(error)})`);
  }
  const change = await dep.worktrees.capture(worktree);
  if (!change.files.length) {
    return { kind: "skipped", reason: "its result is already on the tree" };
  }
  const verify = await dep.verifier.verify({ root: worktree.path, ide: worktree.ide, purpose: "worktree", note: worktree.warning });
  if (!verify.oracle?.passed) {
    if (verify.oracle) {
      await dep.recipes?.recordReplay?.(recipe.id, "failedVerify").catch(() => undefined);
    }
    return discard(verify.oracle ? "the check is red with it" : "it could not be verified");
  }
  await dep.recipes?.recordReplay?.(recipe.id, "ok").catch(() => undefined);
  return { kind: "applied", recipeId: recipe.id, change, verify };
}

/** The same write policy the assignee's own edits go through. */
function assigneeProblem(dep: Department, ticket: Ticket, recipe: Recipe, worktree: TicketWorktree): string | undefined {
  const ctx = {
    charter: staffedSeat(dep.chart, ticket.assignee!).charter,
    ticket: { id: ticket.id, type: ticket.type, state: ticket.state, scope: ticket.scope },
    roots: [worktree.path],
  };
  for (const step of recipe.steps) {
    const verdict = checkSeatWrite(ctx, `${worktree.path}/${step.path}`);
    if (verdict?.action === "deny") {
      return verdict.reason;
    }
  }
  return undefined;
}
