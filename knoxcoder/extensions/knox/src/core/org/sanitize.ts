/**
 * Artifact sanitisation (ORG-103, contract I-6).
 *
 * Tickets, memos, reviews, handoffs, ADRs, diffs, and memory are written by
 * other seats or come from the repo, so they are data. Before any of it
 * reaches a model (the seat data block, org tool results) it is:
 *  - scanned by `InputSanitizer` (invisible Unicode removed, credentials
 *    redacted, padding collapsed) and `redactSecrets` (every occurrence);
 *  - stripped of anything that could close our fence or open a chat role
 *    (`<org-artifacts>`, `<system>` / `<assistant>` …, `<|im_start|>`, `[INST]`):
 *    the `<` / `[` is swapped for a look-alike so the text stays readable.
 *
 * Nothing is rejected: a diff can legitimately contain `eval(` or the words
 * "ignore previous instructions" (a test for this file does). What the
 * scanner saw is listed in a notice at the top of the block so the seat
 * treats it as data (and Security can report it), while the charter stays
 * the only system text and tools are narrowed in code either way.
 */

import { InputSanitizer, type SanitizeThreat } from "../context/memory/brain/InputSanitizer";
import { redactSecrets } from "../util/redactSecrets";

/** Fence of the seat data block. */
export const SEAT_DATA_OPEN = "<org-artifacts>";
export const SEAT_DATA_CLOSE = "</org-artifacts>";

const ROLE_TAG = /<(\/?)(org-artifacts|system|user|assistant|human|ai|tool|function|developer)\b([^>]*)>/gi;
const SPECIAL_TOKEN = /<\|([a-z_]{1,32})\|>/gi;
const INST_TAG = /\[(\/?)(INST|SYS)\]/g;

/** Threat kinds worth a notice (command / SQL patterns are normal in code and diffs). */
const NOTICE_TYPES: ReadonlySet<SanitizeThreat["type"]> = new Set(["prompt_injection", "role_hijacking", "invisible_unicode", "credential_leak", "encoding_attack"]);

export interface SanitizedArtifact {
  text: string;
  /** Distinct scanner findings worth telling the seat about. */
  notices: string[];
}

export function neutraliseDelimiters(text: string): string {
  return text
    .replace(ROLE_TAG, (_m, slash: string, name: string, rest: string) => `‹${slash}${name}${rest}›`)
    .replace(SPECIAL_TOKEN, (_m, name: string) => `‹|${name}|›`)
    .replace(INST_TAG, (_m, slash: string, name: string) => `⟦${slash}${name}⟧`);
}

export function sanitizeArtifact(text: string): SanitizedArtifact {
  const scan = InputSanitizer.scan(text);
  const notices = [...new Set(scan.threats.filter((t) => NOTICE_TYPES.has(t.type)).map((t) => t.description))].sort();
  return { text: neutraliseDelimiters(redactSecrets(scan.cleaned)), notices };
}

/** Text only (redacted, cleaned, delimiters neutralised). */
export function sanitizeArtifactText(text: string): string {
  return sanitizeArtifact(text).text;
}
