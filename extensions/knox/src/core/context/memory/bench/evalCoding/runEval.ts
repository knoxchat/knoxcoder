/**
 * End-to-end coding-memory eval: the runner (docs/mem-impl.md, NEW-23).
 *
 * The retrieval benches say whether the right memory is found. They do not
 * say whether an answer is better for it. This run asks a model each
 * question twice, with the same instructions:
 *
 *   on    the prompt holds what Memory Brain builds for the question
 *   off   the prompt holds no memory
 *
 * and grades both answers by rule. What it reports:
 *
 *   lift            pass rate on memory tasks, on minus off
 *   harm            general tasks that pass off and fail on (memory hurt)
 *   surfaced        memory tasks whose evidence was in the injected context
 *   used            of those, the share the model answered correctly
 *   false recalls   memories injected for questions that need none
 *
 * "surfaced" needs no model, so it is also the part that runs in CI with a
 * scripted reader. A model is supplied by the caller; `modelFromEnv` builds
 * one from KNOX_EVAL_* for a live run, which costs model calls:
 * tasks × arms × trials (32 at the defaults), plus one per memory for the
 * consolidation step unless KNOX_EVAL_CONSOLIDATE=0.
 *
 * What this is not: an agent run. Each question gets one answer with no
 * tools, so it measures whether memory improves what the model says, not
 * whether an edit it makes is right.
 */
import fs from "fs";
import os from "os";
import path from "path";

import { EVAL_HISTORY, EVAL_TASKS, type EvalConversation, type EvalTask } from "./tasks.js";

export type EvalArm = "on" | "off";

export interface EvalModelInput {
  system: string;
  user: string;
  task: EvalTask;
  arm: EvalArm;
}

export type EvalModel = (input: EvalModelInput) => Promise<string>;

/**
 * The model the product uses in the background. With one, the project's
 * history goes through the consolidation step that needs a model before any
 * question is asked: each memory gets its expansion terms, as it would have
 * after the editor sat idle. Without one that step is skipped, as it is for
 * a user with no model configured.
 */
export type BackgroundModel = (prompt: string) => Promise<string>;

export interface EvalAnswer {
  arm: EvalArm;
  trial: number;
  passed: boolean;
  /** Patterns of `must` that did not match, and of `mustNot` that did. */
  missed: string[];
  forbidden: string[];
  answer: string;
}

export interface EvalTaskResult {
  id: string;
  kind: EvalTask["kind"];
  feature: string;
  /** Memory tasks: the evidence was in the injected context. */
  surfaced: boolean | null;
  contextChars: number;
  /** Memories injected because of the question (standing preferences excluded). */
  recalled: number;
  passOn: number;
  passOff: number;
  answers: EvalAnswer[];
}

export interface EvalReport {
  model: string;
  trials: number;
  calls: number;
  /** Memories given expansion terms by the background model before the questions (0 = step not run). */
  expanded: number;
  memory: { tasks: number; passOn: number; passOff: number; lift: number; surfaced: number; usedWhenSurfaced: number };
  general: {
    tasks: number;
    passOn: number;
    passOff: number;
    /** Tasks that pass without memory and fail with it. */
    harmed: number;
    /** Tasks whose answer with memory holds a project detail. */
    leaked: number;
    /** Memories recalled for questions that need none. */
    falseRecalls: number;
  };
  meanContextChars: number;
  tasks: EvalTaskResult[];
}

export const EVAL_SYSTEM =
  "You are a coding assistant working inside the user's project. Answer concisely and concretely. " +
  "When the answer depends on a detail of this project that you have not been told, say that you do not know it instead of guessing.";

export function grade(task: EvalTask, answer: string): Pick<EvalAnswer, "passed" | "missed" | "forbidden"> {
  const missed = task.must.filter((re) => !re.test(answer)).map(String);
  const forbidden = (task.mustNot ?? []).filter((re) => re.test(answer)).map(String);
  return { passed: missed.length === 0 && forbidden.length === 0, missed, forbidden };
}

export interface EvalProject {
  /**
   * The memory block for a question, asked in a new conversation of the
   * project, and how many memories it holds because of the question (the
   * standing preferences are there whatever is asked and are not counted).
   */
  contextFor(task: EvalTask): Promise<{ text: string; recalled: number }>;
  /** Memories that were given expansion terms by the background model. */
  expanded: number;
  close(): Promise<void>;
}

/** Build the project's history in a fresh, private Memory Brain. */
export async function seedProject(
  history: readonly EvalConversation[] = EVAL_HISTORY,
  background?: BackgroundModel,
): Promise<EvalProject> {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "knox-memory-eval-"));
  const workspace = path.join(root, "project");
  fs.mkdirSync(path.join(root, "memory"), { recursive: true });
  fs.mkdirSync(workspace, { recursive: true });
  const previousDir = process.env.KNOX_GLOBAL_DIR;
  process.env.KNOX_GLOBAL_DIR = root;

  const { BrainManager } = await import("../../brain/BrainManager.js");
  const { BrainStore } = await import("../../brain/BrainStore.js");
  const db = await BrainStore.get();
  // The history is given, not extracted: no model writes memory during the eval.
  await BrainStore.saveConfig("auto_extract_enabled", "false");
  await BrainStore.saveConfig("enable_knowledge_extraction", "false");

  for (const conv of history) {
    const at = `-${conv.daysAgo} days`;
    await BrainManager.trackSession(conv.id, conv.title, workspace);
    for (const turn of conv.turns ?? []) {
      const id = await BrainStore.addEpisodic(
        conv.id,
        turn.role === "user" ? "user_message" : "assistant_message",
        turn.role,
        turn.content,
        Math.ceil(turn.content.length / 4),
        0.6,
        {},
      );
      await db.run("UPDATE brain_episodic SET created_at = datetime('now', ?) WHERE id = ?", [at, id]);
    }
    for (const memory of conv.memories ?? []) {
      const id = await BrainManager.store({
        category: memory.category,
        title: memory.title,
        content: memory.content,
        session_id: conv.id,
        src: "user",
        slot: memory.slot,
      } as never);
      await db.run("UPDATE brain_semantic SET created_at = datetime('now', ?) WHERE id = ? AND valid_to IS NULL", [at, id]);
    }
    await db.run(
      "UPDATE brain_sessions SET updated_at = datetime('now', ?), summary = ?, message_count = ? WHERE id = ?",
      [at, conv.summary ?? null, (conv.turns ?? []).length, conv.id],
    );
  }

  let expanded = 0;
  if (background) {
    const { expandMemories, expansionPrompt, parseExpansionReply, setExpansionWriter } = await import("../../brain/expansion.js");
    setExpansionWriter(async (memory) => parseExpansionReply(await background(expansionPrompt(memory))));
    try {
      expanded = await expandMemories(db, 100);
    } finally {
      setExpansionWriter(undefined);
    }
  }

  return {
    expanded,
    async contextFor(task) {
      const session = `probe-${task.id}`;
      await BrainManager.trackSession(session, "New conversation", workspace);
      // A side build: the probe must not teach the store anything.
      const built = await BrainManager.buildContextDetailed(task.question, session, undefined, { ephemeral: true });
      const text = built.context ?? "";
      const recalled = built.items.filter((item) => !item.standing && !item.pinned).length;
      return { text: /No relevant memories found\./.test(text) && built.items.length === 0 ? "" : text, recalled };
    },
    async close() {
      await (await import("../../brain/store/connection.js")).close();
      if (previousDir === undefined) delete process.env.KNOX_GLOBAL_DIR;
      else process.env.KNOX_GLOBAL_DIR = previousDir;
      fs.rmSync(root, { recursive: true, force: true });
    },
  };
}

export interface RunEvalOptions {
  model: EvalModel;
  background?: BackgroundModel;
  modelName?: string;
  tasks?: readonly EvalTask[];
  history?: readonly EvalConversation[];
  trials?: number;
  onAnswer?: (task: EvalTask, answer: EvalAnswer) => void;
}

const rate = (n: number, d: number) => (d > 0 ? Math.round((n / d) * 1000) / 1000 : 0);

export async function runMemoryEval(options: RunEvalOptions): Promise<EvalReport> {
  const tasks = options.tasks ?? EVAL_TASKS;
  const trials = Math.max(1, Math.floor(options.trials ?? 1));
  const project = await seedProject(options.history ?? EVAL_HISTORY, options.background);
  const results: EvalTaskResult[] = [];
  let calls = 0;
  try {
    for (const task of tasks) {
      const { text: context, recalled } = await project.contextFor(task);
      const answers: EvalAnswer[] = [];
      for (const arm of ["on", "off"] as const) {
        const system = arm === "on" && context ? `${EVAL_SYSTEM}\n\n${context}` : EVAL_SYSTEM;
        for (let trial = 0; trial < trials; trial++) {
          calls++;
          let answer = "";
          try {
            answer = await options.model({ system, user: task.question, task, arm });
          } catch (error) {
            answer = `[model call failed: ${error instanceof Error ? error.message : String(error)}]`;
          }
          const entry: EvalAnswer = { arm, trial, answer, ...grade(task, answer) };
          answers.push(entry);
          options.onAnswer?.(task, entry);
        }
      }
      const passes = (arm: EvalArm) => answers.filter((a) => a.arm === arm && a.passed).length;
      results.push({
        id: task.id,
        kind: task.kind,
        feature: task.feature,
        surfaced: task.evidence ? task.evidence.test(context) : null,
        contextChars: context.length,
        recalled,
        passOn: rate(passes("on"), trials),
        passOff: rate(passes("off"), trials),
        answers,
      });
    }
  } finally {
    await project.close();
  }

  const memory = results.filter((r) => r.kind === "memory");
  const general = results.filter((r) => r.kind === "general");
  const mean = (rows: EvalTaskResult[], pick: (r: EvalTaskResult) => number) =>
    rows.length ? Math.round((rows.reduce((sum, r) => sum + pick(r), 0) / rows.length) * 1000) / 1000 : 0;
  const surfaced = memory.filter((r) => r.surfaced);
  return {
    model: options.modelName ?? "unnamed",
    trials,
    calls,
    expanded: project.expanded,
    memory: {
      tasks: memory.length,
      passOn: mean(memory, (r) => r.passOn),
      passOff: mean(memory, (r) => r.passOff),
      lift: Math.round((mean(memory, (r) => r.passOn) - mean(memory, (r) => r.passOff)) * 1000) / 1000,
      surfaced: rate(surfaced.length, memory.length),
      usedWhenSurfaced: mean(surfaced, (r) => r.passOn),
    },
    general: {
      tasks: general.length,
      passOn: mean(general, (r) => r.passOn),
      passOff: mean(general, (r) => r.passOff),
      harmed: general.filter((r) => r.passOff > r.passOn).length,
      leaked: general.filter((r) => r.answers.some((a) => a.arm === "on" && a.forbidden.length > 0)).length,
      falseRecalls: general.reduce((sum, r) => sum + r.recalled, 0),
    },
    meanContextChars: Math.round(mean(results, (r) => r.contextChars)),
    tasks: results,
  };
}

export function reportMarkdown(report: EvalReport): string {
  const pct = (n: number) => `${Math.round(n * 100)}%`;
  const lines = [
    `# Coding-memory eval: ${report.model}`,
    "",
    `${report.calls} answer calls, ${report.trials} trial(s) per arm. ${
      report.expanded > 0
        ? `Consolidation ran first: ${report.expanded} memories were given expansion terms by the model.`
        : "Consolidation did not run (no background model): memories have no expansion terms."
    }`,
    "",
    `- Memory tasks (${report.memory.tasks}): ${pct(report.memory.passOn)} with memory, ${pct(report.memory.passOff)} without, lift ${pct(report.memory.lift)}.`,
    `- Evidence surfaced in the prompt: ${pct(report.memory.surfaced)}; answered correctly when surfaced: ${pct(report.memory.usedWhenSurfaced)}.`,
    `- General tasks (${report.general.tasks}): ${pct(report.general.passOn)} with memory, ${pct(report.general.passOff)} without; harmed ${report.general.harmed}, project details leaked in ${report.general.leaked}, ${report.general.falseRecalls} memories recalled that no general task needs.`,
    `- Mean injected context: ${report.meanContextChars} characters.`,
    "",
    "| Task | Kind | Feature | Surfaced | Recalled | With memory | Without | Context chars |",
    "|---|---|---|---|---|---|---|---|",
    ...report.tasks.map(
      (t) =>
        `| ${t.id} | ${t.kind} | ${t.feature} | ${t.surfaced == null ? "n/a" : t.surfaced ? "yes" : "no"} | ${t.recalled} | ${pct(t.passOn)} | ${pct(t.passOff)} | ${t.contextChars} |`,
    ),
  ];
  return `${lines.join("\n")}\n`;
}

/**
 * A model for a live run, from the environment:
 *   KNOX_EVAL_PROVIDER  anthropic | openai | openrouter | knoxchat
 *   KNOX_EVAL_MODEL     the provider's model id
 *   KNOX_EVAL_API_KEY   optional for knoxchat when signed in to Knox
 *   KNOX_EVAL_API_BASE  optional
 * Returns null when no provider is named.
 */
export async function modelFromEnv(
  env: NodeJS.ProcessEnv = process.env,
): Promise<{ model: EvalModel; background: BackgroundModel; name: string } | null> {
  const provider = env.KNOX_EVAL_PROVIDER?.trim();
  const modelId = env.KNOX_EVAL_MODEL?.trim();
  if (!provider || !modelId) return null;
  const { llmFromProviderAndOptions } = await import("../../../../llm/llms/index.js");
  const { renderChatMessage } = await import("../../../../util/messageContent.js");
  const llm = llmFromProviderAndOptions(provider, {
    model: modelId,
    apiKey: env.KNOX_EVAL_API_KEY?.trim() || undefined,
    apiBase: env.KNOX_EVAL_API_BASE?.trim() || undefined,
  } as never);
  const model: EvalModel = async ({ system, user }) => {
    const reply = await llm.chat(
      [
        { role: "system", content: system },
        { role: "user", content: user },
      ],
      new AbortController().signal,
      { temperature: 0, maxTokens: 700 },
    );
    return renderChatMessage(reply);
  };
  const background: BackgroundModel = async (prompt) =>
    renderChatMessage(
      await llm.chat([{ role: "user", content: prompt }], new AbortController().signal, { temperature: 0, maxTokens: 300 }),
    );
  return { model, background, name: `${provider}/${modelId}` };
}
