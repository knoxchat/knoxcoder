/**
 * ORG-067: multi-team scripted eval.
 *
 * Two teams (api, web), three tickets in parallel through the dispatcher,
 * one deliberate conflict, one red integration, over the real loop,
 * middleware, seat policy, sqlite store, guards, stages, and merge queue.
 *
 *  - KX-1 (api)  adds src/api/a.ts. Lands clean.
 *  - KX-2 (web)  changes `mode` in src/shared/config.ts. The user edits the
 *    same lines while the department works → conflict → bounce with hunks →
 *    the author redoes it on the new file → lands.
 *  - KX-3 (web)  adds src/web/c.ts using `OLD_NAME`. Green in its worktree,
 *    red on the integrated tree (the user's edit renamed it) → bounce → the
 *    author's worktree now holds the integrated state → fix → lands.
 *
 * Lanes interleave nondeterministically (sqlite is async), so every seat
 * answers from what it is shown, never from a fixed turn order, and the
 * assertions are about outcomes and invariants, not one interleaving.
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { ChatMessage, Tool, ToolExtras } from "../..";
import { createNewFileTool, editFileTool, readFileTool } from "../../tools/index";
import { withIdePorts } from "../../tools/toolPorts";
import { resetGlobalWorkPool } from "../../tools/subagent/workPool";
import type { ScriptedTurn } from "../harness";
import { callToolGate, createSeatRunner, workflowEnvFor, type Department } from "../../org/department";
import { mergeQueueStats, resetMergeQueues } from "../../org/mergeQueue";
import { buildOrgChart } from "../../org/orgChart";
import { OwnershipMap } from "../../org/ownership";
import { loadBuiltinCharters } from "../../org/roles/charter";
import { runEpic } from "../../org/runEpic";
import { openOrgStore, type OrgStore } from "../../org/store/orgStore";
import type { TicketState } from "../../org/types";
import {
  createMemoryIde,
  createMemoryLander,
  createMemoryWorktrees,
  createPredicateVerifier,
  USER_ROOT,
  type Files,
} from "./fixtures";

const CONFIG_BEFORE = 'export const OLD_NAME = "x";\nexport const mode = "A";\n';
/** What the user types into the editor while the department works. */
const CONFIG_USER = 'export const NEW_NAME = "x";\nexport const mode = "USER";\n';

let tmp: string;
let store: OrgStore;

beforeEach(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-multi-"));
  resetMergeQueues();
  resetGlobalWorkPool();
});

afterEach(async () => {
  await store?.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

const text = (m: ChatMessage | undefined) => (typeof m?.content === "string" ? m.content : JSON.stringify(m?.content ?? ""));
const json = (value: unknown): ScriptedTurn => ({ content: `\`\`\`json\n${JSON.stringify(value)}\n\`\`\`` });
const call = (name: string, args: Record<string, unknown>) => ({ name, args });

/** An LLM that answers each request from the request itself. */
function responder(answer: (messages: ChatMessage[], tools: boolean) => ScriptedTurn) {
  let n = 0;
  return {
    streamChat: async function* (messages: ChatMessage[], signal: AbortSignal, options?: { tools?: Tool[] }) {
      if (signal.aborted) {
        return;
      }
      const turn = answer(messages, Boolean(options?.tools?.length));
      n++;
      yield {
        role: "assistant" as const,
        content: turn.content ?? "",
        ...(turn.toolCalls?.length && options?.tools?.length
          ? {
              toolCalls: turn.toolCalls.map((c, index) => ({
                id: `r-${n}-${index}`,
                type: "function" as const,
                index,
                function: { name: c.name, arguments: JSON.stringify(c.args) },
              })),
            }
          : {}),
      };
    },
    model: "eval-responder",
    title: "eval-responder",
  };
}

function ticketOf(messages: ChatMessage[]): string | undefined {
  const data = messages.map(text).join("\n");
  return /### Ticket\n[^\n]*?(KX-\d+)/.exec(data)?.[1] ?? /\b(KX-\d+)\b/.exec(data)?.[1];
}

describe("ORG-067 multi-team: parallel tickets, a conflict, a red integration", () => {
  it("lands all three on a tree that is green after every land", async () => {
    let clock = 1_700_000_000_000;
    const now = () => ++clock;
    store = await openOrgStore({ workspaceDir: USER_ROOT, globalDir: tmp, now });
    const built = buildOrgChart(
      {
        version: 1,
        teams: [
          { id: "api", name: "API", lead: "tl-api", owns: ["src/api/**"] },
          { id: "web", name: "Web", lead: "tl-web", owns: ["src/web/**", "src/shared/**"] },
        ],
        headcount: { seatsInFlight: 4, worktrees: 6 },
        seats: [
          { id: "hoe", charter: "head-of-engineering" },
          { id: "pm", charter: "product-manager" },
          { id: "em", charter: "engineering-manager" },
          { id: "tl-api", charter: "tech-lead", team: "api" },
          { id: "tl-web", charter: "tech-lead", team: "web" },
          { id: "eng-api", charter: "engineer", team: "api" },
          { id: "eng-web", charter: "engineer", team: "web", count: 2 },
          { id: "qa", charter: "qa" },
          { id: "release", charter: "release" },
        ],
      } as never,
      loadBuiltinCharters(),
      { preset: "standard" },
    );
    if (!built.ok) {
      throw new Error(JSON.stringify(built.errors));
    }
    const chart = built.chart;
    const ownership = OwnershipMap.fromChart(chart);
    const env = workflowEnvFor(chart, ownership);
    const user: Files = new Map([
      ["package.json", '{"scripts":{"test":"vitest"}}\n'],
      ["src/shared/config.ts", CONFIG_BEFORE],
    ]);
    const writes: string[] = [];
    const userIde = createMemoryIde(USER_ROOT, user, writes);
    const worktrees = createMemoryWorktrees(user, writes);
    const files = (id: string) => worktrees.trees.get(id)?.files ?? new Map<string, string>();

    /** Red when web code and the shared names disagree. */
    const green = (read: (p: string) => string | undefined) => {
      const c = read("src/web/c.ts") ?? "";
      const config = read("src/shared/config.ts") ?? "";
      return !(c.includes("OLD_NAME") && config.includes("NEW_NAME")) && !(c.includes("NEW_NAME") && config.includes("OLD_NAME"));
    };
    const verifies: { purpose: "worktree" | "tests" | "integrated"; root: string; passed: boolean }[] = [];
    const verifier = createPredicateVerifier(
      "npm test",
      async (read) => {
        const cache = new Map<string, string | undefined>();
        for (const p of ["src/web/c.ts", "src/shared/config.ts"]) {
          cache.set(p, await read(p));
        }
        return green((p) => cache.get(p));
      },
      verifies,
    );

    // The user saves an edit right as the first integration starts.
    const lander = createMemoryLander(user, userIde);
    const innerQueueTree = lander.queueTree.bind(lander);
    let userEdited = false;
    lander.queueTree = async (label) => {
      if (!userEdited) {
        userEdited = true;
        user.set("src/shared/config.ts", CONFIG_USER);
      }
      return innerQueueTree(label);
    };
    // Snapshot the user's tree after every land: it must be green each time.
    const afterLands: Files[] = [];
    const innerWrite = lander.write.bind(lander);
    lander.write = async (changes) => {
      const r = await innerWrite(changes);
      afterLands.push(new Map(user));
      return r;
    };

    const seatTurn = (seat: string, messages: ChatMessage[]): ScriptedTurn => {
      const system = text(messages[0]);
      const last = messages.at(-1);
      const afterTools = last?.role === "tool";
      const id = ticketOf(messages);
      if (system.includes('"successMetric"?')) {
        return json({ title: "API a, web b and c", successMetric: "all three land green" });
      }
      if (system.includes('"risks": string[]')) {
        return json({ summary: "Three tickets landed.", risks: [], asks: [] });
      }
      if (system.includes('{"tickets": [{"title"')) {
        return json({
          tickets: [
            { title: "Add api a", type: "feature", description: "api module a", acceptance: ["src/api/a.ts exports a"], scope: ["src/api/**"] },
            {
              title: "Web b and mode B",
              type: "feature",
              description: "web b; shared mode B",
              acceptance: ["mode is B", "src/web/b.ts exists"],
              scope: ["src/web/b.ts", "src/shared/config.ts"],
            },
            { title: "Web c uses the shared name", type: "feature", description: "web c", acceptance: ["c uses the shared name"], scope: ["src/web/c.ts"] },
          ],
        });
      }
      if (system.includes('{"tickets": [{"index"')) {
        return json({
          tickets: [
            { index: 0, estimate: 1, assignee: "eng-api" },
            { index: 1, estimate: 2, assignee: "eng-web-1" },
            { index: 2, estimate: 1, assignee: "eng-web-2" },
          ],
        });
      }
      if (system.includes('"actionItems"')) {
        const data = messages.map(text).join("\n");
        const facts = [...new Set(data.match(/\bF\d+\b/g) ?? [])];
        return json({
          summary: "One conflict with a user edit and one red integration.",
          actionItems: [
            {
              title: "Document the shared config names",
              description: "web code broke on a renamed shared name",
              acceptance: ["src/shared/README.md lists the exported names"],
              scope: ["src/shared/README.md"],
              cites: facts.slice(0, 1),
            },
            { title: "Uncited idea", description: "", acceptance: ["x"], scope: ["src/x.ts"], cites: ["F999"] },
          ],
          charterRules: [{ charter: "engineer", rule: "After a bounce, re-read the files that moved before editing again.", cites: facts.slice(0, 1) }],
        });
      }
      if (system.includes('"verdict": "approve"|"request_changes"')) {
        return json({ verdict: "approve", summary: `${id} looks right`, findings: [] });
      }
      if (system.includes('"verdict": "pass"|"reject"')) {
        return json({ verdict: "pass", summary: `${id} covered` });
      }
      if (system.includes('{"criteria": [')) {
        const data = messages.map(text).join("\n");
        const ev = /\b(ev-\d+): [^\n]*→ pass/.exec(data)?.[1];
        const acs = [...new Set(data.match(/\bac-\d+\b/g) ?? [])];
        return json({ criteria: acs.map((ac) => ({ id: ac, met: Boolean(ev), evidence: ev })) });
      }
      // Engineer: one round of edits computed from the worktree, then the result.
      if (afterTools || !id) {
        return json({ summary: `${seat}: ${id} done` });
      }
      const wt = files(id);
      const calls: ReturnType<typeof call>[] = [];
      if (id === "KX-1" && !wt.has("src/api/a.ts")) {
        calls.push(call(createNewFileTool.function.name, { filepath: "src/api/a.ts", contents: "export const a = 1;\n" }));
      }
      if (id === "KX-2") {
        if (!wt.has("src/web/b.ts")) {
          calls.push(call(createNewFileTool.function.name, { filepath: "src/web/b.ts", contents: "export const b = 1;\n" }));
        }
        const mode = /mode = "([A-Z]+)"/.exec(wt.get("src/shared/config.ts") ?? "")?.[1];
        if (mode && mode !== "B") {
          calls.push(call(editFileTool.function.name, { filepath: "src/shared/config.ts", old_string: `mode = "${mode}"`, new_string: 'mode = "B"' }));
        }
      }
      if (id === "KX-3") {
        const c = wt.get("src/web/c.ts");
        if (c === undefined) {
          calls.push(call(createNewFileTool.function.name, { filepath: "src/web/c.ts", contents: 'import { OLD_NAME } from "../shared/config";\nexport const c = OLD_NAME;\n' }));
        } else if (c.includes("OLD_NAME") && (wt.get("src/shared/config.ts") ?? "").includes("NEW_NAME")) {
          calls.push(call(editFileTool.function.name, { filepath: "src/web/c.ts", old_string: "OLD_NAME", new_string: "NEW_NAME", replace_all: true }));
        }
      }
      return calls.length ? { toolCalls: calls } : json({ summary: `${seat}: nothing to change on ${id}` });
    };

    const catalog: Tool[] = [readFileTool, editFileTool, createNewFileTool];
    const toolErrors: string[] = [];
    const runSeat = createSeatRunner({
      chart,
      store,
      env,
      catalog,
      now,
      onSeatStep: (seat, step) => {
        for (const r of step.results) {
          if (!r.ok) {
            toolErrors.push(`${seat}: ${r.name}: ${r.error ?? ""}`);
          }
        }
      },
      extrasFor: (s) =>
        ({
          ...withIdePorts(userIde),
          llm: responder((m) => seatTurn(s.seat.id, m)),
          fetch: async () => new Response(),
          tool: readFileTool,
        }) as unknown as ToolExtras,
      gate: callToolGate({ logging: false, retry: false, timeout: false, circuitBreaker: false }),
    });
    const dep: Department = {
      store,
      chart,
      ownership,
      env,
      runSeat,
      worktrees,
      verifier,
      lander,
      now,
      log: () => {},
    };

    const result = await runEpic(dep, { message: "Add an api module a, a web module b with mode B, and a web module c that uses the shared name." });
    if (result.kind !== "epic") {
      throw new Error("expected an epic");
    }
    expect(toolErrors).toEqual([]);
    expect(result.tickets.map((t) => [t.id, t.state])).toEqual([
      ["KX-1", "done"],
      ["KX-2", "done"],
      ["KX-3", "done"],
    ]);

    // Parallel: all three lanes were open at once.
    expect(result.dispatch?.stats.peakLanes).toBe(3);
    // One session per lane: three engineers worked at the same time.
    expect(result.dispatch?.stats.peakSeats).toBeGreaterThanOrEqual(3);

    // Final tree: every change, on top of the user's edit, green.
    expect(user.get("src/api/a.ts")).toBe("export const a = 1;\n");
    expect(user.get("src/web/b.ts")).toBe("export const b = 1;\n");
    expect(user.get("src/shared/config.ts")).toBe('export const NEW_NAME = "x";\nexport const mode = "B";\n');
    expect(user.get("src/web/c.ts")).toBe('import { NEW_NAME } from "../shared/config";\nexport const c = NEW_NAME;\n');
    expect(green((p) => user.get(p))).toBe(true);
    // Green after every single land, and nothing was ever restored.
    expect(afterLands.length).toBeGreaterThanOrEqual(1);
    expect(afterLands.every((snap) => green((p) => snap.get(p)))).toBe(true);
    expect(lander.restores).toEqual([]);
    // Seats never wrote the user's tree; only lands did.
    expect(writes.filter((w) => w.startsWith(`${USER_ROOT}/`))).toEqual([]);

    // The conflict and the red integration bounced exactly the right tickets, once each.
    const bounces = async (id: string) =>
      (await store.history("ticket", id))
        .filter((e) => e.actor === "release" && (e.row as { state?: TicketState } | null)?.state === "in_progress")
        .map((e) => e.reason ?? "");
    expect(await bounces("KX-1")).toEqual([]);
    const b2 = await bounces("KX-2");
    expect(b2).toHaveLength(1);
    expect(b2[0]).toMatch(/^conflict with changes that landed on the tree: src\/shared\/config.ts/);
    const b3 = await bounces("KX-3");
    expect(b3).toHaveLength(1);
    expect(b3[0]).toMatch(/^the integrated tree is red/);
    expect(worktrees.rebases.sort()).toEqual(["KX-2", "KX-3"]);

    // Queue order: each ticket's bounce comes before its land; five decisions in all.
    const history = mergeQueueStats(dep).history;
    expect([...history].sort()).toEqual(["KX-1", "KX-2", "KX-2", "KX-3", "KX-3"]);
    for (const id of ["KX-2", "KX-3"]) {
      expect(history.indexOf(id)).toBeLessThan(history.lastIndexOf(id));
    }
    // A red integration never reached the user's tree.
    const integrated = verifies.filter((v) => v.purpose === "integrated");
    expect(integrated.some((v) => !v.passed)).toBe(true);
    expect(integrated.every((v) => v.root !== USER_ROOT)).toBe(true);

    // Separation of duties: nobody reviewed their own change.
    const crs = (await store.list("changeRequest")).rows;
    const reviews = (await store.list("review")).rows;
    for (const r of reviews) {
      const cr = crs.find((c) => c.id === r.changeRequestId)!;
      expect(r.reviewer).not.toBe(cr.author);
    }
    expect(new Set(reviews.filter((r) => r.changeRequestId === crs.find((c) => c.ticketId === "KX-1")!.id).map((r) => r.reviewer))).toEqual(
      new Set(["tl-api"]),
    );
    // ORG-086: the closed epic got a retro from the record: two bounces, an
    // action item that cites a fact, a charter rule waiting for the CEO.
    expect(result.retro?.facts.filter((f) => f.kind === "bounce").map((f) => f.tickets[0]).sort()).toEqual(["KX-2", "KX-3"]);
    expect(result.retro?.actionItems.map((t) => [t.title, t.state, t.epicId])).toEqual([["Document the shared config names", "triaged", undefined]]);
    expect(result.retro?.dropped.map((d) => d.reason)).toEqual(["cites no fact from this retro"]);
    const [proposal] = result.retro!.charterProposals;
    expect(proposal).toMatchObject({ from: "em", state: "open", effect: { kind: "charter.change", ref: "engineer" } });
    expect(proposal.effect?.data?.content).toContain("- After a bounce, re-read the files that moved before editing again.");
    expect(await store.verify()).toMatchObject({ ok: true });
  });
});
