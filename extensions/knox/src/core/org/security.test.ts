import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { describe, expect, it } from "vitest";

import { securityReviewOutputSchema } from "./outputs";
import { addedLines, changeRequestPatchTriggers, pathTriggers, patchTriggers, securityTriggers } from "./security";
import { normaliseSecurityFindings, securityVerdict } from "./stages/security";
import { diffHash } from "./worktrees";

const patch = (file: string, added: string[], removed: string[] = []) =>
  [`diff --git a/${file} b/${file}`, `--- a/${file}`, `+++ b/${file}`, "@@ -1 +1 @@", ...removed.map((l) => `-${l}`), ...added.map((l) => `+${l}`), ""].join("\n");

describe("security triggers (ORG-100)", () => {
  it("fires on security paths, case-insensitively, and on the org's risky paths", () => {
    expect(pathTriggers(["src/core/tools/commandGuard.ts"])).toEqual(["src/core/tools/commandGuard.ts: command guard"]);
    expect(pathTriggers(["src/net/NetworkPolicy.ts", ".github/workflows/ci.yml", "Cargo.lock"])).toEqual([
      ".github/workflows/ci.yml: CI configuration",
      "Cargo.lock: dependency lockfile",
      "src/net/NetworkPolicy.ts: network policy",
    ]);
    expect(pathTriggers(["src/billing/charge.ts"], ["src/billing/**"])).toEqual(["src/billing/charge.ts: risky path src/billing/**"]);
    expect(pathTriggers(["src/cli.ts", "docs/guide.md", "test/cli.test.ts"])).toEqual([]);
  });

  it("scans only added lines: secrets, dependencies, process exec, eval, raw sockets", () => {
    expect(patchTriggers(patch("src/a.ts", ['import { execSync } from "node:child_process";']))).toEqual(["src/a.ts adds process execution"]);
    expect(patchTriggers(patch("src/a.ts", ["const f = new Function(code);"]))).toEqual(["src/a.ts adds dynamic code evaluation"]);
    expect(patchTriggers(patch("src/a.ts", ["const s = net.connect(80, host);"]))).toEqual(["src/a.ts adds a raw network connection"]);
    expect(patchTriggers(patch("package.json", ['    "left-pad": "^1.3.0",']))).toEqual(["package.json adds or changes 1 dependency"]);
    expect(patchTriggers(patch("Cargo.toml", ['serde = "1.0"', 'tokio = { version = "1", features = ["full"] }']))).toEqual(["Cargo.toml adds or changes 2 dependencies"]);
    expect(patchTriggers(patch("requirements.txt", ["requests==2.31.0"]))).toEqual(["requirements.txt adds or changes 1 dependency"]);
    expect(patchTriggers(patch("src/config.ts", ['const key = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGH";']))).toEqual(["src/config.ts adds a line that looks like a secret"]);
  });

  it("does not fire on removals or look-alikes", () => {
    expect(patchTriggers(patch("src/a.ts", [], ['import { execSync } from "node:child_process";']))).toEqual([]);
    expect(patchTriggers(patch("src/a.ts", ["const m = /x/.exec(text);", "const v = retrieval(x);", "evaluate(score);"]))).toEqual([]);
    expect(patchTriggers(patch("package.json", ['  "name": "knox",', '  "description": "an editor",']))).toEqual([]);
  });

  it("parses added lines per file and skips deleted files", () => {
    const two = `${patch("a.ts", ["x"])}${["diff --git a/b.ts b/b.ts", "--- a/b.ts", "+++ /dev/null", "@@ -1 +0,0 @@", "-gone", ""].join("\n")}`;
    expect([...addedLines(two)]).toEqual([["a.ts", ["x"]]]);
  });

  it("combines ticket risk, paths, and patch", () => {
    expect(securityTriggers({ ticket: { risk: "L3", type: "feature" }, paths: [] })).toEqual({ required: true, reasons: ["ticket is L3"] });
    expect(securityTriggers({ ticket: { risk: "L1", type: "feature" }, paths: ["src/cli.ts"], patch: patch("src/cli.ts", ["ok"]) })).toEqual({ required: false, reasons: [] });
  });

  it("reads a CR patch only when it matches the head hash", () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-sec-"));
    try {
      const body = patch("src/a.ts", ["eval(input);"]);
      const file = path.join(tmp, "p.patch");
      fs.writeFileSync(file, body);
      expect(changeRequestPatchTriggers({ headDiffHash: diffHash(body), patchPath: file })).toEqual(["src/a.ts adds dynamic code evaluation"]);
      expect(changeRequestPatchTriggers({ headDiffHash: `sha256:${"0".repeat(64)}`, patchPath: file })).toEqual([]);
      expect(changeRequestPatchTriggers({ headDiffHash: diffHash("other"), patchPath: path.join(tmp, "missing") })).toEqual([]);
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });
});

describe("security verdict (ORG-100)", () => {
  it("maps severities and forces a block on critical / high", () => {
    const out = securityReviewOutputSchema.parse({
      verdict: "approve",
      findings: [
        { file: "src/a.ts", severity: "high", message: "x" },
        { file: "src/b.ts", line: 2, severity: "low", message: "y" },
      ],
    });
    const findings = normaliseSecurityFindings(out);
    expect(findings.map((f) => f.severity)).toEqual(["major", "nit"]);
    expect(securityVerdict(out, findings)).toBe("block");
    const low = securityReviewOutputSchema.parse({ verdict: "approve", findings: [{ file: "src/b.ts", severity: "medium", message: "y" }] });
    expect(securityVerdict(low, normaliseSecurityFindings(low))).toBe("approve");
  });
});
