import { Tool } from "../..";
import { BUILT_IN_GROUP_NAME, BuiltInToolNames } from "../builtIn";

/** Product `action` enum advertised to the model (K-070). Admin actions stay on `callTool`. */
export const MEMORY_PRODUCT_ACTIONS = [
  "store",
  "recall",
  "read",
  "recent",
  "search",
  "delete",
  "archive",
  "build_context",
  "pin",
  "unpin",
  "attribute",
] as const;

export type MemoryProductAction = (typeof MEMORY_PRODUCT_ACTIONS)[number];

export const MEMORY_PRODUCT_ACTION_LIST = MEMORY_PRODUCT_ACTIONS.join(", ");

export const memoryTool: Tool = {
  type: "function",
  displayTitle: "Memory",
  wouldLikeTo: "use durable memory",
  isCurrently: "using durable memory",
  hasAlready: "used durable memory",
  readonly: false,
  group: BUILT_IN_GROUP_NAME,
  function: {
    name: BuiltInToolNames.Memory,
    description:
      `Durable facts and decisions only; do not store file contents. Actions: ${MEMORY_PRODUCT_ACTION_LIST}.`,
    parameters: {
      type: "object",
      required: ["action"],
      properties: {
        action: {
          type: "string",
          enum: [...MEMORY_PRODUCT_ACTIONS],
          description: MEMORY_PRODUCT_ACTION_LIST.replace(/, /g, " / "),
        },
        category: {
          type: "string",
          enum: [
            "fact",
            "preference",
            "decision",
            "summary",
            "insight",
            "code_pattern",
            "error_fix",
            "project_context",
            "workflow",
          ],
          description: "[store] Category of the memory",
        },
        title: {
          type: "string",
          description: "[store] Short title",
        },
        content: {
          type: "string",
          description: "[store] Fact or decision text — not file contents",
        },
        keywords: {
          type: "string",
          description: "[store] Comma-separated keywords",
        },
        importance: {
          type: "number",
          description: "[store] 0.0–1.0 (default 0.5)",
        },
        ttl_days: {
          type: "number",
          description: "[store] Days to keep (omit = permanent)",
        },
        query: {
          type: "string",
          description: "[recall/search/build_context] Query text",
        },
        include_episodic: {
          type: "boolean",
          description: "[recall] Include conversation snippets (default true)",
        },
        session_id: {
          type: "string",
          description: "[recall/build_context/attribute] Session id",
        },
        id: {
          type: ["number", "string"],
          description:
            "[read/delete/archive/pin/unpin/attribute] Memory id. read returns the whole memory behind a passage or snippet. delete erases; archive is reversible. read and attribute also accept a [mem:type:id] cite.",
        },
        memory_id: {
          type: ["number", "string"],
          description: "[pin/unpin/attribute] Alias for id",
        },
        helpful: {
          type: "boolean",
          description: "[attribute] true if the memory helped; false if it was wrong or unused",
        },
        limit: {
          type: "number",
          description: "[recall/search/build_context/recent] Max results. recent lists the project's latest conversations.",
        },
      },
    },
  },
};
