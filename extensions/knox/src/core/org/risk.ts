/**
 * Risk levels by rule (ORG-024). Never a model.
 *
 *  L0 trivial      typo, comment, doc wording       → today's single turn
 *  L1 normal       a fix in one module              → ticket, review, QA, land
 *  L2 significant  a feature, several modules       → + PM acceptance
 *  L3 critical     auth, sandbox, migrations, deps, → + RFC, security sign-off
 *                  CI, secrets, public API
 *
 * Inputs are whatever is known at the time: the CEO's sentence at intake,
 * a ticket's scope at planning, the real diff at review. The level only
 * ever comes from these rules; callers take the max of the levels they see
 * (`maxRisk`), so new evidence can raise a level but never lower it.
 *
 * Lexical and deterministic (contract I-1, I-7).
 */

import { pathMatchesGlob } from "./ownership";
import { RISK_LEVELS, type RiskLevel } from "./types";

export interface RiskInput {
  /** CEO request, or ticket title + description. */
  text?: string;
  /** Scope globs or changed files (workspace-relative). */
  paths?: readonly string[];
  diff?: { files: number; added: number; removed: number };
  newDependencies?: number;
  /** Command-guard denials / asks seen while the work ran. */
  commandGuardHits?: number;
  secretHits?: number;
  /** Exported / `pub` items changed (ORG-110 API rules). */
  publicApiChange?: boolean;
  /** `OrgChart.riskyPaths` (presets + org.yaml). */
  riskyPaths: readonly string[];
}

export interface RiskAssessment {
  level: RiskLevel;
  /** Why, one line per rule that fired, for the ticket card and the audit log. */
  reasons: string[];
  /** A rule asked for a Security Officer sign-off (ORG-100). */
  securityRequired: boolean;
}

/** Words that make a request critical on their own. */
const L3_TEXT: readonly [RegExp, string][] = [
  [/\b(auth(?:entication|orization|n|z)?|oauth|log ?in|sign[- ]?in|passwords?|session tokens?|jwt)\b/i, "touches authentication"],
  [/\b(sandbox(?:ing|ed)?|permissions?|access control|acl|privilege|command ?guard|tool ?policy)\b/i, "touches permissions or the sandbox"],
  [/\b(secrets?|credentials?|api[- ]?keys?|private keys?|tokens? (?:storage|leak))\b/i, "touches secrets"],
  [/\b(migrations?|migrate (?:the )?(?:db|database|schema|data)|schema change|drop (?:table|column))\b/i, "data migration"],
  [/\b(public api|breaking change|semver major|exported api)\b/i, "public API change"],
  [/\b(ci|github actions|workflows?\.ya?ml|pipeline config|release pipeline)\b/i, "CI configuration"],
  [/\b(dependenc(?:y|ies)|upgrade \S+ to|bump \S+|add (?:a |the )?(?:npm|cargo|pip) (?:package|crate)|new package)\b/i, "dependency change"],
];

/** A request that names one of these is a change of more than one place. */
const L2_TEXT = /\b(feature|implement|introduce|support for|new (?:command|endpoint|view|page|screen|module|service)|refactor|redesign|rewrite|across|multi-?module|end[- ]to[- ]end)\b/i;

/** Trivial asks (L0) when nothing else fires. */
const L0_TEXT = /\b(typos?|spelling|misspell\w*|rename|comments?|docstrings?|whitespace|indent\w*|format(?:ting)?|lint(?:ing)?|wording|grammar|punctuation)\b/i;

const DOC_PATH = /(?:^|\/)(?:docs?\/|README|CHANGELOG|LICENSE)|\.(?:md|mdx|rst|txt)$/i;
const TEST_DIR = /(?:^|\/)(?:test|tests|__tests__|spec|testdata)(?:\/|$)|\.(?:test|spec)\.[^/]+$/i;

/** Diff size thresholds for L2. */
export const L2_DIFF_FILES = 8;
export const L2_DIFF_LINES = 400;
/** Text longer than this is not "trivial", however it is worded. */
const L0_MAX_TEXT = 200;

export function riskRank(level: RiskLevel): number {
  return RISK_LEVELS.indexOf(level);
}

export function maxRisk(...levels: (RiskLevel | undefined)[]): RiskLevel {
  let best: RiskLevel = "L0";
  for (const level of levels) {
    if (level && riskRank(level) > riskRank(best)) {
      best = level;
    }
  }
  return best;
}

function topDir(p: string): string {
  const clean = p.replace(/^\.\/+/, "");
  const i = clean.indexOf("/");
  return i < 0 ? "." : clean.slice(0, i);
}

/** Glob vs glob is not decidable lexically; test the scope's literal stem too. */
function pathIsRisky(p: string, risky: readonly string[]): string | undefined {
  const literal = p.replace(/\/?\*\*.*$/, "").replace(/\*.*$/, "");
  for (const glob of risky) {
    if (pathMatchesGlob(p, glob) || (literal && literal !== p && pathMatchesGlob(`${literal}/x`, glob))) {
      return glob;
    }
  }
  return undefined;
}

export function assessRisk(input: RiskInput): RiskAssessment {
  const reasons: string[] = [];
  let l3 = false;
  let l2 = false;
  const text = (input.text ?? "").trim();
  const paths = [...new Set((input.paths ?? []).map((p) => p.trim()).filter(Boolean))];

  for (const p of paths) {
    const glob = pathIsRisky(p, input.riskyPaths);
    if (glob) {
      l3 = true;
      reasons.push(`${p} matches risky path ${glob}`);
    }
  }
  for (const [re, why] of L3_TEXT) {
    if (re.test(text)) {
      l3 = true;
      reasons.push(`request ${why}`);
    }
  }
  if ((input.secretHits ?? 0) > 0) {
    l3 = true;
    reasons.push(`${input.secretHits} secret-scan hit(s)`);
  }
  if ((input.commandGuardHits ?? 0) > 0) {
    l3 = true;
    reasons.push(`${input.commandGuardHits} command-guard hit(s) during the work`);
  }
  if ((input.newDependencies ?? 0) > 0) {
    l3 = true;
    reasons.push(`${input.newDependencies} new or upgraded dependenc(ies)`);
  }
  if (input.publicApiChange) {
    l3 = true;
    reasons.push("public API changed");
  }

  if (L2_TEXT.test(text)) {
    l2 = true;
    reasons.push("request names a feature or multi-module change");
  }
  const productDirs = new Set(paths.filter((p) => !TEST_DIR.test(p) && !DOC_PATH.test(p)).map(topDir));
  if (productDirs.size >= 2) {
    l2 = true;
    reasons.push(`spans ${productDirs.size} top-level directories`);
  }
  if (input.diff) {
    const lines = input.diff.added + input.diff.removed;
    if (input.diff.files > L2_DIFF_FILES || lines > L2_DIFF_LINES) {
      l2 = true;
      reasons.push(`diff is ${input.diff.files} files / ${lines} lines`);
    }
  }

  if (l3) {
    return { level: "L3", reasons, securityRequired: true };
  }
  if (l2) {
    return { level: "L2", reasons, securityRequired: false };
  }
  const docsOnly = paths.length > 0 && paths.every((p) => DOC_PATH.test(p));
  const smallDiff = !input.diff || input.diff.added + input.diff.removed <= 20;
  const trivialText = text.length > 0 && text.length <= L0_MAX_TEXT && L0_TEXT.test(text);
  if ((trivialText && (paths.length === 0 || docsOnly) && smallDiff) || (docsOnly && smallDiff && !text)) {
    reasons.push(trivialText ? "trivial request" : "docs-only change");
    return { level: "L0", reasons, securityRequired: false };
  }
  reasons.push("normal change");
  return { level: "L1", reasons, securityRequired: false };
}
