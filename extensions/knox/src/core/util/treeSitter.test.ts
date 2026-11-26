import { execFileSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { beforeAll, describe, expect, it } from "vitest";

import { getParserForFile } from "./treeSitter.js";

const knoxRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");

describe("tree-sitter language wasm", { timeout: 180_000 }, () => {
  beforeAll(() => {
    execFileSync(process.execPath, [path.join(knoxRoot, "scripts/treeSitterGrammars.mts")], {
      cwd: knoxRoot,
      stdio: "inherit",
    });
  });

  it("loads HTML (dylink.0) and parses a document", async () => {
    const parser = await getParserForFile(
      "file:///tmp/index.html",
      "<html><body><h1>hi</h1></body></html>",
    );
    expect(parser, "HTML wasm missing or incompatible with web-tree-sitter 0.27").toBeDefined();
    const tree = parser!.parse("<div id='a'>hello</div>");
    expect(tree?.rootNode.type).toBe("document");
  });

  it("loads JavaScript and parses a function", async () => {
    const parser = await getParserForFile(
      "file:///tmp/app.js",
      "function hello() { return 1; }",
    );
    expect(parser, "JavaScript wasm missing or incompatible with web-tree-sitter 0.27").toBeDefined();
    const tree = parser!.parse("function hello() { return 1; }");
    expect(tree?.rootNode.type).toBe("program");
    expect(tree?.rootNode.toString()).toContain("function_declaration");
  });
});

