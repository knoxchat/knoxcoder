import { ChatMessage } from "../index.js";
import { isMemoryUserMessage } from "../context/memory/brain/injectFormat.js";
import { renderChatMessage } from "../util/messageContent.js";
import { countTokens } from "../llm/countTokens.js";
import { ContentFingerprint } from "./types.js";

/**
 * Deduplicates repeated file contents and large code blocks
 * that appear verbatim across multiple messages in a conversation.
 *
 * Common scenario: the user sends a file via @file, the assistant echoes it,
 * then the user sends it again in a follow-up. The duplicate content wastes
 * context tokens.
 */

const DEDUP_REPLACEMENT = "[Previously shown content - see above]";

/**
 * Simple hash function for content fingerprinting.
 * Uses a fast DJB2-style hash - not cryptographic, just for dedup matching.
 */
function hashContent(text: string): string {
  let hash = 5381;
  for (let i = 0; i < text.length; i++) {
    hash = ((hash << 5) + hash + text.charCodeAt(i)) | 0;
  }
  return hash.toString(36);
}

/**
 * Normalize whitespace for comparison purposes.
 */
function normalizeForComparison(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

/**
 * Extract large content blocks (code fences, file contents) from a message.
 * Returns array of { raw, normalized, start, end } for each block.
 */
function extractContentBlocks(
  text: string,
  minLength: number = 200,
): Array<{ raw: string; normalized: string; start: number; end: number }> {
  const blocks: Array<{
    raw: string;
    normalized: string;
    start: number;
    end: number;
  }> = [];

  // Match fenced code blocks
  const codeBlockRegex = /```[\s\S]*?```/g;
  let match: RegExpExecArray | null;
  while ((match = codeBlockRegex.exec(text)) !== null) {
    if (match[0].length >= minLength) {
      blocks.push({
        raw: match[0],
        normalized: normalizeForComparison(match[0]),
        start: match.index,
        end: match.index + match[0].length,
      });
    }
  }

  // Match file-content-style blocks (lines starting with line numbers or large blocks)
  // If no code blocks found but message is very large, treat whole content as a block
  if (blocks.length === 0 && text.length >= minLength * 2) {
    blocks.push({
      raw: text,
      normalized: normalizeForComparison(text),
      start: 0,
      end: text.length,
    });
  }

  return blocks;
}

/**
 * Deduplicate repeated content blocks across messages.
 *
 * Strategy:
 * - Scan messages oldest → newest, fingerprinting large content blocks
 * - When a duplicate is found in a later message, replace it with a
 *   short reference: "[Previously shown content - see above]"
 * - Only dedup exact (normalized) matches above the size threshold
 * - Apply replacements right-to-left so multi-block offsets stay valid
 * - Verify normalized text on hash hit (reject collisions)
 * - Never modify system messages, MEM-63 user memory blocks, or the last message
 *
 * @param messages - Chat message array (will be shallow-copied)
 * @param modelName - Model name for token counting
 * @param minBlockTokens - Minimum tokens in a block to consider for dedup (default: 100)
 * @returns New message array with duplicates replaced, and tokens saved
 */
export function deduplicateMessages(
  messages: ChatMessage[],
  modelName: string,
  minBlockTokens: number = 100,
): { messages: ChatMessage[]; tokensSaved: number } {
  const fingerprints = new Map<string, ContentFingerprint>();
  const result: ChatMessage[] = messages.map((m) => ({ ...m }));
  let tokensSaved = 0;

  const lastIndex = result.length - 1;

  for (let i = 0; i < result.length; i++) {
    const msg = result[i];

    if (msg.role === "system" || i === lastIndex) {
      continue;
    }

    const content = renderChatMessage(msg);
    if (msg.role === "user" && isMemoryUserMessage(content)) {
      continue;
    }
    const blocks = extractContentBlocks(content);

    const replacements: Array<{
      start: number;
      end: number;
      replacement: string;
      saved: number;
    }> = [];

    for (const block of blocks) {
      const blockTokens = countTokens(block.raw, modelName);
      if (blockTokens < minBlockTokens) {
        continue;
      }

      const hash = hashContent(block.normalized);
      const prior = fingerprints.get(hash);

      if (prior) {
        if (prior.normalized !== block.normalized) {
          continue;
        }
        const saved = blockTokens - countTokens(DEDUP_REPLACEMENT, modelName);
        if (saved > 20) {
          replacements.push({
            start: block.start,
            end: block.end,
            replacement: DEDUP_REPLACEMENT,
            saved,
          });
        }
      } else {
        fingerprints.set(hash, {
          hash,
          firstSeenIndex: i,
          tokenCount: blockTokens,
          normalized: block.normalized,
        });
      }
    }

    if (replacements.length === 0) {
      continue;
    }

    replacements.sort((a, b) => b.start - a.start);
    let newContent = content;
    for (const item of replacements) {
      newContent =
        newContent.slice(0, item.start) +
        item.replacement +
        newContent.slice(item.end);
      tokensSaved += item.saved;
    }
    result[i] = { ...msg, content: newContent };
  }

  return { messages: result, tokensSaved };
}
