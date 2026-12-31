import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { describe, expect, it } from "vitest";

import {
  createCommandDependencyAuditor,
  DEFAULT_DEPENDENCY_POLICY,
  dependencyChanges,
  dependencyFindings,
  formatDependencyEvidence,
  gatherDependencyEvidence,
  licenseVerdict,
  localLicenseLookup,
  parseCargoAudit,
} from "./dependencies";
import { buildOrgChart } from "./orgChart";
import { loadBuiltinCharters } from "./roles/charter";

const patch = (file: string, added: string[], removed: string[] = []) =>
  [`diff --git a/${file} b/${file}`, `--- a/${file}`, `+++ b/${file}`, "@@ -1 +1 @@", ...removed.map((l) => `-${l}`), ...added.map((l) => `+${l}`), ""].join("\n");

describe("dependency changes (ORG-101)", () => {
  it("reads added and upgraded deps per ecosystem, and ignores moves and metadata", () => {
    const p =
      patch("package.json", ['    "left-pad": "^1.3.0",', '    "zod": "^4.1.0",', '    "chalk": "^5.0.0"', '  "version": "2.0.0",'], ['    "zod": "^3.22.0",', '    "chalk": "^5.0.0",']) +
      patch("Cargo.toml", ['serde = "1.0.200"', 'tokio = { version = "1.40", features = ["full"] }', 'edition = "2024"']) +
      patch("go.mod", ["require golang.org/x/net v0.30.0"]) +
      patch("requirements.txt", ["requests==2.32.0"]);
    expect(dependencyChanges(p).map((c) => `${c.ecosystem} ${c.manifest} ${c.kind} ${c.name} ${c.from ?? "-"} ${c.to}`)).toEqual([
      "cargo Cargo.toml added serde - 1.0.200",
      "cargo Cargo.toml added tokio - 1.40",
      "go go.mod added golang.org/x/net - v0.30.0",
      "npm package.json added left-pad - ^1.3.0",
      "npm package.json upgraded zod ^3.22.0 ^4.1.0",
      "pip requirements.txt added requests - ==2.32.0",
    ]);
    expect(dependencyChanges(patch("src/a.ts", ['"x": "1.0"']))).toEqual([]);
  });

  it("uses the enclosing section when the hunk shows it", () => {
    const pkg = ["diff --git a/package.json b/package.json", "--- a/package.json", "+++ b/package.json", "@@ -1,8 +1,9 @@", " {", '   "engines": {', '+    "node": ">=20"', "   },", '   "dependencies": {', '+    "yaml": "^2.5.0",', '     "zod": "^4.1.0"', "   }", " }", ""].join("\n");
    expect(dependencyChanges(pkg).map((c) => c.name)).toEqual(["yaml"]);
    const cargo = ["diff --git a/Cargo.toml b/Cargo.toml", "--- a/Cargo.toml", "+++ b/Cargo.toml", "@@ -1,5 +1,6 @@", " [package]", '+version = "0.2.0"', " [dev-dependencies]", '+proptest = "1.5"', ""].join("\n");
    expect(dependencyChanges(cargo).map((c) => c.name)).toEqual(["proptest"]);
  });
});

describe("license verdicts (ORG-101)", () => {
  const policy = DEFAULT_DEPENDENCY_POLICY;
  it("judges SPDX expressions conservatively", () => {
    expect(licenseVerdict("MIT", policy)).toBe("allowed");
    expect(licenseVerdict("MIT OR Apache-2.0", policy)).toBe("allowed");
    expect(licenseVerdict("MIT/Apache-2.0", policy)).toBe("allowed");
    expect(licenseVerdict("(MIT AND AGPL-3.0-only)", policy)).toBe("denied");
    expect(licenseVerdict("AGPL-3.0-only OR SSPL-1.0", policy)).toBe("denied");
    expect(licenseVerdict("AGPL-3.0-only OR MIT", policy)).toBe("allowed");
    expect(licenseVerdict("GPL-3.0-only", policy)).toBe("unknown");
    expect(licenseVerdict("Apache-2.0 WITH LLVM-exception", policy)).toBe("allowed");
    expect(licenseVerdict(undefined, policy)).toBe("unknown");
    expect(licenseVerdict("GPL-3.0-only", { ...policy, allowLicenses: [...policy.allowLicenses, "GPL-3.0-*"] })).toBe("allowed");
  });

  it("org.yaml adds to the lists and opts in to npm audit", () => {
    const built = buildOrgChart({ version: 1, dependencies: { allowLicenses: ["GPL-3.0-only"], audit: { npm: true } } }, loadBuiltinCharters(), { preset: "standard" });
    expect(built.ok && built.chart.dependencies).toMatchObject({ audit: { npm: true, cargo: true } });
    expect(built.ok && built.chart.dependencies?.allowLicenses).toContain("MIT");
    expect(built.ok && built.chart.dependencies?.allowLicenses).toContain("GPL-3.0-only");
    expect(buildOrgChart({ version: 1, dependencies: { audit: { yarn: true } } }, loadBuiltinCharters(), { preset: "standard" }).ok).toBe(false);
  });

  it("reads npm licenses from node_modules on disk only", () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-deps-"));
    try {
      fs.mkdirSync(path.join(root, "node_modules", "@scope", "pkg"), { recursive: true });
      fs.writeFileSync(path.join(root, "node_modules", "@scope", "pkg", "package.json"), JSON.stringify({ license: "ISC" }));
      const change = { ecosystem: "npm" as const, manifest: "package.json", name: "@scope/pkg", to: "1.0.0", kind: "added" as const };
      expect(localLicenseLookup(root, change)).toBe("ISC");
      expect(localLicenseLookup(root, { ...change, name: "missing" })).toBeUndefined();
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });
});

describe("audits and findings (ORG-101)", () => {
  it("never runs npm audit unless opted in, and treats a tool that printed nothing as not audited", async () => {
    const ran: string[] = [];
    const auditor = createCommandDependencyAuditor({
      run: async (command) => {
        ran.push(command);
        return command.startsWith("cargo") ? { exitCode: 1, output: "error: no such command: `audit`" } : { exitCode: 1, output: JSON.stringify({ metadata: { vulnerabilities: { critical: 1, high: 0, moderate: 2, low: 0 } } }) };
      },
    });
    const off = await auditor.audit("/ws", new Set(["npm", "cargo"]), DEFAULT_DEPENDENCY_POLICY);
    expect(ran).toEqual(["cargo audit --no-fetch --json"]);
    expect(off.map((a) => [a.tool, a.ran])).toEqual([
      ["npm audit", false],
      ["cargo audit", false],
    ]);
    const on = await auditor.audit("/ws", new Set(["npm"]), { ...DEFAULT_DEPENDENCY_POLICY, audit: { npm: true, cargo: false } });
    expect(on[0]).toMatchObject({ ran: true, counts: { critical: 1, moderate: 2 } });
    expect(parseCargoAudit('{"vulnerabilities":{"found":true,"count":2,"list":[]}}')).toEqual({ critical: 0, high: 2, moderate: 0, low: 0 });
  });

  it("turns denied licenses and critical / high advisories into blockers, unknown licenses into minors", async () => {
    const p = patch("package.json", ['    "bad": "^1.0.0",', '    "odd": "^1.0.0",', '    "fine": "^1.0.0",']);
    const licenses: Record<string, string> = { bad: "AGPL-3.0-only", fine: "MIT" };
    const evidence = (await gatherDependencyEvidence({
      root: "/ws",
      patch: p,
      lookup: (_root, c) => licenses[c.name],
      auditor: { audit: async () => [{ tool: "npm audit", command: "npm audit --json", ran: true, counts: { critical: 0, high: 1, moderate: 0, low: 0 }, note: "ran" }] },
    }))!;
    expect(dependencyFindings(evidence).map((f) => `${f.severity} ${f.message}`)).toEqual([
      "blocker bad ^1.0.0: license AGPL-3.0-only is on the org's deny list",
      "minor odd ^1.0.0: license could not be read locally; confirm it before landing",
      "blocker npm audit: 0 critical, 1 high advisories",
    ]);
    expect(formatDependencyEvidence(evidence)).toContain("- fine: MIT → allowed");
    expect(await gatherDependencyEvidence({ root: "/ws", patch: patch("src/a.ts", ["x"]) })).toBeUndefined();
  });
});
