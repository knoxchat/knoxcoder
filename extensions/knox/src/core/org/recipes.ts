/**
 * Recipes as SOPs (ORG-083).
 *
 * A ticket that matches a verified recipe family (`RecipeMatcher`, the same
 * lexical matcher and track-record score math the chat uses) starts with the
 * recipe as the engineer's playbook: a data section listing the verified
 * steps. It is never replayed by the department; exact / ask replay stays
 * the chat's, under its own rules. The seat still edits, the oracle still
 * judges, review and the queue still gate.
 *
 * A recipe that has proven itself (`isSkillEligible`) can become a skill,
 * but only through the CEO: `proposeSkillFromRecipe` files a decision with a
 * `skill.promote` effect, and the registered handler writes the skill on an
 * approve answer.
 */

import fs from "node:fs";
import path from "node:path";

import type { RecipeMatch } from "../context/memory/recipes/RecipeMatcher";
import type { Recipe } from "../context/memory/recipes/types";
import { buildSkillFromRecipe, isSkillEligible } from "../context/memory/recipes/skillFromRecipe";
import { writeSkillProposal } from "../context/memory/recipes/skillWrite";
import type { Department } from "./department";
import { registerDecisionEffect } from "./decisionEffects";
import { literalScopeFiles, ticketMemoryQuery } from "./memory";
import { ORG_SCHEMA_VERSIONS, type DecisionRequest, type Ticket } from "./types";

export interface OrgRecipePort {
  /** Verified matches for the text, best first. */
  match(input: { message: string; paths: readonly string[] }): Promise<RecipeMatch[]>;
  /** One recipe by id (skill promotion). */
  get?(id: string): Promise<Recipe | undefined>;
  /** This project's verified recipes (ORG-144 team bundle export). */
  listVerified?(): Promise<Recipe[]>;
}

/** The playbook section for a ticket, or undefined when no verified family matches. */
export async function playbookFor(
  port: OrgRecipePort | undefined,
  ticket: Pick<Ticket, "title" | "description" | "acceptance" | "scope">,
): Promise<{ section: { title: string; body: string }; match: RecipeMatch } | undefined> {
  if (!port) {
    return undefined;
  }
  try {
    const [match] = await port.match({ message: ticketMemoryQuery(ticket), paths: literalScopeFiles(ticket.scope) });
    if (!match || match.recipe.status !== "verified") {
      return undefined;
    }
    return { match, section: { title: `Playbook: ${match.recipe.title}`.slice(0, 200), body: formatPlaybook(match) } };
  } catch {
    return undefined;
  }
}

export function formatPlaybook(match: RecipeMatch): string {
  const r = match.recipe;
  const steps = r.steps.map((s, i) => {
    const what = s.kind === "command" || s.command ? `run \`${s.command ?? ""}\`` : `${s.kind}${s.path ? ` ${s.path}` : ""}`;
    return `${i + 1}. ${what}`;
  });
  return [
    `Verified work this ticket resembles (recipe ${r.id.slice(0, 12)}, score ${match.score}; ${match.why}).`,
    `Track record: ${r.stats.ok} ok, ${r.stats.reverted} reverted, ${r.stats.failedVerify} failed verifies.`,
    r.oracle ? `It was verified by: ${r.oracle.kind}${r.oracle.command ? ` \`${r.oracle.command}\`` : ""}.` : undefined,
    "Steps:",
    ...steps,
    "Use it as a playbook, not a script: adapt every step to this ticket and its scope. Nothing is replayed for you.",
  ]
    .filter(Boolean)
    .join("\n");
}

/** File a CEO decision to turn an eligible recipe into a skill. Undefined when the recipe is not eligible. */
export async function proposeSkillFromRecipe(
  dep: Pick<Department, "store" | "now">,
  recipe: Recipe,
  input: { from: string; reason?: string },
): Promise<DecisionRequest | undefined> {
  const proposal = buildSkillFromRecipe(recipe);
  if (!proposal || !isSkillEligible(recipe)) {
    return undefined;
  }
  const open = (await dep.store.list("decision", { states: ["open"] })).rows.find(
    (d) => d.effect?.kind === "skill.promote" && d.effect.ref === recipe.id,
  );
  if (open) {
    return open;
  }
  const decision: DecisionRequest = {
    schemaVersion: ORG_SCHEMA_VERSIONS.decision as 1,
    id: await dep.store.nextId("decision"),
    from: input.from,
    question: `Make the verified workflow "${recipe.title}" a skill named ${proposal.name}? ${input.reason ?? ""}`.trim().slice(0, 2_000),
    options: [
      { id: "approve", label: `Add skill ${proposal.name}`.slice(0, 200), consequence: "Written to ~/.knoxcoder/skills; every agent can load it." },
      { id: "decline", label: "Keep it as a recipe" },
    ],
    recommendation: "approve",
    blocking: [],
    effect: { kind: "skill.promote", ref: recipe.id, data: { name: proposal.name } },
    state: "open",
    createdAt: dep.now(),
  };
  return dep.store.put("decision", decision, { actor: input.from, reason: "skill proposal" });
}

/**
 * The `skill.promote` handler: re-check eligibility at approval time (the
 * recipe may have been reverted since), then write the skill. Never
 * overwrites an existing skill.
 */
export function registerSkillPromotion(options: { recipes: Pick<OrgRecipePort, "get">; skillsDir: string }): () => void {
  return registerDecisionEffect("skill.promote", async (_ctx, effect) => {
    const recipe = await options.recipes.get?.(effect.ref);
    if (!recipe) {
      return { ok: false, message: `recipe ${effect.ref.slice(0, 12)} no longer exists` };
    }
    const proposal = buildSkillFromRecipe(recipe);
    if (!proposal) {
      return { ok: false, message: `recipe ${effect.ref.slice(0, 12)} is no longer eligible (reverted or failed since)` };
    }
    fs.mkdirSync(options.skillsDir, { recursive: true });
    const written = writeSkillProposal(proposal, options.skillsDir);
    return written.ok
      ? { ok: true, message: `Skill ${proposal.name} written to ${path.relative(path.dirname(options.skillsDir), written.path)}` }
      : { ok: false, message: `skill ${proposal.name} not written: ${written.reason}${"detail" in written && written.detail ? ` (${written.detail})` : ""}` };
  });
}

/** The recipe store in the Memory Brain, loaded lazily. */
export function createBrainRecipePort(workspaceDir: string): OrgRecipePort {
  const store = async () => {
    const [{ BrainStore }, { RecipeStore }] = await Promise.all([
      import("../context/memory/brain/BrainStore.js"),
      import("../context/memory/recipes/RecipeStore.js"),
    ]);
    return new RecipeStore(await BrainStore.get());
  };
  const projectId = async () => (await import("../context/memory/brain/projectScope.js")).hashProjectId(workspaceDir);
  return {
    async match({ message, paths }) {
      const { matchRecipesFromChannel } = await import("../context/memory/recipes/RecipeMatcher.js");
      return matchRecipesFromChannel(await store(), { message, projectId: await projectId(), openPaths: paths, limit: 1 });
    },
    async get(id) {
      return (await (await store()).get(id)) ?? undefined;
    },
    async listVerified() {
      return (await store()).list({ projectId: await projectId(), status: "verified", limit: 500 });
    },
  };
}
