/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

import { SHIPPED_TREE_SITTER_LANGUAGES, treeSitterWasmFileName } from "../../../scripts/nativeFilters.mts";
import {
  TREE_SITTER_CLI_SPEC,
  TREE_SITTER_CLI_VERSION,
  TREE_SITTER_GRAMMAR_PACKAGES,
  TREE_SITTER_WASM_VENDOR_DIR,
  cliBuiltGrammarLanguages,
  grammarLanguages,
  npmCliJsPath,
  npmExecFile,
  seedTreeSitterWasmCacheFromVendor,
  treeSitterCliAssetUrl,
  wasmHasDylink0,
} from "../../../scripts/treeSitterGrammars.mts";

function repoRoot(): string {
  let dir = dirname(fileURLToPath(import.meta.url));
  for (let i = 0; i < 12; i++) {
    if (
      existsSync(join(dir, "product.json")) &&
      existsSync(join(dir, "extensions", "knox", "package.json"))
    ) {
      return dir;
    }
    const parent = dirname(dir);
    if (parent === dir) {
      break;
    }
    dir = parent;
  }
  return join(dirname(fileURLToPath(import.meta.url)), "../../../../../");
}

function repoFile(rel: string): string {
  return join(repoRoot(), rel);
}

describe("tree-sitter grammar sources", () => {
  it("pins a source for every shipped language and none extra", () => {
    expect([...grammarLanguages()].sort()).toEqual([...SHIPPED_TREE_SITTER_LANGUAGES].sort());
  });

  it("detects dylink.0 vs the legacy dylink section", () => {
    expect(wasmHasDylink0(Buffer.from("xxdylink.0yy"))).toBe(true);
    expect(wasmHasDylink0(Buffer.from("dylink\x00legacy"))).toBe(false);
  });

  it("copy-native fetches dylink.0 grammars instead of tree-sitter-wasms 0.1.13", () => {
    const script = readFileSync(repoFile("extensions/knox/scripts/copy-native.mts"), "utf8");
    expect(script).toContain("ensureTreeSitterWasms");
    expect(script).not.toContain("node_modules/tree-sitter-wasms");
  });

  it("runs tree-sitter-cli install.js itself instead of npx with ignore-scripts", () => {
    const script = readFileSync(repoFile("extensions/knox/scripts/treeSitterGrammars.mts"), "utf8");
    expect(TREE_SITTER_CLI_SPEC).toMatch(/^tree-sitter-cli@\d+\.\d+\.\d+$/);
    expect(TREE_SITTER_CLI_SPEC).toBe(`tree-sitter-cli@${TREE_SITTER_CLI_VERSION}`);
    expect(script).toContain("execFileSync(process.execPath, [installJs]");
    expect(script).toContain("execFileSync(process.execPath, [cliJs, 'build', '--wasm', grammarDir]");
    expect(script).toContain("install.js");
    expect(script).toContain("--retry-all-errors");
    expect(script).toContain("seedTreeSitterWasmCacheFromVendor");
    expect(script).not.toContain("npx");
  });

  it("maps tree-sitter-cli GitHub assets the same way install.js does", () => {
    const version = TREE_SITTER_CLI_VERSION;
    expect(treeSitterCliAssetUrl("linux", "x64")).toBe(
      `https://github.com/tree-sitter/tree-sitter/releases/download/v${version}/tree-sitter-linux-x64.gz`,
    );
    expect(treeSitterCliAssetUrl("linux", "arm64")).toBe(
      `https://github.com/tree-sitter/tree-sitter/releases/download/v${version}/tree-sitter-linux-arm64.gz`,
    );
    expect(treeSitterCliAssetUrl("darwin", "arm64")).toBe(
      `https://github.com/tree-sitter/tree-sitter/releases/download/v${version}/tree-sitter-macos-arm64.gz`,
    );
    expect(treeSitterCliAssetUrl("win32", "x64")).toBe(
      `https://github.com/tree-sitter/tree-sitter/releases/download/v${version}/tree-sitter-windows-x64.gz`,
    );
    expect(() => treeSitterCliAssetUrl("sunos", "x64")).toThrow(/no tree-sitter-cli GitHub asset/);
  });

  it("seeds the wasm cache from vendored CLI-built grammars", () => {
    const cache = mkdtempSync(join(tmpdir(), "knox-ts-cache-"));
    const vendor = mkdtempSync(join(tmpdir(), "knox-ts-vendor-"));
    try {
      writeFileSync(join(vendor, "tree-sitter-elisp.wasm"), Buffer.from("xxdylink.0yy"));
      const { seeded, missing } = seedTreeSitterWasmCacheFromVendor(cache, vendor, ["elisp", "elm"]);
      expect(seeded).toEqual(["elisp"]);
      expect(missing).toEqual(["elm"]);
      expect(wasmHasDylink0(readFileSync(join(cache, "tree-sitter-elisp.wasm")))).toBe(true);
    } finally {
      rmSync(cache, { recursive: true, force: true });
      rmSync(vendor, { recursive: true, force: true });
    }
  });

  it("vendors a dylink.0 wasm for every grammar that needs tree-sitter-cli", () => {
    const languages = cliBuiltGrammarLanguages();
    expect(languages.sort()).toEqual(["elisp", "elm", "ql", "systemrdl"]);
    for (const language of languages) {
      const file = join(TREE_SITTER_WASM_VENDOR_DIR, treeSitterWasmFileName(language));
      expect(existsSync(file), file).toBe(true);
      expect(wasmHasDylink0(readFileSync(file)), file).toBe(true);
    }
    const ignore = readFileSync(repoFile("extensions/knox/.vscodeignore"), "utf8");
    expect(ignore).toMatch(/^\/vendor\/\*\*/m);
  });

  it("invokes npm through node npm-cli.js, never bare npm.cmd", () => {
    const node = "/hosted/node.exe";
    const cli = npmCliJsPath(node);
    expect(cli.replaceAll("\\", "/")).toMatch(/node_modules\/npm\/bin\/npm-cli\.js$/);

    const viaCli = npmExecFile(["install", "tree-sitter-html@0.23.2"], {
      platform: "win32",
      execPath: node,
      npmCliExists: () => true,
    });
    expect(viaCli).toEqual({
      file: node,
      argv: [cli, "install", "tree-sitter-html@0.23.2"],
      shell: false,
    });

    const winFallback = npmExecFile(["--version"], {
      platform: "win32",
      execPath: node,
      npmCliExists: () => false,
    });
    expect(winFallback).toEqual({ file: "npm.cmd", argv: ["--version"], shell: true });

    const posixFallback = npmExecFile(["--version"], {
      platform: "linux",
      execPath: node,
      npmCliExists: () => false,
    });
    expect(posixFallback).toEqual({ file: "npm", argv: ["--version"], shell: false });
  });

  it("can run npm --version through npmExecFile", () => {
    const { file, argv, shell } = npmExecFile(["--version"]);
    expect(file.endsWith(".cmd")).toBe(shell);
    const out = execFileSync(file, argv, {
      encoding: "utf8",
      shell,
      windowsHide: true,
    });
    expect(out.trim()).toMatch(/^\d+\.\d+/);
  });

  it("core tree-sitter tests only fetch html and javascript wasm", () => {
    const source = readFileSync(repoFile("extensions/knox/src/core/util/treeSitter.test.ts"), "utf8");
    expect(source).toContain('scripts/treeSitterGrammars.mts"), "html", "javascript"');
    expect(source).not.toMatch(
      /execFileSync\(\s*process\.execPath\s*,\s*\[\s*path\.join\(\s*knoxRoot\s*,\s*["']scripts\/treeSitterGrammars\.mts["']\s*\)\s*\]/,
    );
    for (const language of ["html", "javascript"] as const) {
      const pkg = TREE_SITTER_GRAMMAR_PACKAGES.find((entry) =>
        entry.languages.some((item) => item.language === language),
      );
      expect(pkg, language).toBeDefined();
      expect(pkg?.build, language).toBeFalsy();
    }
  });

  it("knox CI scripts never execFile a .cmd without going through Node", () => {
    const scriptsDir = repoFile("extensions/knox/scripts");
    const bareCmd = /(?:execFileSync|spawnSync|execFile)\(\s*(?:npmCommand\s*\(|['"`][^'"`]*\.cmd['"`])/;
    for (const name of readdirSync(scriptsDir)) {
      if (!name.endsWith(".mts") && !name.endsWith(".mjs") && !name.endsWith(".js")) {
        continue;
      }
      const source = readFileSync(join(scriptsDir, name), "utf8");
      expect(source, name).not.toMatch(bareCmd);
      expect(source, name).not.toContain("npx.cmd");
    }
    const mcGate = readFileSync(join(scriptsDir, "mc-gate.mts"), "utf8");
    expect(mcGate).toContain("node_modules");
    expect(mcGate).toContain("vitest.mjs");
    expect(mcGate).toContain("process.execPath");

    const knoxCi = readFileSync(repoFile("../.github/workflows/knox-ci.yml"), "utf8");
    expect(knoxCi).toContain("os: [ubuntu-22.04, windows-2022]");
    expect(knoxCi).toContain("npm run test:core");
    expect(knoxCi).toContain("npm run test:host");

    const nightly = readFileSync(repoFile("../.github/workflows/knox-nightly.yml"), "utf8");
    expect(nightly).toContain("node node_modules/vitest/vitest.mjs");
    expect(nightly).not.toMatch(/\bnpx vitest\b/);
  });
});
