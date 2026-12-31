/**
 * When a stated fact became true (docs/mem-impl.md, NEW-03; KMS Part III, φ₄).
 *
 * "We moved to pnpm in March" was valid from the day it was typed. A fact
 * that names a past time is valid from the start of that time, resolved
 * against when it was said. A reference to the future is not resolved, and
 * the end of validity is only ever set by a later fact.
 *
 * Narrow on purpose: a time is read only where the text says a state began
 * ("since …", "as of …", "from … on") or reports a change with a time beside
 * it ("moved to … last week"). A date that is merely mentioned ("the 2023
 * audit") changes nothing.
 */

const MONTHS = [
  "january", "february", "march", "april", "may", "june",
  "july", "august", "september", "october", "november", "december",
];
const MONTH = `(${MONTHS.join("|")}|jan|feb|mar|apr|jun|jul|aug|sep|sept|oct|nov|dec)`;
const TIME = `(?:${MONTH}(?:\\s+(\\d{4}))?|(\\d{4})-(\\d{2})(?:-(\\d{2}))?|(yesterday)|last\\s+(week|month|year)|(\\d{1,3})\\s+(day|week|month|year)s?\\s+ago|(\\d{4}))`;
const BEGAN = new RegExp(`\\b(?:since|as of|starting(?:\\s+(?:in|from))?|from)\\s+${TIME}`, "i");
const CHANGED = new RegExp(
  `\\b(?:moved|switched|changed|migrated|started|began|adopted|upgraded|replaced|renamed|introduced)\\b[^.\\n]{0,80}?\\b(?:in|on|at)?\\s*${TIME}`,
  "i",
);

function monthIndex(name: string): number {
  const key = name.toLowerCase().slice(0, 3);
  return MONTHS.findIndex((m) => m.startsWith(key));
}

function fromMatch(m: RegExpMatchArray, now: Date): Date | null {
  const [, month, monthYear, isoYear, isoMonth, isoDay, yesterday, lastUnit, agoN, agoUnit, bareYear] = m;
  const y = now.getUTCFullYear();
  let at: Date | null = null;
  if (month) {
    const index = monthIndex(month);
    if (index < 0) return null;
    // Without a year, the most recent such month that has begun.
    const year = monthYear ? Number(monthYear) : index <= now.getUTCMonth() ? y : y - 1;
    at = new Date(Date.UTC(year, index, 1));
  } else if (isoYear && isoMonth) {
    at = new Date(Date.UTC(Number(isoYear), Number(isoMonth) - 1, isoDay ? Number(isoDay) : 1));
  } else if (yesterday) {
    at = new Date(Date.UTC(y, now.getUTCMonth(), now.getUTCDate() - 1));
  } else if (lastUnit) {
    const unit = lastUnit.toLowerCase();
    if (unit === "week") at = new Date(Date.UTC(y, now.getUTCMonth(), now.getUTCDate() - 7));
    else if (unit === "month") at = new Date(Date.UTC(y, now.getUTCMonth() - 1, 1));
    else at = new Date(Date.UTC(y - 1, 0, 1));
  } else if (agoN && agoUnit) {
    const n = Number(agoN);
    const unit = agoUnit.toLowerCase();
    at = new Date(now.getTime());
    if (unit === "day") at.setUTCDate(at.getUTCDate() - n);
    else if (unit === "week") at.setUTCDate(at.getUTCDate() - 7 * n);
    else if (unit === "month") at.setUTCMonth(at.getUTCMonth() - n);
    else at.setUTCFullYear(at.getUTCFullYear() - n);
  } else if (bareYear) {
    const year = Number(bareYear);
    if (year < 1990 || year > y) return null;
    at = new Date(Date.UTC(year, 0, 1));
  }
  if (!at || Number.isNaN(at.getTime())) return null;
  // The future is not resolved; neither is a time before anything this store could hold.
  if (at.getTime() > now.getTime() || at.getUTCFullYear() < 1990) return null;
  return at;
}

/** The start of the past time a statement says its fact began at, or null. */
export function statedValidFrom(text: string | null | undefined, now: Date = new Date()): Date | null {
  const src = String(text ?? "");
  for (const pattern of [BEGAN, CHANGED]) {
    const match = src.match(pattern);
    if (!match) continue;
    const at = fromMatch(match, now);
    if (at) return at;
  }
  return null;
}

/** `YYYY-MM-DD HH:MM:SS` in UTC, the form sqlite's datetime('now') writes. */
export function sqliteUtc(date: Date): string {
  return date.toISOString().slice(0, 19).replace("T", " ");
}

/**
 * The user's own sentence that says what `paraphrase` says, when there is
 * one: at least `minShare` of the paraphrase's content words in one sentence
 * of the message. Knowledge the user stated is stored in the user's words.
 */
export function userSentenceFor(
  userMessage: string | null | undefined,
  paraphrase: string,
  words: (text: string) => string[],
  minShare = 0.6,
): string | null {
  const wanted = new Set(words(paraphrase));
  if (wanted.size < 2) return null;
  let best: { sentence: string; share: number } | null = null;
  for (const raw of String(userMessage ?? "").split(/(?<=[.!?。！？])\s+|\n+/)) {
    const sentence = raw.trim();
    if (sentence.length < 12 || sentence.length > 400 || sentence.endsWith("?") || sentence.endsWith("？")) continue;
    const has = new Set(words(sentence));
    let hit = 0;
    for (const w of wanted) if (has.has(w)) hit++;
    const share = hit / wanted.size;
    if (share >= minShare && (!best || share > best.share)) best = { sentence, share };
  }
  return best?.sentence ?? null;
}
