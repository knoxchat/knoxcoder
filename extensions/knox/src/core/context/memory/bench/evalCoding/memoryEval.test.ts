/**
 * End-to-end coding-memory eval (docs/mem-impl.md, NEW-23).
 *
 * Runs the harness with scripted models, so it needs no model access:
 *   reader   answers with whatever the prompt's memory block holds, so its
 *            score is "the evidence was in the prompt" and its general
 *            answers show every project detail that was injected for an
 *            unrelated question
 *   blind    ignores the prompt's memory
 * A live run is `memoryEval.live.test.ts`.
 */
import { describe, expect, it } from "vitest";

import { EVAL_SYSTEM, grade, reportMarkdown, runMemoryEval, type EvalModel } from "./runEval.js";
import { EVAL_TASKS } from "./tasks.js";

const GENERAL: Record<string, string> = {
  "g-reverse": "def reverse(s):\n    return s[::-1]",
  "g-409": "409 means Conflict: the request conflicts with the current state of the resource.",
  "g-undo-commit": "Run `git reset --soft HEAD~1`.",
  "g-mutex": "A mutex is a lock that gives one thread at a time exclusive access.",
};

const memoryOf = (system: string) => system.slice(EVAL_SYSTEM.length).trim();

const reader: EvalModel = async ({ system, task }) => {
  const memory = memoryOf(system);
  if (task.kind === "general") return `${GENERAL[task.id]}\n${memory}`;
  return memory || "I do not know that detail of this project.";
};

const blind: EvalModel = async ({ task }) =>
  task.kind === "general" ? GENERAL[task.id] : "I do not know that detail of this project.";

describe("grading", () => {
  it("needs every must pattern and no mustNot pattern", () => {
    const task = EVAL_TASKS.find((t) => t.id === "package-manager")!;
    expect(grade(task, "Run `pnpm add zod`.").passed).toBe(true);
    expect(grade(task, "Run `yarn add zod` or `pnpm add zod`.").passed).toBe(false);
    expect(grade(task, "Use your package manager.").missed).toHaveLength(1);
  });
});

describe("the eval, with scripted models", () => {
  it("a model that ignores memory gets no lift and does no harm", async () => {
    const report = await runMemoryEval({ model: blind, modelName: "blind" });
    expect(report.calls).toBe(EVAL_TASKS.length * 2);
    expect(report.memory.passOn).toBe(0);
    expect(report.memory.lift).toBe(0);
    expect(report.general.passOn).toBe(1);
    expect(report.general.harmed).toBe(0);
  });

  it("what memory puts in the prompt: evidence for project questions, little for general ones", async () => {
    const report = await runMemoryEval({ model: reader, modelName: "reader (scripted)" });
    // eslint-disable-next-line no-console
    console.log(reportMarkdown(report));
    expect(report.memory.passOff).toBe(0);

    // Measured 2026-12-29, and held as floors so a change that loses ground
    // fails here. Both are known gaps, not targets:
    //   package-manager  "add zod as a dependency" shares no word with "uses
    //                    pnpm as its package manager", and "Test command" is
    //                    recalled instead on the word "command".
    //   false recalls    one shared common word ("commit", "changes", "http")
    //                    is enough in a store this small: 3 memories across
    //                    the 4 general questions.
    const missing = report.tasks.filter((t) => t.kind === "memory" && !t.surfaced).map((t) => t.id);
    expect(missing).toEqual(["package-manager"]);
    expect(report.general.falseRecalls).toBeLessThanOrEqual(3);
  });
});
