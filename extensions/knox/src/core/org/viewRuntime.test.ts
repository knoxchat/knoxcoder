import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { IDE } from "..";
import { OrgViewRuntime } from "../core/org";
import { orgStorePath } from "./store/orgStore";

let tmp: string;
let ws: string;

function fakeIde(settings: Record<string, unknown>, dirs: string[]): IDE {
  return {
    getIdeSettings: async () => settings,
    getWorkspaceDirs: async () => dirs,
    fileExists: async () => false,
    readFile: async () => "",
    listDir: async () => [],
  } as unknown as IDE;
}

beforeEach(() => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-view-"));
  ws = path.join(tmp, "ws");
  fs.mkdirSync(ws);
});

afterEach(() => {
  fs.rmSync(tmp, { recursive: true, force: true });
});

describe("Department view runtime (ORG-040)", () => {
  it("answers disabled and never opens the store when the setting is off", async () => {
    const rt = new OrgViewRuntime(fakeIde({}, [ws]), () => {}, { globalDir: tmp });
    const snap = await rt.board();
    expect(snap).toMatchObject({ enabled: false, ok: false, cards: [] });
    expect(fs.existsSync(orgStorePath(ws, tmp))).toBe(false);
    await rt.dispose();
  });

  it("needs a folder", async () => {
    const rt = new OrgViewRuntime(fakeIde({ orgEnabled: true }, []), () => {}, { globalDir: tmp });
    expect(await rt.board()).toMatchObject({ enabled: true, ok: false });
    await rt.dispose();
  });

  it("loads the preset chart, then pushes an update when the log moves", async () => {
    const pushed: number[] = [];
    const rt = new OrgViewRuntime(fakeIde({ orgEnabled: true, orgPreset: "solo" }, [ws]), (seq) => pushed.push(seq), {
      globalDir: tmp,
      pollMs: 10,
    });
    const snap = await rt.board();
    expect(snap).toMatchObject({ enabled: true, ok: true, preset: "solo", seq: 0 });
    expect(snap.seats).toHaveLength(4);
    const loaded = await rt.load();
    if (!loaded.ok) {
      throw new Error("load");
    }
    await loaded.ctx.store.put(
      "epic",
      { schemaVersion: 1, id: "EP-1", title: "E", intent: "x", state: "open", createdAt: 1, updatedAt: 1 },
      { actor: "head-of-engineering" },
    );
    for (let i = 0; i < 100 && !pushed.length; i++) {
      await new Promise((r) => setTimeout(r, 10));
    }
    expect(pushed).toEqual([1]);
    await rt.dispose();
  });
});
