/**
 * Timeline channel (docs/mem-impl.md, NEW-10; KMS Part V, "Temporal Recall").
 *
 * "Where did we leave off?" and "what were we doing last time?" name no
 * topic, so every topical channel returns nothing and the prompt held no
 * memory at all. Such a question is about order in time: the answer is the
 * most recent earlier conversations of this project, whatever they were
 * about.
 *
 * When the message asks that (rules below, English and Chinese), the channel
 * returns the TIMELINE_SESSIONS most recent other conversations of the
 * project: title, date, and their stored summary, or their last user turns
 * when no summary was written yet. It runs only for such a message.
 */
import type { DatabaseConnection } from "../../../../util/refreshIndex.js";

export const TIMELINE_SESSIONS = 2;
export const TIMELINE_TURNS = 3;
export const TIMELINE_TURN_CHARS = 200;
export const TIMELINE_SUMMARY_CHARS = 600;

const TIMELINE_PATTERNS: RegExp[] = [
  /\blast time\b/i,
  /\b(?:previous|last|earlier|prior)\s+(?:session|conversation|chat|discussion)\b/i,
  /\bwhere\s+(?:did|were|had)\s+we\s+(?:leave|left|stop|stopped|get to|got to)\b/i,
  /\bleft off\b/i,
  /\bwhat\s+(?:were|was|did)\s+(?:we|i)\s+(?:working on|doing|do|discuss(?:ing)?|talk(?:ing)? about)\b/i,
  /\b(?:pick|picking)\s+(?:it\s+|this\s+)?(?:back\s+)?up\b/i,
  /\bcontinue\s+(?:from\s+|with\s+)?(?:where|yesterday|last|what we)\b/i,
  /\bwhat\s+(?:did|have)\s+we\s+(?:do|done|decide|decided)\s+(?:yesterday|last|so far|recently|before)\b/i,
  /上次|上一次|上回|之前的(?:对话|会话|聊天)|刚才的(?:对话|会话)|继续(?:上次|之前|昨天)|我们(?:昨天|之前)(?:做|聊|讨论)/,
];

/** Does the message ask what happened before, without naming what? */
export function asksForTimeline(message: string): boolean {
  const text = String(message ?? "");
  if (!text.trim() || text.length > 400) return false;
  return TIMELINE_PATTERNS.some((p) => p.test(text));
}

export interface TimelineEntry {
  session_id: string;
  title: string;
  updated_at: string;
  /** The stored summary, or the last user turns joined. */
  text: string;
  from: "summary" | "turns";
}

function flat(text: string, max: number): string {
  const one = String(text ?? "").replace(/\s+/g, " ").trim();
  return one.length > max ? `${one.slice(0, max - 1)}…` : one;
}

/**
 * The most recent conversations other than `currentSessionId`.
 * `allowedSessionIds` is the project's conversations; `undefined` means all.
 */
export async function recentConversations(
  db: DatabaseConnection,
  currentSessionId: string | undefined,
  allowedSessionIds: readonly string[] | undefined,
  limit: number = TIMELINE_SESSIONS,
): Promise<TimelineEntry[]> {
  const rows = (await db.all(
    `SELECT id, title, summary, updated_at FROM brain_sessions
      WHERE id != ? AND message_count > 0
      ORDER BY updated_at DESC, rowid DESC LIMIT 200`,
    [currentSessionId ?? ""],
  )) as Array<{ id: string; title: string; summary: string | null; updated_at: string }>;
  const allowed = allowedSessionIds ? new Set(allowedSessionIds) : null;
  const out: TimelineEntry[] = [];
  for (const row of rows) {
    if (out.length >= limit) break;
    if (allowed && !allowed.has(row.id)) continue;
    let text = flat(row.summary ?? "", TIMELINE_SUMMARY_CHARS);
    let from: TimelineEntry["from"] = "summary";
    if (!text) {
      const turns = (await db.all(
        `SELECT content FROM brain_episodic
          WHERE session_id = ? AND role = 'user' AND tombstoned_at IS NULL
          ORDER BY id DESC LIMIT ?`,
        [row.id, TIMELINE_TURNS],
      )) as Array<{ content: string }>;
      text = turns
        .reverse()
        .map((t) => `- ${flat(t.content, TIMELINE_TURN_CHARS)}`)
        .join("\n");
      from = "turns";
    }
    if (!text) continue;
    out.push({ session_id: row.id, title: String(row.title ?? ""), updated_at: String(row.updated_at ?? ""), text, from });
  }
  return out;
}

export function timelineText(entries: readonly TimelineEntry[]): string {
  const blocks = entries.map((e) => {
    const head = `[${e.updated_at.slice(0, 10)}] ${flat(e.title, 80) || "Untitled"}`;
    return e.from === "summary" ? `${head}\n${e.text}` : `${head} (the user's last messages)\n${e.text}`;
  });
  return `=== Earlier conversations in this project, most recent first ===\n${blocks.join("\n\n")}`;
}
