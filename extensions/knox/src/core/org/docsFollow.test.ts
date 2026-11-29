import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { workflowEnvFor, type Department } from "./department";
import { docsTriggersFor, fileDocsFollowUp, patchDocsTriggers, removedPaths, staleReferences } from "./docsFollow";
import { buildOrgChart } from "./orgChart";
import { OwnershipMap } from "./ownership";
import { loadBuiltinCharters } from "./roles/charter";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import type { Ticket } from "./types";
import { diffHash } from "./worktrees";

const diff = (file: string, lines: string[], extra: string[] = []) => [`diff --git a/${file} b/${file}`, ...extra, `--- a/${file}`, `+++ b/${file}`, "@@ -1,1 +1,1 @@", ...lines].join("\n");

describe("docs triggers (ORG-114)", () => {
  it("sees settings, contributed and registered commands, CLI flags, and exports; ignores moves and tests", () => {
    const patch = [
      diff("package.json", ['+        "knoxchat.org.canary": {', '-        "knoxchat.old.flag": {', '+      { "command": "knox.org.oncall", "title": "x" }']),
      diff("src/ext.ts", ['+  vscode.commands.registerCommand("knox.org.bisect", run);', "+export function bisect() {}", '-program.option("--old")', '+  program.option("--canary")']),
      diff("src/moved.ts", ['-  registerCommand("knox.same", f);', '+    registerCommand("knox.same", f);']),
      diff("src/a.test.ts", ["+export function helper() {}"]),
    ].join("\n");
    expect(patchDocsTriggers(patch).map((t) => `${t.kind} ${t.change} ${t.subject}`).sort()).toEqual([
      "api added bisect",
      "command added --canary",
      "command added knox.org.bisect",
      "command added knox.org.oncall",
      "command removed --old",
      "setting added knoxchat.org.canary",
      "setting removed knoxchat.old.flag",
    ]);
  });

  it("calls a re-declared export changed, and an identical line unchanged", () => {
    const patch = diff("src/cli.ts", ["-export function parse(a: string) {", "+export function parse(a: string, b = 1) {", "-export const NAME = 1;", "+export const NAME = 1;"]);
    expect(patchDocsTriggers(patch)).toEqual([{ kind: "api", subject: "parse", change: "changed" }]);
  });

  it("finds deleted and renamed files", () => {
    const patch = [diff("src/gone.ts", ["-x"], ["deleted file mode 100644"]), "diff --git a/src/old.ts b/src/new.ts", "rename from src/old.ts", "rename to src/new.ts"].join("\n");
    expect(removedPaths(patch)).toEqual(["src/gone.ts", "src/old.ts"]);
  });

  it("flags only links and names this change broke", () => {
    const text = "See [the guide](../src/gone.ts#L1), [ok](../src/kept.ts), [web](https://x.y/src/gone.ts), `src/gone.ts`, and `oldApi()`; `other`.";
    expect(staleReferences("docs/guide.md", text, { paths: ["src/gone.ts"], names: ["oldApi"] }).map((t) => `${t.kind} ${t.subject}`)).toEqual([
      "stale_link src/gone.ts",
      "stale_link src/gone.ts",
      "stale_name oldApi",
    ]);
  });

  it("skips patch rules when the change edited docs itself, but still checks stale references", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "knox-docs-"));
    try {
      fs.mkdirSync(path.join(dir, "docs"));
      fs.writeFileSync(path.join(dir, "docs", "api.md"), "Use `src/gone.ts`.\n");
      fs.writeFileSync(path.join(dir, "CHANGELOG.md"), "`src/gone.ts`\n");
      const patch = [diff("src/x.ts", ["+export const added = 1;"]), diff("README.md", ["+docs"]), diff("src/gone.ts", ["-x"], ["deleted file mode 100644"])].join("\n");
      expect(docsTriggersFor(patch, dir)).toEqual([{ kind: "stale_link", subject: "src/gone.ts", change: "stale", docs: ["docs/api.md"] }]);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("fileDocsFollowUp (ORG-114)", () => {
  let tmp: string;
  let store: OrgStore;
  let clock = 1_700_000_000_000;
  const now = () => ++clock;
  beforeEach(async () => {
    tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-docs-follow-"));
    store = await openOrgStore({ workspaceDir: "/tmp/knox-docs-ws", globalDir: tmp, now });
  });
  afterEach(async () => {
    await store.close();
    fs.rmSync(tmp, { recursive: true, force: true });
  });

  async function landed(dep: Department, n: number, patch: string, over: Partial<Ticket> = {}) {
    const ticket: Ticket = {
      schemaVersion: 1,
      id: `KX-${n}`,
      epicId: "EP-1",
      type: "feature",
      title: `T${n}`,
      description: "d",
      acceptance: [{ id: "ac-1", text: "x", met: false }],
      scope: ["src/**"],
      priority: "P2",
      risk: "L1",
      estimate: 1,
      state: "landed",
      reporter: "product-manager",
      assignee: "engineer-1",
      deps: [],
      createdAt: now(),
      updatedAt: now(),
      ...over,
    };
    await store.put("ticket", ticket, { actor: "release", reason: "test" });
    const file = path.join(tmp, `p${n}.patch`);
    fs.writeFileSync(file, patch);
    await store.put(
      "changeRequest",
      {
        schemaVersion: 1,
        id: `CR-${n}`,
        ticketId: ticket.id,
        author: "engineer-1",
        branch: "b",
        worktree: "/w",
        baseCommit: "0".repeat(40),
        headDiffHash: diffHash(patch),
        diffstat: { "package.json": { added: 1, removed: 0 } },
        patchPath: file,
        oracles: [],
        state: "landed",
        createdAt: now(),
        updatedAt: now(),
      },
      { actor: "release", reason: "test" },
    );
  }

  function department(preset: "standard" | "solo" = "standard"): Department {
    const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset });
    if (!built.ok) {
      throw new Error("chart");
    }
    const ownership = OwnershipMap.fromChart(built.chart);
    return { store, chart: built.chart, ownership, env: workflowEnvFor(built.chart, ownership), now, log: () => {} } as unknown as Department;
  }

  it("files one ready docs ticket for the Writer in the backlog, once per landed ticket", async () => {
    const dep = department();
    await landed(dep, 1, diff("package.json", ['+        "knoxchat.org.canary": {']));
    const r = await fileDocsFollowUp(dep, "KX-1");
    expect(r.ticket).toMatchObject({ type: "docs", state: "ready", assignee: "writer", reporter: "writer", scope: ["docs/**", "README.md"] });
    expect(r.ticket?.epicId).toBeUndefined();
    expect(r.ticket?.description).toMatch(/^Docs follow-up for KX-1\.\n\nKX-1: T1 \(EP-1\)/);
    expect(r.ticket?.acceptance.map((a) => a.text)).toEqual(["The setting `knoxchat.org.canary` is documented (purpose, default)"]);
    const again = await fileDocsFollowUp(dep, "KX-1");
    expect(again.skipped).toMatch(/already follows KX-1/);
    expect((await store.list("ticket")).rows.filter((t) => t.type === "docs")).toHaveLength(1);
  });

  it("files nothing without a trigger, for a docs ticket, or without a Writer", async () => {
    const dep = department();
    await landed(dep, 1, diff("src/x.ts", ["+const local = 1;"]));
    expect(await fileDocsFollowUp(dep, "KX-1")).toEqual({ triggers: [] });
    await landed(dep, 2, diff("package.json", ['+        "knoxchat.a.b": {']), { type: "docs" });
    expect((await fileDocsFollowUp(dep, "KX-2")).skipped).toMatch(/does not trigger another/);
    await landed(dep, 3, diff("package.json", ['+        "knoxchat.a.b": {']));
    expect((await fileDocsFollowUp(department("solo"), "KX-3")).skipped).toBe("no Writer seat");
  });
});
