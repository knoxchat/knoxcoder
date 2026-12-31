import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { workflowEnvFor, type Department, type SeatRunRequest } from "./department";
import type { OrgMemoryWrite } from "./memory";
import { buildOrgChart } from "./orgChart";
import type { SeatOutputName } from "./outputs";
import { OwnershipMap } from "./ownership";
import { loadBuiltinCharters } from "./roles/charter";
import { runLibrarian } from "./rituals/librarian";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import type { Ticket } from "./types";

const T = 1_764_000_000_000;
const HASH = "a".repeat(64);
let tmp: string;
let store: OrgStore;
let clock = T;
const now = () => ++clock;

const TICKET: Ticket = {
  schemaVersion: 1,
  id: "KX-1",
  type: "feature",
  title: "Add --verbose",
  description: "d",
  acceptance: [{ id: "ac-1", text: "works", met: false }],
  scope: ["src/cli.ts", "test/**"],
  priority: "P2",
  risk: "L1",
  estimate: 2,
  state: "landed",
  reporter: "product-manager",
  assignee: "engineer-1",
  deps: [],
  createdAt: T,
  updatedAt: T,
};

async function department(entries: { scope: string; text: string; cites: string[] }[], writes: OrgMemoryWrite[], opts: { memory?: boolean } = {}) {
  const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
  if (!built.ok) {
    throw new Error("chart");
  }
  const ownership = OwnershipMap.fromChart(built.chart);
  const asked: SeatRunRequest<SeatOutputName>[] = [];
  const dep = {
    store,
    chart: built.chart,
    ownership,
    env: workflowEnvFor(built.chart, ownership),
    now,
    log: () => {},
    runSeat: (async (req: SeatRunRequest<SeatOutputName>) => {
      asked.push(req);
      return { ok: true, output: { entries } };
    }) as Department["runSeat"],
    memory:
      opts.memory === false
        ? undefined
        : {
            recall: async () => [],
            write: async (w: OrgMemoryWrite) => {
              writes.push(w);
              return w.content.includes("filler") ? undefined : String(writes.length + 100);
            },
          },
  } as unknown as Department;
  return { dep, asked };
}

beforeEach(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-lib-"));
  store = await openOrgStore({ workspaceDir: "/ws/lib", globalDir: tmp, now });
  await store.put("ticket", TICKET, { actor: "product-manager" });
  await store.put(
    "changeRequest",
    {
      schemaVersion: 1,
      id: "CR-1",
      ticketId: "KX-1",
      author: "engineer-1",
      branch: "knox/kx-1-add-verbose",
      worktree: "/wt/kx-1",
      baseCommit: "abcdef1",
      headDiffHash: HASH,
      diffstat: { "src/cli.ts": { added: 2, removed: 1 } },
      oracles: [{ kind: "test", passed: true, command: "npm test" }],
      state: "landed",
      createdAt: T,
      updatedAt: T,
    },
    { actor: "engineer-1" },
  );
  await store.put(
    "review",
    {
      schemaVersion: 1,
      id: "RV-1",
      changeRequestId: "CR-1",
      diffHash: "b".repeat(64),
      reviewer: "tech-lead",
      verdict: "request_changes",
      findings: [{ file: "src/cli.ts", line: 4, severity: "major", message: "HELP does not mention --verbose" }],
      createdAt: T,
    },
    { actor: "tech-lead" },
  );
  await store.put("ticket", { ...TICKET, updatedAt: T + 5 }, { actor: "release", reason: "CR-1 landed at checkpoint cp-7" });
});

afterEach(async () => {
  await store.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

describe("Librarian (ORG-081)", () => {
  it("keeps scoped, cited facts and drops the rest", async () => {
    const writes: OrgMemoryWrite[] = [];
    const { dep, asked } = await department(
      [
        { scope: "file:src/cli.ts", text: "HELP text must list every flag; reviewers check it", cites: ["RV-1", "KX-1"] },
        { scope: "project", text: "Land CLI changes with a test for each new flag", cites: ["CR-1", "cp-7"] },
        { scope: "file:src/server.ts", text: "The server parses flags too, keep them in sync", cites: ["KX-1"] },
        { scope: "ticket:KX-1", text: "A made-up fact with an invented citation", cites: ["RV-99"] },
        { scope: "role:engineer", text: "too short", cites: ["KX-1"] },
        { scope: "team:nope", text: "Unknown team scope is not ours to write", cites: ["KX-1"] },
        { scope: "role:engineer", text: "This one is only filler and the gate refuses it", cites: ["KX-1"] },
      ],
      writes,
    );
    const r = await runLibrarian(dep, { ticketId: "KX-1", trigger: "landed" });
    expect(asked[0]).toMatchObject({ seatId: "librarian", output: "memory_entries" });
    const offered = asked[0].sections!.find((s) => s.title === "Citations you may use")!.body.split("\n").sort();
    expect(offered).toEqual(["CR-1", "KX-1", "RV-1", "cp-7"]);
    expect(r.stored.map((s) => [s.scope, s.cites])).toEqual([
      ["file:src/cli.ts", ["RV-1", "KX-1"]],
      ["project", ["CR-1", "cp-7"]],
    ]);
    expect(r.dropped.map((d) => d.reason)).toEqual([
      "scope file:src/server.ts is not one KX-1 can speak for",
      "no citation from the offered list",
      "not a single fact of a useful length",
      "scope team:nope is not one KX-1 can speak for",
      "the memory gate did not admit it",
    ]);
    expect(writes[0]).toMatchObject({
      scopes: ["file:src/cli.ts", "ticket:KX-1"],
      content: "HELP text must list every flag; reviewers check it\n\nSources: RV-1, KX-1",
    });
    const memo = (await store.list("memo")).rows[0];
    expect(memo).toMatchObject({ from: "librarian", to: { kind: "seat", seat: "engineering-manager" }, links: ["KX-1"] });
    expect(memo.body).toContain("memory 101 [file:src/cli.ts]");
  });

  it("files nothing and stops nothing without a memory to write to", async () => {
    const { dep, asked } = await department([{ scope: "project", text: "irrelevant because nothing is stored", cites: ["KX-1"] }], [], { memory: false });
    expect(await runLibrarian(dep, { ticketId: "KX-1", trigger: "landed" })).toMatchObject({ stored: [], skipped: "no memory to write to" });
    expect(asked).toEqual([]);
  });
});
