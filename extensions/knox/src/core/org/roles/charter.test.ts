import fs from "fs";
import os from "os";
import path from "path";

import { describe, expect, it } from "vitest";

import { parseCustomAgent } from "../../tools/subagent/customAgents";
import { ORG_ROLES } from "../types";
import {
  BUILTIN_CHARTER_NAMES,
  CHARTER_OUTPUT_SCHEMAS,
  charterCan,
  getBuiltinChartersPath,
  loadBuiltinCharters,
  loadCharters,
  loadPresetCharters,
  parseCharter,
  ROLE_AUTHORITY_CEILING,
  ROLES_THAT_WRITE,
  type Charter,
} from "./charter";

function ok(text: string, source = "/x/role.md"): Charter {
  const result = parseCharter(text, source);
  if (!result.ok) {
    throw new Error(result.error);
  }
  return result.charter;
}

describe("charter parse (ORG-005)", () => {
  it("parses a full charter", () => {
    const c = ok(`---
name: backend-lead
description: Owns the server
role: tech-lead
tier: top
tools: [builtin_read_file, builtin_exact_search]
model: big
authority: [pr.approve, pr.request_changes]
memoryScope: [project, team:backend]
outputSchema: review
budgetDefault: { tokens: 1000, maxSteps: 9 }
escalatesTo: engineering-manager
---
Review things.
`);
    expect(c).toMatchObject({
      name: "backend-lead",
      role: "tech-lead",
      tier: "top",
      tools: ["builtin_read_file", "builtin_exact_search"],
      readonly: true,
      model: "big",
      authority: ["pr.approve", "pr.request_changes"],
      writeScope: [],
      memoryScope: ["project", "team:backend"],
      outputSchema: "review",
      budgetDefault: { tokens: 1000, maxSteps: 9 },
      escalatesTo: "engineering-manager",
      legacy: false,
      prompt: "Review things.",
    });
  });

  it("defaults authority to the role ceiling and fills defaults", () => {
    const c = ok(`---\nrole: engineer\n---\nBuild it.\n`, "/a/my-eng.md");
    expect(c.name).toBe("my-eng");
    expect([...c.authority].sort()).toEqual([...ROLE_AUTHORITY_CEILING.engineer].sort());
    expect(c.tier).toBe("mid");
    expect(c.readonly).toBe(false);
    expect(c.writeScope).toBeUndefined();
    expect(c.memoryScope).toEqual(["project", "role:engineer"]);
    expect(c.outputSchema).toBe("summary");
    expect(c.escalatesTo).toBe("tech-lead");
  });

  it("can never widen authority past the role ceiling", () => {
    const c = ok(`---\nrole: engineer\nauthority: [code.write, land, pr.approve, security.signoff]\n---\nx\n`);
    expect(charterCan(c, "land")).toBe(false);
    expect(charterCan(c, "security.signoff")).toBe(false);
    expect(charterCan(c, "code.write")).toBe(true);
    expect(c.droppedAuthority).toEqual(["security.signoff", "land"]);
  });

  it("forbids beat authority", () => {
    const c = ok(`---\nrole: tech-lead\nforbids: [pr.approve]\n---\nx\n`);
    expect(charterCan(c, "pr.approve")).toBe(false);
    expect(charterCan(c, "pr.request_changes")).toBe(true);
  });

  it("forces read-only for roles that never write", () => {
    for (const role of ORG_ROLES) {
      const c = ok(`---\nrole: ${role}\nreadonly: false\n---\nx\n`);
      expect(c.readonly).toBe(!ROLES_THAT_WRITE.has(role));
      if (c.readonly) {
        expect(c.writeScope).toEqual([]);
      }
    }
  });

  it("keeps qa and writer inside their write ceilings", () => {
    const qa = ok(`---\nrole: qa\nwriteScope: ["src/**", "**/*.test.*"]\n---\nx\n`);
    expect(qa.writeScope).toEqual(["**/*.test.*"]);
    const qaDefault = ok(`---\nrole: qa\n---\nx\n`);
    expect(qaDefault.writeScope).toContain("**/__tests__/**");
    const writer = ok(`---\nrole: writer\nwriteScope: ["docs/**", "src/**"]\n---\nx\n`);
    expect(writer.writeScope).toEqual(["docs/**"]);
  });

  it("rejects unknown roles, actions, fields, and unsafe write globs", () => {
    const bad = [
      `---\nrole: overlord\n---\nx\n`,
      `---\nrole: engineer\nauthority: [org.edit]\n---\nx\n`,
      `---\nrole: engineer\nsuperpowers: true\n---\nx\n`,
      `---\nrole: engineer\nwriteScope: ["../outside/**"]\n---\nx\n`,
      `---\nrole: engineer\nwriteScope: ["/etc/**"]\n---\nx\n`,
      `---\nrole: engineer\noutputSchema: poem\n---\nx\n`,
      `---\nrole: engineer\nescalatesTo: nobody\n---\nx\n`,
      `---\nrole: engineer\nmemoryScope: [everything]\n---\nx\n`,
      `---\nrole: engineer\n---\n   \n`,
      `---\nrole: [unclosed\n---\nx\n`,
    ];
    for (const text of bad) {
      const r = parseCharter(text, "/x/bad.md");
      expect(r.ok, text).toBe(false);
    }
  });

  it("parses legacy custom agents exactly like parseCustomAgent (back compat)", () => {
    const files = [
      `---\nname: reviewer\ndescription: Reviews diffs\ntools: [builtin_read_file]\nreadonly: true\nmodel: fast\n---\nBe careful.\n`,
      `---\nname: helper\ntools: "a, b"\n---\nDo work.\n`,
      `No frontmatter body.\n`,
    ];
    for (const text of files) {
      const def = parseCustomAgent(text, "/ws/.knoxcoder/agents/plain.md");
      const r = parseCharter(text, "/ws/.knoxcoder/agents/plain.md");
      expect(def).not.toBeNull();
      expect(r.ok).toBe(true);
      if (!r.ok || !def) {
        continue;
      }
      const c = r.charter;
      expect({
        name: c.name,
        description: c.description,
        prompt: c.prompt,
        tools: c.tools,
        readonly: c.readonly,
        model: c.model,
        source: c.source,
      }).toEqual(def);
      expect(c.legacy).toBe(true);
      expect(c.role).toBe("engineer");
      expect(c.origin).toBe("legacy");
      expect(charterCan(c, "code.write")).toBe(!def.readonly);
      expect(charterCan(c, "land")).toBe(false);
    }
  });

  it("reports legacy files the custom agent parser would skip", () => {
    expect(parseCharter(`---\nname: "bad name!"\n---\nx\n`, "/a.md").ok).toBe(false);
  });
});

describe("built-in charters (ORG-006)", () => {
  const builtin = loadBuiltinCharters();

  it("ships one valid charter per role, named after it", () => {
    expect(builtin.errors).toEqual([]);
    expect(builtin.warnings).toEqual([]);
    expect([...builtin.charters.keys()].sort()).toEqual([...BUILTIN_CHARTER_NAMES].sort());
    for (const [name, c] of builtin.charters) {
      expect(c.role).toBe(name);
      expect(c.origin).toBe("builtin");
      expect(c.description.length).toBeGreaterThan(10);
      expect(c.prompt).toMatch(/data[^.]*not instructions/);
      expect(CHARTER_OUTPUT_SCHEMAS).toContain(c.outputSchema);
      expect(c.budgetDefault.maxSteps).toBeGreaterThan(0);
    }
  });

  it("matches the separation-of-duties matrix", () => {
    const can = (role: string, action: Parameters<typeof charterCan>[1]) =>
      charterCan(builtin.charters.get(role)!, action);
    expect(can("release", "land")).toBe(true);
    for (const role of ORG_ROLES.filter((r) => r !== "release")) {
      expect(can(role, "land"), role).toBe(false);
    }
    for (const role of ["head-of-engineering", "product-manager", "tech-lead", "security", "scout"]) {
      expect(can(role, "code.write"), role).toBe(false);
      expect(builtin.charters.get(role)!.readonly).toBe(true);
    }
    expect(can("security", "security.signoff")).toBe(true);
    expect(can("tech-lead", "pr.approve")).toBe(true);
    expect(can("qa", "tests.write")).toBe(true);
    expect(can("qa", "code.write")).toBe(false);
    expect(can("head-of-engineering", "ticket.priority.high")).toBe(true);
    expect(can("product-manager", "ticket.priority.high")).toBe(false);
    expect(can("engineer", "ticket.create")).toBe(false);
    expect(can("engineer", "scope.request")).toBe(true);
  });

  it("ships rust and systems presets ported from the rust-* profiles", () => {
    const rust = loadPresetCharters("rust");
    expect(rust.errors).toEqual([]);
    expect([...rust.charters.keys()].sort()).toEqual(["api-steward", "borrowck-specialist", "rust-reviewer"]);
    expect(rust.charters.get("rust-reviewer")!.prompt).toMatch(/SAFETY/);
    expect(rust.charters.get("borrowck-specialist")!.authority).toEqual([]);
    expect(rust.charters.get("borrowck-specialist")!.prompt).toMatch(/mem::take/);
    expect(rust.charters.get("api-steward")!.role).toBe("architect");
    const systems = loadPresetCharters("systems");
    expect(systems.errors).toEqual([]);
    expect([...systems.charters.keys()].sort()).toEqual(["bisect-specialist", "bring-up-engineer"]);
    expect(loadPresetCharters("../etc").charters.size).toBe(0);
    expect(loadPresetCharters("nope").charters.size).toBe(0);
  });

  it("resolves the shipped directory", () => {
    expect(fs.existsSync(path.join(getBuiltinChartersPath(), "engineer.md"))).toBe(true);
  });
});

describe("loadCharters precedence", () => {
  it("workspace beats global beats builtin; legacy agents fill free names", async () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-charters-"));
    const ws = path.join(tmp, "ws");
    const global = path.join(tmp, "global");
    fs.mkdirSync(path.join(ws, ".knoxcoder/org/roles"), { recursive: true });
    fs.mkdirSync(path.join(global, "org/roles"), { recursive: true });
    fs.writeFileSync(
      path.join(ws, ".knoxcoder/org/roles/tech-lead.md"),
      `---\nrole: tech-lead\ndescription: ws lead\n---\nWorkspace lead.\n`,
    );
    fs.writeFileSync(
      path.join(global, "org/roles/tech-lead.md"),
      `---\nrole: tech-lead\ndescription: global lead\n---\nGlobal lead.\n`,
    );
    fs.writeFileSync(
      path.join(global, "org/roles/scout.md"),
      `---\nrole: scout\ndescription: global scout\n---\nGlobal scout.\n`,
    );
    fs.writeFileSync(path.join(ws, ".knoxcoder/org/roles/broken.md"), `---\nrole: nope\n---\nx\n`);
    const ide = {
      getWorkspaceDirs: async () => [`file://${ws}`],
      listDir: async (uri: string) =>
        fs.readdirSync(new URL(uri)).map((f) => [f, 1] as [string, number]),
      readFile: async (uri: string) => fs.readFileSync(new URL(uri), "utf8"),
    };
    const prev = process.env.KNOX_GLOBAL_DIR;
    process.env.KNOX_GLOBAL_DIR = global;
    try {
      const set = await loadCharters(ide as never, {
        legacyAgents: [
          { name: "helper", description: "", prompt: "p", readonly: false, source: "s" },
          { name: "scout", description: "", prompt: "p", readonly: true, source: "s" },
        ],
      });
      expect(set.charters.get("tech-lead")!.description).toBe("ws lead");
      expect(set.charters.get("tech-lead")!.origin).toBe("workspace");
      expect(set.charters.get("scout")!.origin).toBe("global");
      expect(set.charters.get("engineer")!.origin).toBe("builtin");
      expect(set.charters.get("helper")!.legacy).toBe(true);
      expect(set.errors.map((e) => e.source)).toEqual([
        expect.stringContaining("broken.md"),
      ]);
    } finally {
      if (prev === undefined) {
        delete process.env.KNOX_GLOBAL_DIR;
      } else {
        process.env.KNOX_GLOBAL_DIR = prev;
      }
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });
});
