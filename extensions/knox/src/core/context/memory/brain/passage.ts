/**
 * Passages (docs/mem-impl.md, NEW-13; KMS Part VI, "Passage Selection").
 *
 * A long memory was put into the prompt whole: a 6,000-character runbook for
 * a question one paragraph of it answers. The rest crowds out other
 * memories and buries the paragraph that mattered.
 *
 * A memory longer than PASSAGE_MIN_CHARS contributes the passage that holds
 * the most of the question's words: the best unit (a paragraph, or a few
 * lines of a long one), grown with the neighbours that hold more of them up
 * to PASSAGE_MAX_CHARS, and with any neighbour while it is under 300.
 * When no unit holds a word of the question the memory's opening is used.
 * Cut ends are marked with "…" and the entry says the memory is longer, so
 * the model can ask for the rest with the memory tool.
 *
 * Kept whole: pinned memories, verified recipes and workflows (steps must
 * not be cut), and anything at or under the minimum length.
 */
import { contentWords } from "./RetrievalQuery.js";

export const PASSAGE_MIN_CHARS = 1500;
export const PASSAGE_MAX_CHARS = 800;
/** A passage shorter than this takes neighbours even when they add no word of the question. */
export const PASSAGE_CONTEXT_CHARS = 300;

export interface Passage {
  text: string;
  /** Characters of the whole memory. */
  of: number;
  /** Distinct question words the passage holds. */
  hits: number;
}

/** Paragraphs; a paragraph over the passage size is cut at line, then sentence ends. */
export function passageUnits(content: string, max: number = PASSAGE_MAX_CHARS): string[] {
  const units: string[] = [];
  const push = (piece: string) => {
    const text = piece.trim();
    if (!text) return;
    if (text.length <= max) {
      units.push(text);
      return;
    }
    const parts = text.includes("\n") ? text.split(/\n/) : text.split(/(?<=[.!?。！？])\s+/);
    if (parts.length <= 1) {
      for (let i = 0; i < text.length; i += max) units.push(text.slice(i, i + max));
      return;
    }
    let buf = "";
    for (const part of parts) {
      if (buf && buf.length + part.length + 1 > max) {
        push(buf);
        buf = "";
      }
      buf = buf ? `${buf}\n${part}` : part;
    }
    if (buf && buf !== text) push(buf);
    else if (buf) for (let i = 0; i < buf.length; i += max) units.push(buf.slice(i, i + max));
  };
  for (const paragraph of String(content ?? "").split(/\n\s*\n/)) push(paragraph);
  return units;
}

/** The passage of `content` for `query`, or null when the memory is short enough to keep whole. */
export function bestPassage(
  content: string,
  query: string,
  opts: { min?: number; max?: number } = {},
): Passage | null {
  const text = String(content ?? "");
  const min = opts.min ?? PASSAGE_MIN_CHARS;
  const max = opts.max ?? PASSAGE_MAX_CHARS;
  if (text.length <= min) return null;
  const units = passageUnits(text, max);
  if (units.length <= 1) return null;

  const words = [...new Set(contentWords(query))];
  const held = units.map((unit) => {
    const lower = unit.toLowerCase();
    return new Set(words.filter((w) => lower.includes(w)));
  });
  let best = 0;
  for (let i = 1; i < units.length; i++) {
    if (held[i].size > held[best].size) best = i;
  }

  // Grow around the best unit: the side that adds more of the question's
  // words first, the following unit on a tie (an answer follows its heading).
  let lo = best;
  let hi = best;
  let length = units[best].length;
  const got = new Set(held[best]);
  const gain = (i: number) => [...held[i]].filter((w) => !got.has(w)).length;
  for (;;) {
    const canUp = lo > 0 && length + units[lo - 1].length + 2 <= max;
    const canDown = hi < units.length - 1 && length + units[hi + 1].length + 2 <= max;
    if (!canUp && !canDown) break;
    // Past a little context, a neighbour is added only for what it holds.
    const useful = (canUp && gain(lo - 1) > 0) || (canDown && gain(hi + 1) > 0);
    if (!useful && length >= PASSAGE_CONTEXT_CHARS) break;
    const takeDown = canDown && (!canUp || gain(hi + 1) >= gain(lo - 1));
    const next = takeDown ? ++hi : --lo;
    length += units[next].length + 2;
    for (const w of held[next]) got.add(w);
  }
  const body = units.slice(lo, hi + 1).join("\n\n");
  return {
    text: `${lo > 0 ? "… " : ""}${body}${hi < units.length - 1 ? " …" : ""}`,
    of: text.length,
    hits: got.size,
  };
}

/** What the entry says after a passage, so the model knows there is more. */
export function passageNote(passage: Passage): string {
  return ` [passage of a ${passage.of}-character memory; builtin_memory read returns all of it]`;
}
