/**
 * ORG-147: a PRD in, a release proposal out, measured on the bench.
 * The PRD's interface makes its ticket go through design review; the
 * approved RFC files a contract ticket the rest wait on; every requirement
 * gets a ticket that lands green with tests; the docs rules file follow-ups
 * that the Writer finishes; the release ritual proposes a version; the
 * trace memo says all of it.
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, describe, expect, it } from "vitest";

import { citedRequirements, parsePrd, runSpecEpic, specMetrics, touchesInterface } from "../../org/rituals/spec";
import { create, createBenchDepartment, edit, type BenchDepartment, type BenchEpicSpec } from "./bench";

const PRD = `# Greeter

A tiny greeting library for the CLI.

## Requirements
- R1: \`greet(name)\` returns "Hello, <name>!"
- shout(name) returns the greeting in upper case

## Interfaces
- src/greet.ts: export function greet(name: string): string

## Non-goals
- translations

## Success criteria
- the test suite passes
`;

const STUB = 'export function greet(name: string): string {\n  throw new Error("todo");\n}\n';
const GREET = "export function greet(name: string): string {\n  return `Hello, ${name}!`;\n}\n";

const spec: BenchEpicSpec = {
  id: "spec",
  label: "spec",
  message: PRD,
  files: { "package.json": '{"name":"greeter","version":"0.1.0"}\n', "README.md": "# greeter\n" },
  tickets: [
    { title: "R1 greet", type: "feature", description: "Implements R1.", acceptance: ["greet returns Hello, name!"], scope: ["src/greet.ts", "test/greet.test.ts"], deps: [] },
    { title: "R2 shout", type: "feature", description: "Implements R2.", acceptance: ["shout upper-cases the greeting"], scope: ["src/shout.ts", "test/shout.test.ts"], deps: [0] },
  ],
  rfcInterfaces: ["src/greet.ts: export function greet(name: string): string"],
  engineer: (v) => {
    const greet = v.files.get("src/greet.ts");
    const readme = v.files.get("README.md") ?? "";
    if (!greet) return [create("src/greet.ts", STUB)];
    if (greet.includes("todo")) return [create("src/greet.ts", GREET), create("test/greet.test.ts", 'test("greet", () => {});\n')];
    if (!v.files.get("src/shout.ts")) return [create("src/shout.ts", 'import { greet } from "./greet";\nexport const shout = (n: string) => greet(n).toUpperCase();\n'), create("test/shout.test.ts", 'test("shout", () => {});\n')];
    if (!readme.includes("greet(")) return [edit("README.md", "# greeter\n", "# greeter\n\n`greet(name)`\n")];
    if (!readme.includes("shout(")) return [edit("README.md", "`greet(name)`\n", "`greet(name)`\n`shout(name)`\n")];
    return [];
  },
  green: (read) => !(read("src/greet.ts") ?? "").includes("syntax error"),
  expect: { level: "L2", final: {} },
};

let bench: BenchDepartment | undefined;
let ws: string | undefined;
afterEach(async () => {
  await bench?.cleanup();
  bench = undefined;
  if (ws) fs.rmSync(ws, { recursive: true, force: true });
  ws = undefined;
});

describe("parsePrd", () => {
  it("numbers requirements, keeps interfaces, non-goals, and success criteria apart", () => {
    const prd = parsePrd(PRD);
    if ("error" in prd) throw new Error(prd.error);
    expect(prd.title).toBe("Greeter");
    expect(prd.requirements.map((r) => [r.id, r.text])).toEqual([
      ["R1", '`greet(name)` returns "Hello, <name>!"'],
      ["R2", "shout(name) returns the greeting in upper case"],
    ]);
    expect(prd.interfaces).toEqual(["src/greet.ts: export function greet(name: string): string"]);
    expect(prd.nonGoals).toEqual(["translations"]);
    expect(prd.success).toEqual(["the test suite passes"]);
    expect(parsePrd("no title")).toHaveProperty("error");
    expect(parsePrd("# T\n\n## Notes\n- x")).toHaveProperty("error");
    const t = { title: "R1 greet", description: "R10 is not R1x", acceptance: [], scope: ["src/greet.ts"] };
    expect(citedRequirements(t, prd)).toEqual(["R1"]);
    expect(touchesInterface(t, prd)).toBe(true);
    expect(touchesInterface({ ...t, title: "x", scope: ["src/shout.ts"] }, prd)).toBe(false);
  });
});

describe("spec-to-product epic (ORG-147)", () => {
  it("goes PRD → RFC → contract → tickets → tests → docs → release proposal, with a trace", async () => {
    bench = await createBenchDepartment(spec);
    ws = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-spec-ws-"));
    fs.writeFileSync(path.join(ws, "package.json"), '{"name":"greeter","version":"0.1.0"}\n');
    const dep = { ...bench.dep, workspaceDir: ws };
    const r = await runSpecEpic(dep, { prd: PRD });
    if (!r.ok) throw new Error(r.error);
    const m = specMetrics(r.trace);
    const states = (await dep.store.list("ticket")).rows.map((t) => `${t.id} ${t.type} ${t.state} ${t.title}`).join("\n");
    expect(m, states).toMatchObject({ requirements: 2, covered: 2, uncovered: 0, done: 2, rfcs: 1, rfcsApproved: 1, contracts: 1, releaseProposed: true });
    expect(m.testReportsGreen).toBeGreaterThanOrEqual(3);
    expect(m.docsFiled).toBeGreaterThanOrEqual(1);
    expect(m.docsDone).toBeGreaterThanOrEqual(1);
    // One planning round was enough: both ids were cited.
    expect(r.planning).toHaveLength(1);
    // The contract landed first, then greet on top of it, then shout.
    const final = bench.user;
    expect(final.get("src/greet.ts")).toBe(GREET);
    expect(final.get("src/shout.ts")).toContain("toUpperCase");
    expect(final.get("test/greet.test.ts")).toBeDefined();
    expect(final.get("README.md")).toContain("`greet(name)`");
    const memo = await dep.store.get("memo", r.memoId);
    expect(memo?.subject).toBe("Spec: Greeter");
    expect(memo?.body).toContain("2/2 requirements done, 0 without a ticket.");
    expect((await dep.store.get("epic", r.epicId))?.state).toBe("done");
  }, 120_000);

  it("shares one contract when two tickets design against the same interface", async () => {
    const both = { ...spec, tickets: [spec.tickets[0], { ...spec.tickets[1], description: "Implements R2 on top of greet." }] };
    bench = await createBenchDepartment(both);
    const r = await runSpecEpic(bench.dep, { prd: PRD });
    if (!r.ok) throw new Error(r.error);
    expect(specMetrics(r.trace)).toMatchObject({ rfcs: 2, rfcsApproved: 2, contracts: 1, done: 2 });
  }, 120_000);

  it("plans the requirements the PM missed in one more round, and reports what is still missing", async () => {
    const partial = { ...spec, tickets: [spec.tickets[0]] };
    bench = await createBenchDepartment(partial);
    const r = await runSpecEpic(bench.dep, { prd: PRD });
    if (!r.ok) throw new Error(r.error);
    expect(r.planning).toHaveLength(2);
    expect(specMetrics(r.trace)).toMatchObject({ requirements: 2, covered: 1, uncovered: 1 });
    expect((await bench.dep.store.get("memo", r.memoId))?.body).toContain("R2 shout(name) returns the greeting in upper case — NO TICKET");
  }, 120_000);
});
