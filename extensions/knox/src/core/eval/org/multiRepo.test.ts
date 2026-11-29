/**
 * ORG-141: one org over two repos (the primary `api` tree and `web`).
 * A PRD's interface is designed and its contract lands in the providing
 * repo first; the web ticket gets the landed contract as data; the two
 * linked tickets land together, each through its own repo's queue. When the
 * web land bounces after the api land, the api land is undone, an incident
 * records it, and a redo ticket takes its place in the group.
 */

import { afterEach, describe, expect, it } from "vitest";

import { forRepo } from "../../org/department";
import { listLandingRecords } from "../../org/landings";
import { mergeQueueStats } from "../../org/mergeQueue";
import { hasRevertJournal, writeRevertJournal } from "../../org/revertJournal";
import { recoverReverts } from "../../org/revertRecovery";
import { crossRepoContractSections, landLinked, repoIdsFor } from "../../org/multiRepo";
import { runSpecEpic, specMetrics } from "../../org/rituals/spec";
import { create, createBenchDepartment, edit, type BenchDepartment, type BenchEpicSpec } from "./bench";
import { createMemoryIde, createMemoryLander, createMemoryWorktrees, createPredicateVerifier, EVAL_ORG_ROOT, type Files } from "./fixtures";

const PRD = `# Hello app

## Requirements
- greet(name) in the API
- the web client shows the greeting

## Interfaces
- src/api.ts: export function greet(name: string): string
`;

const STUB = 'export function greet(name: string): string {\n  throw new Error("todo");\n}\n';
const GREET = "export function greet(name: string): string {\n  return `Hello, ${name}!`;\n}\n";
const CLIENT = 'export const page = () => "";\n';

const spec: BenchEpicSpec = {
  id: "multi-repo",
  label: "multi repo",
  message: PRD,
  files: { "README.md": "# api\n" },
  tickets: [
    { title: "R1 greet in the API", type: "feature", description: "Implements R1.", acceptance: ["greet returns Hello, name!"], scope: ["src/api.ts"], deps: [] },
    { title: "R2 web page shows the greeting", type: "feature", description: "Implements R2.", acceptance: ["page() shows the greeting"], scope: ["src/client.ts"], deps: [], repo: "web", landWith: [0] },
  ],
  rfcInterfaces: ["src/api.ts: export function greet(name: string): string"],
  engineer: (v) => {
    if (v.files.has("src/client.ts") || v.files.get("WEB") !== undefined) {
      const c = v.files.get("src/client.ts") ?? "";
      return c.includes("greeting") ? [] : [edit("src/client.ts", 'page = () => ""', 'page = () => "greeting"')];
    }
    const api = v.files.get("src/api.ts");
    if (!api) return [create("src/api.ts", STUB)];
    if (api.includes("todo")) return [create("src/api.ts", GREET)];
    const readme = v.files.get("README.md") ?? "";
    return readme.includes("greet(") ? [] : [edit("README.md", "# api\n", "# api\n\n`greet(name)`\n")];
  },
  green: () => true,
  expect: { level: "L2", final: {} },
};

let bench: BenchDepartment | undefined;
afterEach(async () => {
  await bench?.cleanup();
  bench = undefined;
});

function addWebRepo(b: BenchDepartment, onPrecheck?: (web: Files) => void): { web: Files; restores: string[] } {
  const web: Files = new Map([["src/client.ts", CLIENT], ["WEB", "1"]]);
  const root = `${EVAL_ORG_ROOT}/web`;
  const lander = createMemoryLander(web, createMemoryIde(root, web), root);
  if (onPrecheck) {
    const inner = lander.queueTree.bind(lander);
    lander.queueTree = async (label) => {
      const tree = await inner(label);
      if (label.startsWith("linked-")) {
        const dispose = tree.dispose.bind(tree);
        tree.dispose = async () => {
          await dispose();
          onPrecheck(web);
        };
      }
      return tree;
    };
  }
  b.dep.repos = { web: { worktrees: createMemoryWorktrees(web), verifier: createPredicateVerifier("npm test", () => true), lander, workspaceDir: undefined } };
  return { web, restores: lander.restores };
}

describe("multi-repo department (ORG-141)", () => {
  it("names repos after their folders", () => {
    expect(repoIdsFor(["/w/api", "/w/web", "/x/web", "/w/9lives/"]).map((r) => r.id)).toEqual(["web", "web-2", "repo-9lives"]);
  });

  it("lands the contract in the providing repo first, hands it to the consumer, and lands the linked pair together", async () => {
    bench = await createBenchDepartment(spec);
    const { web } = addWebRepo(bench);
    const r = await runSpecEpic(bench.dep, { prd: PRD });
    if (!r.ok) throw new Error(r.error);
    const tickets = (await bench.dep.store.list("ticket")).rows;
    const hist = (await bench.dep.store.history("ticket", "KX-2")).map((e) => `${e.actor}: ${(e.row as { state?: string } | null)?.state} ${e.reason ?? ""}`).join("\n");
    const states = tickets.map((t) => `${t.id} ${t.type} ${t.repo ?? "-"} ${t.state} ${t.linked ?? ""}`).join("\n") + "\n" + hist;
    expect(specMetrics(r.trace), states).toMatchObject({ requirements: 2, done: 2, contracts: 1 });
    const contract = tickets.find((t) => t.type === "contract")!;
    const webTicket = tickets.find((t) => t.repo === "web")!;
    const apiTicket = tickets.find((t) => t.title.startsWith("R1"))!;
    expect(contract.repo).toBeUndefined();
    expect(webTicket.deps).toContain(contract.id);
    expect(webTicket.linked).toEqual([apiTicket.id]);
    expect(apiTicket.linked).toEqual([webTicket.id]);
    // Each repo's tree got its own change only.
    expect(bench.user.get("src/api.ts")).toBe(GREET);
    expect(bench.user.has("src/client.ts")).toBe(false);
    expect(web.get("src/client.ts")).toContain("greeting");
    expect(web.has("src/api.ts")).toBe(false);
    // Contract first: the consumer in the other repo reads the provider's landed stubs.
    const sections = await crossRepoContractSections(bench.dep, webTicket);
    expect(sections[0].title).toBe(`Contract from repo primary (${contract.id}, landed)`);
    expect(sections[0].body).toContain("export function greet");
    // One merge queue per repo.
    expect(mergeQueueStats(forRepo(bench.dep, "web")).history).toEqual([webTicket.id]);
    expect(mergeQueueStats(bench.dep).history).toContain(apiTicket.id);
    expect(mergeQueueStats(bench.dep).history).not.toContain(webTicket.id);
  }, 120_000);

  it("undoes the landed half when the other half bounces, and files a redo in its place", async () => {
    bench = await createBenchDepartment(spec);
    let edited = false;
    const { web } = addWebRepo(bench, (w) => {
      if (!edited) {
        // The user edits the same line in the web repo between the pre-check and the land.
        edited = true;
        w.set("src/client.ts", 'export const page = () => "mine";\n');
      }
    });
    const before = new Map(bench.user);
    const r = await runSpecEpic(bench.dep, { prd: PRD, maxReviewRounds: 1, maxStagesPerTicket: 12 });
    if (!r.ok) throw new Error(r.error);
    const tickets = (await bench.dep.store.list("ticket")).rows;
    const apiTicket = tickets.find((t) => t.title === "R1 greet in the API")!;
    const webTicket = tickets.find((t) => t.repo === "web")!;
    const incident = (await bench.dep.store.list("incident")).rows.find((i) => i.culprit === apiTicket.id);
    expect(incident, tickets.map((t) => `${t.id} ${t.state} ${t.title}`).join("\n")).toMatchObject({ suspects: [apiTicket.id, webTicket.id].sort() });
    expect(["mitigated", "resolved"]).toContain(incident!.state);
    expect(incident!.revertCheckpointId).toBeDefined();
    expect(apiTicket.state).toBe("cancelled");
    // The api land was undone: the tree has the contract stub, not the implementation.
    expect(bench.user.get("src/api.ts")).toBe(STUB);
    expect(before.has("src/api.ts")).toBe(false);
    const redo = tickets.find((t) => t.title === "Redo: R1 greet in the API")!;
    expect(redo).toMatchObject({ linked: [webTicket.id] });
    expect((await bench.dep.store.get("ticket", webTicket.id))?.linked).toEqual([redo.id]);
    expect(web.get("src/client.ts")).toContain("mine");
    // ORG-163: the same revert, journal still there (died before it was cleared): no second incident or redo.
    const record = listLandingRecords(bench.dep).find((l) => l.ticketId === apiTicket.id)!;
    const was = new Map(Object.entries(record.files).map(([p, f]) => [p, f.after]));
    writeRevertJournal(
      bench.dep,
      { checkpointId: incident!.revertCheckpointId!, at: 1, ticketId: apiTicket.id, crId: record.crId, cause: { kind: "linked", ids: [apiTicket.id, webTicket.id], culprit: webTicket.id, reason: "r" } },
      was,
      new Map([...bench.user].filter(([p]) => was.has(p))),
    );
    const count = async () => [(await bench!.dep.store.list("incident")).rows.length, (await bench!.dep.store.list("ticket")).rows.length];
    const rows = await count();
    expect(await recoverReverts(bench.dep)).toMatchObject([{ outcome: "finished", ticketId: apiTicket.id }]);
    expect(await count()).toEqual(rows);
    expect(hasRevertJournal(bench.dep)).toBe(false);
    // Landing again from the web lane waits for the redo.
    const again = await landLinked(bench.dep, webTicket.id);
    expect(["waiting", "not_linked"]).toContain(again.kind);
  }, 120_000);
});
