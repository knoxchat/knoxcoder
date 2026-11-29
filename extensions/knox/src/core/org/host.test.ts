import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { IDE, ILLM, Tool } from "..";
import { BuiltInToolNames } from "../tools/builtIn";
import { OrgViewRuntime, runDepartment } from "../core/org";
import type { CoreRuntime } from "../core/runtime";
import { permissionCheckedGate, seatSessionCatalog } from "./host";
import {
  dismissSeatJob,
  endSeatRun,
  killSeatJob,
  listSeatJobs,
  resetSeatJobs,
  seatJobFinished,
  seatJobStarted,
  seatRunSignal,
  startSeatRun,
  subscribeSeatJobs,
} from "./jobs";

const tool = (name: string, readonly = false): Tool =>
  ({ type: "function", displayTitle: name, readonly, group: "x", function: { name, description: name } }) as unknown as Tool;

const CATALOG = [
  tool(BuiltInToolNames.ReadFile, true),
  tool(BuiltInToolNames.EditFile),
  tool(BuiltInToolNames.RunTerminalCommand),
  tool(BuiltInToolNames.AskUser),
];

describe("seat catalog follows the session permission mode", () => {
  it("drops shell-class tools in Edits mode and keeps them in Auto", () => {
    const names = (mode: "acceptEdits" | "fullAuto") => seatSessionCatalog(CATALOG, mode).map((t) => t.function.name);
    expect(names("acceptEdits")).not.toContain(BuiltInToolNames.RunTerminalCommand);
    expect(names("fullAuto")).toContain(BuiltInToolNames.RunTerminalCommand);
    expect(names("acceptEdits")).toContain(BuiltInToolNames.EditFile);
  });

  it("drops tools the user disabled or set to ask, in any mode", () => {
    const names = seatSessionCatalog(CATALOG, "fullAuto", {
      [BuiltInToolNames.EditFile]: "disabled",
      [BuiltInToolNames.RunTerminalCommand]: "allowedWithPermission",
    }).map((t) => t.function.name);
    expect(names).not.toContain(BuiltInToolNames.EditFile);
    expect(names).not.toContain(BuiltInToolNames.RunTerminalCommand);
  });

  it("refuses at call time what the session would ask about, and passes the rest through", async () => {
    const calls: string[] = [];
    const inner = async (t: Tool) => {
      calls.push(t.function.name);
      return [];
    };
    const call = { extras: {} as never, narrowing: {} as never, roots: ["/w"] };
    const edits = permissionCheckedGate(inner, "acceptEdits");
    await expect(edits(tool(BuiltInToolNames.RunTerminalCommand), { command: "ls" }, call)).rejects.toThrow(/cannot ask/);
    await expect(edits(tool(BuiltInToolNames.AskUser), { question: "?" }, call)).rejects.toThrow(/cannot ask/);
    await edits(tool(BuiltInToolNames.ReadFile, true), { filepath: "a.ts" }, call);
    const auto = permissionCheckedGate(inner, "fullAuto");
    await auto(tool(BuiltInToolNames.RunTerminalCommand), { command: "ls" }, call);
    expect(calls).toEqual([BuiltInToolNames.ReadFile, BuiltInToolNames.RunTerminalCommand]);
  });
});

describe("seat jobs (ORG-046)", () => {
  beforeEach(() => resetSeatJobs());

  it("lists seat rows, and Kill aborts the whole run", () => {
    const events: string[] = [];
    subscribeSeatJobs((event, job) => events.push(`${event}:${job.status}`));
    const run = startSeatRun("r1");
    const a = seatJobStarted("r1", "engineer-1", "KX-1 change", 1);
    expect(listSeatJobs()).toEqual([expect.objectContaining({ id: a, kind: "seat", status: "running" })]);
    expect(dismissSeatJob(a)).toBe(false);
    expect(killSeatJob(a)).toBe(true);
    expect(run.signal.aborted).toBe(true);
    seatJobFinished(a, true, undefined, 2);
    expect(listSeatJobs()[0].status).toBe("killed");
    expect(events).toEqual(["started:running", "completed:killed"]);
    expect(dismissSeatJob(a)).toBe(true);
    endSeatRun("r1");
    expect(seatRunSignal("r1")).toBeUndefined();
    expect(killSeatJob("seat:nope")).toBe(false);
  });

  it("marks a finished seat exited or failed", () => {
    startSeatRun("r2");
    const a = seatJobStarted("r2", "qa", "KX-2 test_report");
    const b = seatJobStarted("r2", "tech-lead", "KX-2 review");
    seatJobFinished(a, true);
    seatJobFinished(b, false, "no verdict");
    expect(listSeatJobs().map((j) => j.status)).toEqual(["exited", "failed"]);
  });
});

describe("org/run (ORG-045)", () => {
  let tmp: string;
  let ws: string;

  beforeEach(() => {
    tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-run-"));
    ws = path.join(tmp, "ws");
    fs.mkdirSync(ws);
  });

  afterEach(() => {
    fs.rmSync(tmp, { recursive: true, force: true });
  });

  function fakeCore(settings: Record<string, unknown>): { core: CoreRuntime; runtime: OrgViewRuntime; modelAsked: () => boolean } {
    let asked = false;
    const ide = {
      getIdeSettings: async () => settings,
      getWorkspaceDirs: async () => [ws],
      fileExists: async () => false,
      readFile: async () => "",
      listDir: async () => [],
      showToast: async () => undefined,
    } as unknown as IDE;
    const core = {
      ide,
      configHandler: {
        loadConfig: async () => {
          asked = true;
          return { config: { selectedModelByRole: { chat: { title: "m" } }, tools: [] } };
        },
        llmFromTitle: async () => ({ title: "m", model: "m" }) as unknown as ILLM,
      },
      send: () => "",
    } as unknown as CoreRuntime;
    return { core, runtime: new OrgViewRuntime(ide, () => {}, { globalDir: tmp }), modelAsked: () => asked };
  }

  it("is refused when the Department is off", async () => {
    const { core, runtime } = fakeCore({});
    expect(await runDepartment(core, runtime, { message: "Add OAuth login" })).toMatchObject({ kind: "error" });
    await runtime.dispose();
  });

  it("answers fast_path for L0 without loading a model or writing", async () => {
    const { core, runtime, modelAsked } = fakeCore({ orgEnabled: true, orgPreset: "solo" });
    const r = await runDepartment(core, runtime, { message: "fix the typo in docs/guide.md" });
    expect(r).toMatchObject({ kind: "fast_path", level: "L0" });
    expect(modelAsked()).toBe(false);
    const loaded = await runtime.load();
    expect(loaded.ok && (await loaded.ctx.store.latestSeq())).toBe(0);
    await runtime.dispose();
  });

  it("needs a message", async () => {
    const { core, runtime } = fakeCore({ orgEnabled: true });
    expect(await runDepartment(core, runtime, { message: "  " })).toMatchObject({ kind: "error" });
    await runtime.dispose();
  });
});
