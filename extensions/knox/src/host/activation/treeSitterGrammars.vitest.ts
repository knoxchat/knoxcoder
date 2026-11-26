/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import { existsSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

import { SHIPPED_TREE_SITTER_LANGUAGES } from "../../../scripts/nativeFilters.mts";
import {
  grammarLanguages,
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
});
