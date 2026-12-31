/**
 * Slots (docs/mem-impl.md, NEW-03; KMS Part III, φ₄).
 *
 * Which facts are "the same fact" was decided by how many words they share.
 * "This repo uses npm" and "We moved to pnpm" share almost none, so both
 * stayed valid and the model was shown two package managers.
 *
 * A fact about one attribute of one thing carries a slot: a subject and an
 * attribute ("project / package manager"). For a single-valued attribute a
 * new value supersedes the old one, however little text they share. Values
 * of a multi-valued attribute coexist.
 *
 * A slot comes from the model extractor when it names one, or from the rules
 * below for attributes every codebase has exactly one of.
 */

export interface MemorySlot {
  subject: string;
  attribute: string;
  /** True when the attribute has one value at a time. */
  single: boolean;
}

function norm(text: string): string {
  return String(text ?? "")
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, " ")
    .trim()
    .replace(/\s+/g, " ");
}

/** `project/package manager`. '' when the slot is not usable. */
export function slotKey(slot: Pick<MemorySlot, "subject" | "attribute"> | null | undefined): string {
  if (!slot) return "";
  const subject = norm(slot.subject);
  const attribute = norm(slot.attribute);
  if (!subject || !attribute || subject.length > 60 || attribute.length > 60) return "";
  return `${subject}/${attribute}`;
}

/** A slot as a model wrote it, or null when it is not one. */
export function parseSlot(raw: unknown): MemorySlot | null {
  if (!raw || typeof raw !== "object") return null;
  const r = raw as Record<string, unknown>;
  if (typeof r.subject !== "string" || typeof r.attribute !== "string") return null;
  const slot: MemorySlot = { subject: r.subject, attribute: r.attribute, single: r.single !== false };
  return slotKey(slot) ? slot : null;
}

/** A choice was stated: "use X", "switched to X", "X only", "prefer X". */
const CHOOSE =
  "(?:use[sd]?|using|prefer(?:s|red)?|switch(?:ed|ing)?\\s+to|mov(?:e|ed|ing)\\s+to|migrat\\w+\\s+to|standardi[sz]ed?\\s+on|adopt(?:ed|s)?|is|are|run(?:s|ning)?\\s+on|with|only|not)";

interface SlotRule {
  subject: string;
  attribute: string;
  /** The memory names the attribute itself. */
  named?: RegExp;
  /** The memory states a choice among the attribute's well-known values. */
  values?: string;
}

const RULES: SlotRule[] = [
  { subject: "project", attribute: "package manager", named: /\bpackage manager\b/i, values: "pnpm|npm|yarn(?:\\s+berry)?|bun" },
  { subject: "project", attribute: "test framework", named: /\btest(?:ing)?\s+(?:framework|runner)\b/i, values: "vitest|jest|mocha|pytest|unittest|rspec|junit|playwright\\s+test" },
  { subject: "project", attribute: "formatter", named: /\b(?:code\s+)?formatter\b/i, values: "prettier|biome|black|rustfmt|gofmt" },
  { subject: "project", attribute: "linter", named: /\blinter\b/i, values: "eslint|oxlint|ruff|flake8|clippy|pylint" },
  { subject: "project", attribute: "orm", named: /\borm\b|\bquery layer\b/i, values: "prisma|drizzle|typeorm|sequelize|knex|sqlalchemy|diesel" },
  { subject: "project", attribute: "default branch", named: /\bdefault branch\b/i },
  { subject: "project", attribute: "node version", named: /\bnode(?:\.js)?\s+(?:version\s+)?v?\d{2}\b/i },
  { subject: "project", attribute: "python version", named: /\bpython\s+(?:version\s+)?3\.\d{1,2}\b/i },
  { subject: "project", attribute: "indent style", named: /\bindent(?:ation|s|ed)?\b.*\b(?:tabs?|spaces?)\b|\b(?:tabs?|spaces?)\b.*\bindent/i },
  { subject: "project", attribute: "quote style", named: /\b(?:single|double)\s+quotes?\b/i },
  { subject: "user", attribute: "reply language", named: /\b(?:reply|respond|answer|write)\s+(?:to me\s+)?in\s+(?:english|chinese|mandarin|spanish|german|french|japanese)\b|回复请?用|用中文回答/i },
];

/** Categories that state how things are done. A changelog fact about npm is not a choice of package manager. */
const SLOT_CATEGORIES = new Set(["preference", "decision", "workflow", "project_context"]);

/**
 * The slot of a well-known single-valued coding attribute, when the memory
 * states a choice for it. Deliberately narrow: a missed slot leaves the old
 * word-overlap rule in force, a wrong one would close a fact that still holds.
 */
export function detectSlot(category: string, title: string, content: string): MemorySlot | null {
  if (!SLOT_CATEGORIES.has(category)) return null;
  const text = `${title}\n${content}`;
  for (const rule of RULES) {
    const named = rule.named?.test(text) ?? false;
    const chosen = rule.values
      ? new RegExp(`\\b${CHOOSE}\\s+(?:the\\s+)?(?:${rule.values})\\b|\\b(?:${rule.values})\\s+(?:only|not|instead|over|is|for)\\b`, "i").test(text)
      : false;
    if (named || chosen) return { subject: rule.subject, attribute: rule.attribute, single: true };
  }
  return null;
}
