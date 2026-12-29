/**
 * Citation verification (docs/mem-impl.md, NEW-19; KMS Part VII, note 49).
 *
 * A cite token in the answer was taken as proof that the memory was used,
 * and a cited memory in a successful turn is credited as helpful. A model
 * can append `[mem:semantic:12]` to a sentence the memory has nothing to do
 * with, and every such cite taught the system that memory 12 helps.
 *
 * A cite of a long-term memory or a past turn counts only when the answer,
 * with its cite tokens removed, shares words with that memory: one word of
 * a short memory, CITE_MIN_SHARED of a longer one. The check is lexical and
 * local; it cannot tell a correct use from a wrong one, only a use from
 * none. An unsupported cite is treated as no cite. Recipe cites are not
 * checked (a recipe is cited by running it, not by quoting it).
 */
import { MEMORY_CITE_RE, type MemoryCite } from "./attribution.js";
import { contentWords } from "./RetrievalQuery.js";

export const CITE_MIN_SHARED = 2;
/** A memory with fewer distinct content words than this needs only one shared word. */
export const CITE_SHORT_MEMORY_WORDS = 4;

export interface CiteCheck {
  verified: MemoryCite[];
  unsupported: MemoryCite[];
}

export function citeIsSupported(answer: string, title: string, content: string): boolean {
  const memory = new Set(contentWords(`${title} ${content}`));
  if (memory.size === 0) return false;
  const stripped = String(answer ?? "").replace(new RegExp(MEMORY_CITE_RE.source, MEMORY_CITE_RE.flags), " ");
  const said = new Set(contentWords(stripped));
  let shared = 0;
  for (const word of memory) if (said.has(word)) shared++;
  return shared >= (memory.size < CITE_SHORT_MEMORY_WORDS ? 1 : CITE_MIN_SHARED);
}

export async function verifyCites(
  answer: string,
  cited: readonly MemoryCite[],
  load: (cite: MemoryCite) => Promise<{ title: string; content: string }>,
): Promise<CiteCheck> {
  const out: CiteCheck = { verified: [], unsupported: [] };
  for (const cite of cited) {
    if (cite.type !== "semantic" && cite.type !== "episodic") {
      out.verified.push(cite);
      continue;
    }
    let text = { title: "", content: "" };
    try {
      text = await load(cite);
    } catch {
      // Unreadable: leave the cite as the model gave it.
      out.verified.push(cite);
      continue;
    }
    // A memory that no longer exists cannot be checked; it is also not credited (no row to credit).
    if (!text.title && !text.content) out.verified.push(cite);
    else if (citeIsSupported(answer, text.title, text.content)) out.verified.push(cite);
    else out.unsupported.push(cite);
  }
  return out;
}
