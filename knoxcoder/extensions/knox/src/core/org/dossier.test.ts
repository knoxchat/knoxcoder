import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { buildFileDossier, dossierSections, formatDossier, loadDossierCache, ticketFiles } from "./dossier";
import { buildOrgChart } from "./orgChart";
import { OwnershipMap } from "./ownership";
import { loadBuiltinCharters } from "./roles/charter";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import type { ChangeRequest, Ticket } from "./types";

const T = 1_764_000_000_000;
let tmp: string;
let store: OrgStore;
let ownership: OwnershipMap;

const ticket = (n: number, over: Partial<Ticket> = {}): Ticket => ({
  schemaVersion: 1,
  id: `KX-${n}`,
  type: "feature",
  title: `Ticket ${n}`,
  description: "d",
  acceptance: [{ id: "ac-1", text: "works", met: false }],
  scope: ["src/cli/**"],
  priority: "P2",
  risk: "L1",
  estimate: 1,
  state: "done",
  reporter: "product-manager",
  deps: [],
  createdAt: T + n,
  updatedAt: T + n,
  ...over,
});

const cr = (n: number, files: string[], at: number): ChangeRequest => ({
  schemaVersion: 1,
  id: `CR-${n}`,
  ticketId: `KX-${n}`,
  author: "engineer-1",
  branch: `knox/kx-${n}-t`,
  worktree: `/wt/kx-${n}`,
  baseCommit: "abcdef1",
  headDiffHash: String(n).repeat(64).slice(0, 64).replace(/[^0-9a-f]/g, "a"),
  diffstat: Object.fromEntries(files.map((f) => [f, { added: 1, removed: 0 }])),
  oracles: [{ kind: "test", passed: true }],
  state: "landed",
  createdAt: at,
  updatedAt: at,
});

beforeEach(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-dossier-"));
  store = await openOrgStore({ workspaceDir: "/ws/dossier", globalDir: tmp, now: () => T });
  const built = buildOrgChart(
    {
      version: 1,
      teams: [{ id: "cli", name: "CLI", lead: "tl-cli", owns: ["src/cli/**"] }],
      seats: [
        { charter: "head-of-engineering" },
        { charter: "product-manager" },
        { charter: "engineering-manager" },
        { id: "tl-cli", charter: "tech-lead", team: "cli" },
        { id: "engineer", charter: "engineer", count: 1, team: "cli" },
        { charter: "qa" },
        { charter: "release" },
      ],
    } as never,
    loadBuiltinCharters(),
    { preset: "standard" },
  );
  if (!built.ok) {
    throw new Error(JSON.stringify(built.errors));
  }
  ownership = OwnershipMap.fromChart(built.chart);
  for (let n = 1; n <= 7; n++) {
    await store.put("ticket", ticket(n), { actor: "release" });
    await store.put("changeRequest", cr(n, n === 7 ? ["src/cli/other.ts"] : ["src/cli/parse.ts"], T + n * 1000), { actor: "release" });
  }
  await store.put(
    "incident",
    {
      schemaVersion: 1,
      id: "IN-1",
      trigger: "npm test red after KX-3 landed",
      severity: "SEV2",
      state: "mitigated",
      suspects: ["KX-3"],
      culprit: "KX-3",
      timeline: [],
      createdAt: T,
      updatedAt: T,
    },
    { actor: "sre" },
  );
  await store.put(
    "rfc",
    {
      schemaVersion: 1,
      id: "RFC-1",
      title: "Argument grammar",
      author: "architect",
      risk: "L2",
      problem: "flags after --",
      options: [{ title: "a", summary: "b" }],
      decision: "positional after --",
      interfaces: ["src/cli/parse.ts: export function parse(argv: string[]): Args"],
      state: "approved",
      approvals: [{ seat: "tech-lead", at: T }],
      adrNumber: 4,
      createdAt: T,
      updatedAt: T,
    },
    { actor: "architect" },
  );
});

afterEach(async () => {
  await store.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

describe("file dossiers (ORG-082)", () => {
  it("assembles owners, last 5 landings, incidents, gotchas, and ADRs for a file", async () => {
    const memory = {
      recall: async ({ scopes }: { scopes: string[] }) => [
        { id: "9", title: "g", text: "argv is mutated by the parser; copy it first", scopeMatch: scopes.includes("file:src/cli/parse.ts") },
        { id: "10", title: "other", text: "unrelated", scopeMatch: false },
      ],
    };
    const d = await buildFileDossier({ store, ownership, memory }, "src/cli/parse.ts");
    expect(d.owners).toEqual(["team cli", "seat tl-cli (declared)"]);
    expect(d.landings.map((l) => l.ticketId)).toEqual(["KX-6", "KX-5", "KX-4", "KX-3", "KX-2"]);
    expect(d.incidents.map((i) => i.id)).toEqual(["IN-1"]);
    expect(d.gotchas).toEqual([{ id: "9", text: "argv is mutated by the parser; copy it first" }]);
    expect(d.adrs).toEqual([{ id: "RFC-1", title: "Argument grammar", adrNumber: 4 }]);
    const text = formatDossier(d);
    expect(text).toContain("Known gotchas:\n- [mem:semantic:9] argv is mutated by the parser; copy it first");
    expect(text).toContain("- ADR-4 RFC-1 Argument grammar");
  });

  it("expands scope globs to files with history and skips empty dossiers", async () => {
    const cache = await loadDossierCache({ store });
    expect(ticketFiles({ scope: ["src/cli/**", "README.md"] }, cache)).toEqual(["README.md", "src/cli/other.ts", "src/cli/parse.ts"]);
    const sections = await dossierSections({ store, ownership }, { scope: ["src/cli/**", "README.md"] });
    // README.md has no history: no section.
    expect(sections.map((s) => s.title)).toEqual(["Dossier: src/cli/other.ts", "Dossier: src/cli/parse.ts"]);
  });
});
