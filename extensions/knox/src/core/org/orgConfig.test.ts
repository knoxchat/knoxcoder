/** ORG-170: the Department settings tab reads and edits org.yaml safely. */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { realIde } from "../eval/org/hostFixtures";
import { customizeCharter, editOrgYaml, orgTextHash, readOrgConfig, writeOrgConfig } from "./orgConfig";
import { WORKSPACE_ORG_YAML } from "./orgChart";
import { loadBuiltinCharters } from "./roles/charter";
import { orgStorePath } from "./store/orgStore";

const ctx = { charters: loadBuiltinCharters(), preset: "standard" as const };
let tmp: string;
let ws: string;
const yamlFile = () => path.join(ws, WORKSPACE_ORG_YAML);
const opts = () => ({ preset: "standard", globalDir: tmp });
const write = (text: string) => {
  fs.mkdirSync(path.dirname(yamlFile()), { recursive: true });
  fs.writeFileSync(yamlFile(), text);
};

beforeEach(() => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-config-"));
  ws = path.join(tmp, "ws");
  fs.mkdirSync(ws);
});
afterEach(() => fs.rmSync(tmp, { recursive: true, force: true }));

describe("editOrgYaml", () => {
  const edit = (text: string | undefined, ...ops: Parameters<typeof editOrgYaml>[1][number][]) => editOrgYaml(text, ops, ctx);

  it("keeps comments and untouched keys", () => {
    const r = edit("# ours\nversion: 1\nheadcount:\n  seatsInFlight: 3 # few\n  worktrees: 6\n", { op: "set", path: ["headcount", "seatsInFlight"], value: 4 });
    expect(r).toEqual({ ok: true, text: "# ours\nversion: 1\nheadcount:\n  seatsInFlight: 4 # few\n  worktrees: 6\n" });
  });

  it("starts a file, an empty file, and a comment-only file", () => {
    for (const text of [undefined, "", "# nothing yet\n"]) {
      const r = edit(text, { op: "set", path: ["budget", "epicTokens"], value: 0 });
      expect(r.ok && r.text).toContain("version: 1");
      expect(r.ok && r.text).toContain("epicTokens: 0");
    }
  });

  it("writes the preset's rows out on the first row edit and pins that preset", () => {
    const r = edit("version: 1\n", { op: "set", path: ["seats", 0, "tier"], value: "mid" });
    expect(r.ok).toBe(true);
    expect(r.ok && r.text).toContain("preset: standard");
    expect(r.ok && r.text).toContain("charter: librarian");
    const back = edit(r.ok ? r.text : "", { op: "unset", path: ["seats"] });
    expect(back.ok && back.text).not.toContain("charter:");
  });

  it("does not change the shipped preset rows", () => {
    edit(undefined, { op: "set", path: ["teams", 0, "owns"], value: ["src/**"] });
    const again = edit(undefined, { op: "set", path: ["teams", 0, "name"], value: "Main" });
    expect(again.ok && again.text).toContain("**");
    expect(again.ok && again.text).not.toContain("src/**");
  });

  it("refuses a change that breaks the org", () => {
    const noRelease = edit("version: 1\n", { op: "unset", path: ["seats", 8] });
    expect(noRelease).toMatchObject({ ok: false });
    expect(!noRelease.ok && noRelease.error).toContain("release");
    expect(edit("version: 1\n", { op: "set", path: ["headcount", "seatsInFlight"], value: 99 }).ok).toBe(false);
    expect(edit("version: 1\n", { op: "add", path: ["riskyPaths"], value: "../outside/**" }).ok).toBe(false);
    expect(edit("version: 1\n", { op: "set", path: ["worktree", "link"], value: ["../x"] }).ok).toBe(false);
    expect(edit("a: [", { op: "unset", path: ["seats"] }).ok).toBe(false);
  });

  it("only edits known settings", () => {
    for (const p of [["version"], ["__proto__", "x"], ["seats", -1], ["teams", "constructor!"], []] as (string | number)[][]) {
      expect(edit("version: 1\n", { op: "set", path: p, value: 1 }).ok).toBe(false);
    }
  });
});

describe("the settings tab on disk", () => {
  it("reads the preset with the Department off and never opens the store", async () => {
    const c = await readOrgConfig(realIde(ws, { settings: { orgEnabled: false } }), opts());
    expect(c).toMatchObject({ preset: "standard", errors: [], seatsFromFile: false, teamsFromFile: false, file: { exists: false, hash: "" } });
    expect(c.problem).toContain("not a git repository");
    expect(c.charters.find((x) => x.name === "engineer")?.seats).toEqual(["engineer-1", "engineer-2"]);
    expect(fs.existsSync(orgStorePath(ws, tmp))).toBe(false);
    expect(fs.existsSync(yamlFile())).toBe(false);
  });

  it("saves, and refuses an edit made on an older file", async () => {
    const ide = realIde(ws);
    const first = await writeOrgConfig(ide, { hash: "", ops: [{ op: "set", path: ["headcount", "seatsInFlight"], value: 2 }] }, opts());
    expect(first.ok && first.config.headcount.seatsInFlight).toBe(2);
    const stale = await writeOrgConfig(ide, { hash: "", ops: [{ op: "set", path: ["headcount", "seatsInFlight"], value: 5 }] }, opts());
    expect(stale).toMatchObject({ ok: false, config: { headcount: { seatsInFlight: 2 } } });
    expect(fs.readFileSync(yamlFile(), "utf8")).toContain("seatsInFlight: 2");
  });

  it("leaves the file alone when the result is not a valid org", async () => {
    write("version: 1 # keep\n");
    const r = await writeOrgConfig(realIde(ws), { hash: orgTextHash("version: 1 # keep\n"), ops: [{ op: "set", path: ["seats"], value: [] }] }, opts());
    expect(r.ok).toBe(false);
    expect(fs.readFileSync(yamlFile(), "utf8")).toBe("version: 1 # keep\n");
  });

  it("shows why a broken file does not load", async () => {
    write("version: 1\nseats: [");
    expect((await readOrgConfig(realIde(ws), opts())).errors.length).toBeGreaterThan(0);
    write("version: 2\n");
    expect((await readOrgConfig(realIde(ws), opts())).errors.join()).toContain("version");
  });

  it("copies a charter into the workspace once", async () => {
    const ide = realIde(ws);
    const r = await customizeCharter(ide, "engineer", opts());
    expect(r.ok && r.config.charters.find((c) => c.name === "engineer")?.origin).toBe("workspace");
    const file = path.join(ws, ".knoxcoder/org/roles/engineer.md");
    fs.appendFileSync(file, "\nmine\n");
    expect((await customizeCharter(ide, "engineer", opts())).ok).toBe(true);
    expect(fs.readFileSync(file, "utf8")).toContain("mine");
    expect((await customizeCharter(ide, "../../x", opts())).ok).toBe(false);
  });
});
