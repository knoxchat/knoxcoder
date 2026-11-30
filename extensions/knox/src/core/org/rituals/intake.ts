/**
 * Intake ritual (ORG-024): a CEO message in Department mode.
 *
 *  1. `classifyIntake` (pure, rules only): risk level from the text and the
 *     paths it names, plus an optional Jev triage hint.
 *  2. L0 → `fast_path`: the caller runs today's single-agent `runChatTurn`,
 *     unchanged. No store write, no extra model call (contract I-7).
 *  3. L1+ → the Head of Engineering seat names an Epic (title, success
 *     metric); code opens it with the CEO's words quoted as the intent.
 *     Planning (ORG-025) follows.
 *
 * Jev is fail-open and can only *raise* the level (a "hard" hint lifts L0 /
 * L1 to L2). A missing, slow, or throwing hint changes nothing.
 */

import type { Department } from "../department";
import { seatsWithRole } from "../department";
import type { OrgChart } from "../orgChart";
import { assessRisk, maxRisk, type RiskAssessment } from "../risk";
import { ORG_SCHEMA_VERSIONS, type Epic, type RiskLevel } from "../types";

/** Optional triage signal (Jev / System One). Never required, never decisive downward. */
export interface IntakeHint {
  difficulty?: "easy" | "medium" | "hard";
  /**
   * Lowest level to classify at (ORG-140: a roadmap item is an epic by
   * construction, so it asks for at least L1). Like the rest, it only raises.
   */
  minLevel?: RiskLevel;
}

export type IntakeHintSource = IntakeHint | (() => IntakeHint | undefined | Promise<IntakeHint | undefined>);

/** Paths the request names, like `src/cli/main.ts` or `docs/`. */
export function pathsInText(text: string): string[] {
  const out = new Set<string>();
  for (const m of text.matchAll(/(?:^|[\s`'"(])((?:[\w.-]+\/)+[\w.*-]*|[\w-]+\.(?:ts|tsx|js|mjs|rs|go|py|c|h|md|json|ya?ml|toml))(?=$|[\s`'"),:;])/g)) {
    const p = m[1].replace(/^\.\//, "");
    if (!p.startsWith("/") && !p.includes("..") && !/^https?:/.test(p)) {
      out.add(p);
    }
  }
  return [...out].slice(0, 50);
}

async function readHint(source: IntakeHintSource | undefined, timeoutMs: number): Promise<IntakeHint | undefined> {
  if (!source) {
    return undefined;
  }
  try {
    const value = typeof source === "function" ? source() : source;
    const timer = new Promise<undefined>((resolve) => setTimeout(() => resolve(undefined), timeoutMs).unref?.());
    return (await Promise.race([Promise.resolve(value), timer])) ?? undefined;
  } catch {
    return undefined; // fail-open
  }
}

export interface IntakeClassification extends RiskAssessment {
  paths: string[];
  hint?: IntakeHint;
}

/** Rules first; the hint may only raise. Pure apart from reading the hint. */
export async function classifyIntake(
  message: string,
  chart: Pick<OrgChart, "riskyPaths">,
  hint?: IntakeHintSource,
  hintTimeoutMs = 250,
): Promise<IntakeClassification> {
  const paths = pathsInText(message);
  const rules = assessRisk({ text: message, paths, riskyPaths: chart.riskyPaths });
  const h = await readHint(hint, hintTimeoutMs);
  if (h?.difficulty === "hard" && (rules.level === "L0" || rules.level === "L1")) {
    return {
      ...rules,
      level: maxRisk(rules.level, "L2"),
      reasons: [...rules.reasons, "triage hint: hard"],
      paths,
      hint: h,
    };
  }
  if (h?.minLevel && maxRisk(rules.level, h.minLevel) !== rules.level) {
    return { ...rules, level: h.minLevel, reasons: [...rules.reasons, `asked for at least ${h.minLevel}`], paths, hint: h };
  }
  return { ...rules, paths, hint: h };
}

export type IntakeResult =
  | { kind: "fast_path"; classification: IntakeClassification }
  | { kind: "epic"; classification: IntakeClassification; epic: Epic; hoe: string; named: boolean };

function fallbackTitle(message: string): string {
  const first = message.trim().split(/\n/)[0].replace(/\s+/g, " ");
  return (first.length > 120 ? `${first.slice(0, 117)}…` : first) || "Untitled epic";
}

export async function runIntake(
  dep: Department,
  input: { message: string; hint?: IntakeHintSource },
): Promise<IntakeResult> {
  const message = input.message.trim();
  if (!message) {
    throw new Error("intake needs a message");
  }
  const classification = await classifyIntake(message, dep.chart, input.hint);
  if (classification.level === "L0") {
    return { kind: "fast_path", classification };
  }
  const hoe = seatsWithRole(dep.chart, "head-of-engineering")[0];
  if (!hoe) {
    throw new Error("the org chart has no Head of Engineering seat");
  }
  dep.log(`intake: ${classification.level} (${classification.reasons.join("; ")})`);
  const session = await dep.runSeat({
    seatId: hoe.seat.id,
    output: "intake",
    memoryQuery: message,
    task: [
      "The CEO sent the request below. Name the epic: a short title and, if the request implies one, a measurable success metric.",
      `Risk level by rule: ${classification.level} (${classification.reasons.join("; ")}).`,
      "Do not plan tickets; the Product Manager does that next.",
      "",
      "CEO request:",
      message,
    ].join("\n"),
  });
  const now = dep.now();
  const named = session.ok;
  const epic: Epic = {
    schemaVersion: ORG_SCHEMA_VERSIONS.epic as 1,
    id: await dep.store.nextId("epic"),
    // The title is cosmetic: a failed naming session falls back to the CEO's words.
    title: (session.ok ? session.output.title : fallbackTitle(message)).slice(0, 200),
    intent: message.slice(0, 8_000),
    successMetric: session.ok ? session.output.successMetric : undefined,
    state: "open",
    // ORG-152: every epic starts with a cap; the CEO raises it by decision, org.yaml changes the default.
    ...(dep.chart.epicTokens ? { budget: { tokens: dep.chart.epicTokens } } : {}),
    createdAt: now,
    updatedAt: now,
  };
  const saved = await dep.store.put("epic", epic, { actor: hoe.seat.id, reason: `intake ${classification.level}` });
  return { kind: "epic", classification, epic: saved, hoe: hoe.seat.id, named };
}
