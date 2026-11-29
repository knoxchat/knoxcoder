/**
 * Lexical search over org artifacts (ORG-003). FTS5 `unicode61` + BM25.
 * No embeddings, vector index, or neural rerank (contract I-1).
 *
 * Index text adds two expansions so plain words find code-ish text:
 *  - CJK runs get overlapping bigrams (`brain/cjkFts.ts`), so 迁移 matches
 *    inside 每个迁移都要写.
 *  - camelCase / PascalCase identifiers get their parts, so `queue` finds
 *    `mergeQueue`. (`snake_case`, `kebab-case`, and paths already split.)
 * Trigram was considered and dropped: it cannot match a 2-character CJK term.
 */

import { cjkIndexTokens, CJK_RUN, isCjkToken } from "../../context/memory/brain/cjkFts.js";
import type { OrgRow, OrgRowKind } from "../types";

const CAMEL_RE = /\b[A-Za-z][a-z0-9]*(?:[A-Z][a-z0-9]*)+\b/g;
const MAX_INDEX_CHARS = 64_000;
const MAX_QUERY_TERMS = 32;

function camelParts(text: string): string[] {
  const out: string[] = [];
  for (const word of text.match(CAMEL_RE) ?? []) {
    const parts = word.split(/(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])/);
    if (parts.length > 1) {
      out.push(...parts);
    }
  }
  return out;
}

/** Text as stored in `org_fts.text`: source plus CJK bigrams and identifier parts. */
export function orgIndexText(text: string): string {
  const src = text.slice(0, MAX_INDEX_CHARS);
  const extra = [...cjkIndexTokens(src), ...camelParts(src)];
  return extra.length ? `${src}\n${extra.join(" ")}` : src;
}

/**
 * MATCH expression for a free-text query, or undefined when it has no
 * searchable term. Every term is quoted, so user text can never inject FTS
 * syntax. Terms are OR-ed and BM25 ranks; latin terms match as prefixes.
 */
export function orgMatchQuery(query: string): string | undefined {
  const terms = new Set<string>();
  const add = (t: string) => {
    if (terms.size < MAX_QUERY_TERMS) {
      terms.add(t);
    }
  };
  const withoutCjk = query.replace(CJK_RUN, (run) => {
    if (run.length === 1) {
      add(`"${run}"`);
    }
    for (const bigram of cjkIndexTokens(run)) {
      add(`"${bigram}"`);
    }
    return " ";
  });
  for (const word of withoutCjk.toLowerCase().match(/[\p{L}\p{N}]+/gu) ?? []) {
    if (!isCjkToken(word)) {
      add(`"${word}"*`);
    }
  }
  return terms.size ? [...terms].join(" OR ") : undefined;
}

const join = (...parts: (string | undefined | false)[]) =>
  parts.filter((p): p is string => typeof p === "string" && p.length > 0).join("\n");

/** Human text of a row worth searching. Kinds with no prose return "". */
export function orgSearchableText<K extends OrgRowKind>(kind: K, row: OrgRow<K>): string {
  switch (kind) {
    case "epic": {
      const r = row as OrgRow<"epic">;
      return join(r.title, r.intent, r.successMetric);
    }
    case "ticket": {
      const r = row as OrgRow<"ticket">;
      return join(r.title, r.description, ...r.acceptance.map((ac) => ac.text), ...r.scope);
    }
    case "rfc": {
      const r = row as OrgRow<"rfc">;
      return join(
        r.title,
        r.problem,
        ...r.options.flatMap((o) => [o.title, o.summary]),
        r.decision,
        r.consequences,
        ...(r.interfaces ?? []),
      );
    }
    case "review": {
      const r = row as OrgRow<"review">;
      return join(...r.findings.flatMap((f) => [f.file, f.message]));
    }
    case "memo": {
      const r = row as OrgRow<"memo">;
      return join(r.subject, r.body);
    }
    case "decision": {
      const r = row as OrgRow<"decision">;
      return join(r.question, ...r.options.flatMap((o) => [o.label, o.consequence]), r.answer?.text);
    }
    case "handoff": {
      const r = row as OrgRow<"handoff">;
      return join(r.stateOfWork, r.nextStep, ...r.gotchas);
    }
    case "incident": {
      const r = row as OrgRow<"incident">;
      return join(r.trigger, ...r.timeline.map((e) => e.summary), r.postmortem?.rootCause);
    }
    case "testReport": {
      const r = row as OrgRow<"testReport">;
      return join(...r.runs.map((run) => run.command), ...r.newTests);
    }
    case "scopeChange": {
      const r = row as OrgRow<"scopeChange">;
      return join(r.reason, r.note, ...r.paths);
    }
    case "roadmap": {
      const r = row as OrgRow<"roadmap">;
      return join(r.title, r.goal, ...r.milestones.map((m) => m.title), ...r.items.flatMap((i) => [i.title, i.intent]));
    }
    case "team": {
      const r = row as OrgRow<"team">;
      return join(r.name, ...r.ownedPaths);
    }
    default:
      return "";
  }
}
