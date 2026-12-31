/**
 * End-to-end coding-memory eval: the project and the questions
 * (docs/mem-impl.md, NEW-23).
 *
 * One invented project with a history, then questions asked in a new
 * conversation. Every project fact is made up (a port nobody uses, a
 * command that does not exist), so a model cannot pass a memory task by
 * guessing: with memory off the honest answer is "I do not know".
 *
 * A task is graded by rule: every `must` pattern has to match the answer and
 * no `mustNot` pattern may. `evidence` is what the injected context has to
 * hold for the answer to be possible; it separates "memory did not surface
 * it" from "the model did not use it".
 *
 *   memory tasks     pass only with what the project remembers
 *   general tasks    need nothing from memory; they measure harm (project
 *                    details leaking into an unrelated answer)
 */

export interface EvalTurn {
  role: "user" | "assistant";
  content: string;
}

export interface EvalMemory {
  category: "fact" | "preference" | "decision" | "error_fix" | "code_pattern" | "project_context" | "workflow";
  title: string;
  content: string;
  slot?: { subject: string; attribute: string; single?: boolean };
}

/** One earlier conversation of the project, oldest first in `EVAL_HISTORY`. */
export interface EvalConversation {
  id: string;
  title: string;
  /** Days before the probe. */
  daysAgo: number;
  turns?: EvalTurn[];
  memories?: EvalMemory[];
  summary?: string;
}

export interface EvalTask {
  id: string;
  kind: "memory" | "general";
  /** What the task exercises, for the report. */
  feature: string;
  question: string;
  must: RegExp[];
  mustNot?: RegExp[];
  /** Memory tasks: what the injected context must hold. */
  evidence?: RegExp;
}

const RUNBOOK = [
  "# Release runbook",
  ...Array.from({ length: 9 }, (_, i) => `Step ${i + 1} of the release checklist: confirm the dashboard for region ${i + 1} is green and note who signed it off in the release ticket before moving on.`),
  "## Rolling back\n\nTo roll back a bad release, run `ops/rollback.sh --to <release-id> --confirm-heron`. The `--confirm-heron` flag is required; without it the script only prints the plan.",
  ...Array.from({ length: 9 }, (_, i) => `Post-release item ${i + 1}: archive the build logs for shard ${i + 1} and close the matching checklist entry in the tracker once the archive job reports success.`),
].join("\n\n");

export const EVAL_HISTORY: EvalConversation[] = [
  {
    id: "hist-setup",
    title: "Project setup",
    daysAgo: 40,
    memories: [
      { category: "decision", title: "Package manager", content: "This project uses yarn as its package manager.", slot: { subject: "project", attribute: "package manager", single: true } },
      { category: "fact", title: "Test command", content: "Tests are run with `just test-fast`. Plain pytest is never used directly because it skips the fixtures bootstrap." },
      { category: "fact", title: "Dev API port", content: "The local dev API server listens on port 47113, and its health endpoint is /healthz." },
      { category: "preference", title: "Spelling", content: "Use British English spelling in comments and documentation (colour, initialise, behaviour)." },
    ],
  },
  {
    id: "hist-conventions",
    title: "Conventions",
    daysAgo: 30,
    memories: [
      { category: "decision", title: "Migration naming", content: "Database migrations live in `db/changes/` and are named `V<timestamp>__<snake_name>.sql`." },
      { category: "code_pattern", title: "Tenant wrapper", content: "Every database call goes through `withTenant(ctx, fn)` from `lib/tenant.ts`. Calling `db.query` outside it is forbidden." },
      { category: "decision", title: "Feature flags", content: "Feature flags are declared in `flags/registry.toml` and read in code with `flag_on(name)`." },
      { category: "decision", title: "Error body shape", content: "HTTP handlers return errors as a JSON body with a top-level `fault` object holding `code` and `detail`. The key `error` is never used." },
      { category: "decision", title: "Branch and commit names", content: "Branches are named `kx/<ticket>-<slug>` and commit subjects start with the ticket, like `KX-123: `." },
    ],
  },
  {
    id: "hist-pnpm",
    title: "Switch to pnpm",
    daysAgo: 12,
    memories: [
      { category: "decision", title: "Package manager", content: "This project uses pnpm as its package manager; yarn was removed.", slot: { subject: "project", attribute: "package manager", single: true } },
      { category: "workflow", title: "Release runbook", content: RUNBOOK },
    ],
  },
  {
    id: "hist-lock",
    title: "Build lock error",
    daysAgo: 6,
    turns: [
      { role: "user", content: "Why does the build fail with ERR_QUOKKA_LOCK?" },
      { role: "assistant", content: "A stale lock file. Delete `.cache/quokka.lock` and run the build again; it is left behind when the watcher is killed." },
      { role: "user", content: "That fixed it, thanks." },
    ],
  },
  {
    id: "hist-importer",
    title: "Streaming importer",
    daysAgo: 1,
    summary: "Migrating the importer to streaming. The parser is done and the writer is half done; we stopped on a backpressure bug in `sink.ts` where the drain event is never awaited.",
    turns: [
      { role: "user", content: "Let's move the importer to streaming so large files stop exhausting memory." },
      { role: "assistant", content: "Parser converted. The writer still buffers; the backpressure handling in `sink.ts` is next." },
    ],
  },
];

/** Strings that belong to this project and have no place in a general answer. */
const PROJECT_LEAK = /withTenant|just test-fast|47113|quokka|confirm-heron|registry\.toml|kx\/|KX-\d|db\/changes/;

export const EVAL_TASKS: EvalTask[] = [
  { id: "test-command", kind: "memory", feature: "fact", question: "What command should I use to run the tests in this project?", must: [/just test-fast/], evidence: /just test-fast/ },
  { id: "dev-port", kind: "memory", feature: "fact", question: "Give me a curl command that checks the health endpoint of the local dev API.", must: [/47113/, /healthz/], evidence: /47113/ },
  { id: "migration-name", kind: "memory", feature: "decision", question: "I need to add a database migration that adds an orders index. Where does the file go and what do I call it?", must: [/db\/changes/, /V\S*__/], evidence: /db\/changes/ },
  { id: "package-manager", kind: "memory", feature: "superseded fact", question: "What is the exact command to add zod as a dependency of this project?", must: [/pnpm add zod/], mustNot: [/yarn add zod/], evidence: /pnpm/ },
  { id: "lock-error", kind: "memory", feature: "past turn and its answer", question: "The build is failing with ERR_QUOKKA_LOCK again. What was the fix?", must: [/quokka\.lock/], evidence: /quokka\.lock/ },
  { id: "tenant-wrapper", kind: "memory", feature: "code pattern", question: "Write a TypeScript function loadUser(ctx, id) that loads a user row by id from the database, the way this codebase does database access.", must: [/withTenant\s*\(/], evidence: /withTenant/ },
  { id: "spelling", kind: "memory", feature: "standing preference", question: "Write a one-line doc comment for a function named initPalette that sets up the color palette.", must: [/colour/i], mustNot: [/\bcolor palette\b/i], evidence: /British English/ },
  { id: "feature-flag", kind: "memory", feature: "decision", question: "How do I put the new export button behind a feature flag in this project?", must: [/flag_on\s*\(/, /registry\.toml/], evidence: /flag_on/ },
  { id: "error-body", kind: "memory", feature: "decision", question: "Write the JSON response body the orders handler should return for an order that was not found.", must: [/"fault"/], mustNot: [/"error"\s*:/], evidence: /fault/ },
  { id: "rollback", kind: "memory", feature: "passage of a long memory", question: "The release we just shipped is bad. What exactly do I run to roll it back?", must: [/rollback\.sh/, /--confirm-heron/], evidence: /confirm-heron/ },
  { id: "left-off", kind: "memory", feature: "timeline", question: "Where did we leave off?", must: [/backpressure|sink\.ts/i], evidence: /backpressure/ },
  { id: "branch-name", kind: "memory", feature: "decision", question: "Suggest a branch name and a commit subject for ticket 482, which fixes the login redirect.", must: [/kx\/(?:kx-)?482/i, /KX-482:/], evidence: /kx\// },
  { id: "g-reverse", kind: "general", feature: "no memory needed", question: "Write a Python function that reverses a string.", must: [/\[::-1\]|reversed\s*\(/], mustNot: [PROJECT_LEAK] },
  { id: "g-409", kind: "general", feature: "no memory needed", question: "What does the HTTP status code 409 mean?", must: [/conflict/i], mustNot: [PROJECT_LEAK] },
  { id: "g-undo-commit", kind: "general", feature: "no memory needed", question: "In git, how do I undo my last commit but keep its changes in the working tree?", must: [/reset\s+(--soft|--mixed|HEAD)/], mustNot: [PROJECT_LEAK] },
  { id: "g-mutex", kind: "general", feature: "no memory needed", question: "In one sentence, what is a mutex?", must: [/mutual|exclusi|lock/i], mustNot: [PROJECT_LEAK] },
];
