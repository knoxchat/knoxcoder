import { afterEach, describe, expect, it, vi } from "vitest";

import type { IDE } from "..";
import { gatherAutoContext } from "./autoContext";
import { resetDependencyGraphCacheForTests } from "./dependencyGraph";

const ROOT = "file:///tmp/ws";

function mockIde(files: Record<string, string>, openFiles: string[] = []): IDE {
  return {
    getWorkspaceDirs: vi.fn(async () => [ROOT]),
    getOpenFiles: vi.fn(async () => openFiles),
    fileExists: vi.fn(async (uri: string) => uri in files || Object.keys(files).some((k) => k === uri)),
    readFile: vi.fn(async (uri: string) => {
      if (!(uri in files)) {
        throw new Error(`missing ${uri}`);
      }
      return files[uri];
    }),
    getSearchResults: vi.fn(async () =>
      Object.keys(files)
        .map((path) => `${path}:1: match`)
        .join("\n"),
    ),
    listDir: vi.fn(async () => []),
  } as unknown as IDE;
}

describe("gatherAutoContext", () => {
  afterEach(() => {
    resetDependencyGraphCacheForTests();
  });

  it("calls getOpenFiles once and ranks files by content symbol overlap", async () => {
    const widget = `${ROOT}/src/widget.ts`;
    const other = `${ROOT}/src/other.ts`;
    const ide = mockIde({
      [widget]: "export class WidgetFactory {}\n",
      [other]: "export function unrelated() {}\n",
    });

    const items = await gatherAutoContext(
      "Please inspect `WidgetFactory` usage",
      ide,
      new Set(),
      "gpt-4",
      { maxFiles: 2, includeRelatedTests: false, includeRecentEdits: true },
    );

    expect(ide.getOpenFiles).toHaveBeenCalledTimes(1);
    expect(items[0]?.uri?.value).toBe(widget);
    expect(items.some((item) => item.content.includes("WidgetFactory"))).toBe(
      true,
    );
  });
});
