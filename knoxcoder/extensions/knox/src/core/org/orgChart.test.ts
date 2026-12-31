import fs from "fs";
import os from "os";
import path from "path";

import { describe, expect, it } from "vitest";

import {
  buildOrgChart,
  loadOrgChart,
  ORG_PRESETS,
  parseOrgYamlText,
  resolveOrgPreset,
  withPresetCharters,
  type OrgChartResult,
} from "./orgChart";
import { LearnedOwnership, OwnershipMap, pathMatchesGlob } from "./ownership";
import { loadBuiltinCharters } from "./roles/charter";

const builtin = loadBuiltinCharters();

function chartOk(result: OrgChartResult) {
  if (!result.ok) {
    throw new Error(result.errors.map((e) => e.message).join("\n"));
  }
  return result.chart;
}

function messages(result: OrgChartResult): string {
  return result.ok ? "" : result.errors.map((e) => e.message).join("\n");
}

describe("org chart presets (ORG-007)", () => {
  it("every preset validates against the shipped charters", () => {
    for (const preset of ORG_PRESETS) {
      const chart = chartOk(buildOrgChart(undefined, withPresetCharters(builtin, preset), { preset }));
      expect(chart.preset).toBe(preset);
      expect(chart.fromFile).toBe(false);
      expect(chart.seats.filter((s) => s.charter.role === "head-of-engineering")).toHaveLength(1);
      expect(chart.seats.some((s) => s.charter.role === "release")).toBe(true);
      expect(chart.headcount).toEqual({ seatsInFlight: 3, worktrees: 6, background: 2 });
      expect(chart.riskyPaths).toContain(".github/**");
    }
  });

  it("solo has 4 seats; standard staffs the full roster", () => {
    const solo = chartOk(buildOrgChart(undefined, builtin, { preset: "solo" }));
    expect(solo.seats).toHaveLength(4);
    const standard = chartOk(buildOrgChart(undefined, builtin, { preset: "standard" }));
    const ids = standard.seats.map((s) => s.seat.id);
    expect(ids).toContain("engineer-1");
    expect(ids).toContain("engineer-2");
    expect(ids).toContain("scout-2");
    expect(standard.seats.find((s) => s.seat.id === "security")!.onDemand).toBe(true);
    expect(standard.seats.find((s) => s.seat.id === "librarian")!.background).toBe(true);
    const core = standard.teams.find((t) => t.id === "core")!;
    expect(core.lead).toBe("tech-lead");
    expect(core.seats).toContain("engineer-1");
    const eng = standard.seats.find((s) => s.seat.id === "engineer-1")!.seat;
    expect(eng.memoryScope).toEqual(["project", "role:engineer", "team:core"]);
    expect(eng.status).toBe("idle");
  });

  it("rust and systems presets need their preset charters", () => {
    expect(buildOrgChart(undefined, builtin, { preset: "rust" }).ok).toBe(false);
    const rust = chartOk(buildOrgChart(undefined, withPresetCharters(builtin, "rust"), { preset: "rust" }));
    expect(rust.teams[0].lead).toBe("rust-reviewer");
    expect(rust.seats.map((s) => s.seat.id)).toContain("borrowck-specialist");
    const systems = chartOk(
      buildOrgChart(undefined, withPresetCharters(builtin, "systems"), { preset: "systems" }),
    );
    expect(systems.riskyPaths).toContain("**/Kconfig");
  });

  it("auto resolves from workspace hints", () => {
    expect(resolveOrgPreset("auto", { systems: true, cargo: true })).toBe("systems");
    expect(resolveOrgPreset("auto", { cargo: true })).toBe("rust");
    expect(resolveOrgPreset("auto", {})).toBe("standard");
    expect(resolveOrgPreset("solo")).toBe("solo");
    expect(resolveOrgPreset("nonsense")).toBe("standard");
  });
});

describe("org.yaml validation (ORG-007)", () => {
  const good = {
    version: 1,
    headcount: { seatsInFlight: 4, worktrees: 8 },
    riskyPaths: ["src/billing/**"],
    teams: [
      { id: "backend", name: "Backend", lead: "be-lead", owns: ["src/server/**"] },
      { id: "web", name: "Web", lead: "web-lead", owns: ["src/web/**"] },
    ],
    seats: [
      { id: "hoe", charter: "head-of-engineering" },
      { id: "be-lead", charter: "tech-lead", team: "backend" },
      { id: "web-lead", charter: "tech-lead", team: "web" },
      { id: "be", charter: "engineer", team: "backend", count: 2, tier: "top" },
      { id: "rel", charter: "release" },
      { id: "alice", charter: "tech-lead", team: "web", holder: "human" },
    ],
  };

  it("accepts a custom org", () => {
    const chart = chartOk(buildOrgChart(good, builtin));
    expect(chart.fromFile).toBe(true);
    expect(chart.headcount).toEqual({ seatsInFlight: 4, worktrees: 8, background: 2 });
    expect(chart.riskyPaths).toContain("src/billing/**");
    expect(chart.riskyPaths).toContain(".github/**");
    expect(chart.seats.find((s) => s.seat.id === "be-2")!.seat.tier).toBe("top");
    expect(chart.seats.find((s) => s.seat.id === "alice")!.seat.holder).toBe("human");
    expect(chart.teams.find((t) => t.id === "web")!.seats).toEqual(["web-lead", "alice"]);
  });

  const broken: [string, (o: typeof good) => unknown, RegExp][] = [
    ["unknown field", (o) => ({ ...o, extra: 1 }), /extra|Unrecognized/i],
    ["wrong version", (o) => ({ ...o, version: 2 }), /version/],
    ["unknown charter", (o) => ({ ...o, seats: [...o.seats, { charter: "wizard" }] }), /unknown charter "wizard"/],
    ["unknown team", (o) => ({ ...o, seats: [...o.seats, { id: "x", charter: "qa", team: "nope" }] }), /unknown team/],
    ["duplicate seat", (o) => ({ ...o, seats: [...o.seats, { id: "rel", charter: "release" }] }), /duplicate seat/],
    ["ceo seat", (o) => ({ ...o, seats: [...o.seats, { id: "ceo", charter: "qa" }] }), /reserved/],
    ["no release", (o) => ({ ...o, seats: o.seats.filter((s) => s.charter !== "release") }), /release seat/],
    ["two HoE", (o) => ({ ...o, seats: [...o.seats, { id: "hoe2", charter: "head-of-engineering" }] }), /exactly one head-of-engineering/],
    ["lead not on team", (o) => ({ ...o, teams: [{ ...o.teams[0], lead: "web-lead" }, o.teams[1]] }), /not on the team/],
    ["lead not a tech-lead", (o) => ({ ...o, teams: [{ ...o.teams[0], lead: "be-1" }, o.teams[1]] }), /tech-lead charter/],
    ["seat cap", (o) => ({ ...o, headcount: { seatsInFlight: 9 } }), /seatsInFlight/],
    ["worktrees < seats", (o) => ({ ...o, headcount: { seatsInFlight: 6, worktrees: 2 } }), /worktrees/],
    ["escaping owns", (o) => ({ ...o, teams: [{ ...o.teams[0], owns: ["../x/**"] }, o.teams[1]] }), /workspace-relative/],
    ["risky absolute", (o) => ({ ...o, riskyPaths: ["/etc/**"] }), /workspace-relative/],
  ];

  it.each(broken)("fails closed: %s", (_name, mutate, re) => {
    const result = buildOrgChart(mutate(structuredClone(good)), builtin);
    expect(result.ok).toBe(false);
    expect(messages(result)).toMatch(re);
    expect(result.ok ? [] : result.errors.every((e) => e.fatal)).toBe(true);
  });

  it("reports YAML syntax errors in the config error shape", () => {
    const bad = parseOrgYamlText("version: 1\nseats: [\n", "org.yaml");
    expect(bad.ok).toBe(false);
    const dup = parseOrgYamlText("version: 1\nversion: 1\n");
    expect(dup.ok).toBe(false);
    const fine = parseOrgYamlText("version: 1\npreset: solo\n");
    expect(fine.ok && fine.value).toEqual({ version: 1, preset: "solo" });
  });

  it("loads org.yaml from the workspace, else the preset", async () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-orgyaml-"));
    const ide = {
      getWorkspaceDirs: async () => [`file://${tmp}`],
      fileExists: async (uri: string) => fs.existsSync(new URL(uri)),
      readFile: async (uri: string) => fs.readFileSync(new URL(uri), "utf8"),
      listDir: async () => [["Cargo.toml", 1]] as [string, number][],
    };
    try {
      const auto = chartOk(await loadOrgChart(ide as never, builtin, { preset: "auto" }));
      expect(auto.preset).toBe("rust");
      expect(auto.fromFile).toBe(false);
      fs.mkdirSync(path.join(tmp, ".knoxcoder/org"), { recursive: true });
      fs.writeFileSync(path.join(tmp, ".knoxcoder/org/org.yaml"), "version: 1\npreset: solo\n");
      const solo = chartOk(await loadOrgChart(ide as never, builtin, { preset: "standard" }));
      expect(solo.preset).toBe("solo");
      expect(solo.fromFile).toBe(true);
      fs.writeFileSync(path.join(tmp, ".knoxcoder/org/org.yaml"), "version: 1\nseats: 3\n");
      const bad = await loadOrgChart(ide as never, builtin, {});
      expect(bad.ok).toBe(false);
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });
});

describe("ownership map (ORG-008)", () => {
  const chart = chartOk(
    buildOrgChart(
      {
        version: 1,
        teams: [
          { id: "core", name: "Core", lead: "core-lead", owns: ["**"] },
          { id: "auth", name: "Auth", lead: "auth-lead", owns: ["src/auth/**"] },
          { id: "docs", name: "Docs", owns: ["docs/**"] },
        ],
        seats: [
          { id: "hoe", charter: "head-of-engineering" },
          { id: "core-lead", charter: "tech-lead", team: "core" },
          { id: "auth-lead", charter: "tech-lead", team: "auth" },
          { id: "eng", charter: "engineer", team: "core", count: 2 },
          { id: "rel", charter: "release" },
        ],
      },
      builtin,
    ),
  );

  it("most specific declared glob wins", () => {
    const map = OwnershipMap.fromChart(chart);
    expect(map.ownerOf("src/auth/login.ts")).toEqual({
      team: "auth",
      seat: "auth-lead",
      source: "declared",
      matched: "src/auth/**",
    });
    expect(map.ownerOf("src/cli/main.ts").seat).toBe("core-lead");
    expect(map.ownerOf("./src\\auth\\x.ts").seat).toBe("auth-lead");
  });

  it("falls back to the last green lander when the team has no lead", () => {
    const landings = [
      { seat: "eng-1", paths: ["docs/guide/intro.md"], green: true, at: 10 },
      { seat: "eng-2", paths: ["docs/guide/intro.md"], green: true, at: 20 },
      { seat: "eng-1", paths: ["docs/guide/intro.md"], green: false, at: 30 },
      { seat: "eng-1", paths: ["docs/api/x.md"], green: true, at: 5 },
    ];
    const map = OwnershipMap.fromChart(chart, landings);
    expect(map.ownerOf("docs/guide/intro.md")).toMatchObject({
      team: "docs",
      seat: "eng-2",
      source: "learned",
      matched: "docs/guide/intro.md",
    });
    // Same directory, then parents.
    expect(map.ownerOf("docs/guide/new.md")).toMatchObject({ seat: "eng-2", matched: "docs/guide" });
    expect(map.ownerOf("docs/other.md")).toMatchObject({ seat: "eng-2", matched: "docs" });
    expect(map.ownerOf("docs/api/y.md")).toMatchObject({ seat: "eng-1", matched: "docs/api" });
  });

  it("is deterministic on ties and ignores the repo root", () => {
    const learned = new LearnedOwnership([
      { seat: "b", paths: ["x/y.ts"], green: true, at: 1 },
      { seat: "a", paths: ["x/y.ts"], green: true, at: 1 },
    ]);
    expect(learned.lookup("x/y.ts")!.record.seat).toBe("a");
    expect(learned.lookup("other/file.ts")).toBeUndefined();
  });

  it("groups a change set by owner and lists unowned paths", () => {
    const map = new OwnershipMap(chart.teams.filter((t) => t.id !== "core"));
    const { owners, unowned } = map.ownersOf(["src/auth/a.ts", "src/auth/b.ts", "src/x.ts", "docs/a.md"]);
    expect([...owners.values()].map((o) => [o.seat, o.paths])).toEqual([
      ["auth-lead", ["src/auth/a.ts", "src/auth/b.ts"]],
    ]);
    expect(unowned).toEqual(["docs/a.md", "src/x.ts"]);
  });

  it("anchors globs on the whole path", () => {
    expect(pathMatchesGlob("src/auth/x.ts", "src/auth/**")).toBe(true);
    expect(pathMatchesGlob("lib/src/auth/x.ts", "src/auth/**")).toBe(false);
  });
});

describe("org.yaml models (ORG-085)", () => {
  const builtin = loadBuiltinCharters();
  it("reads tier lists and role pins, and rejects a pin on a role that does not exist", () => {
    const ok = buildOrgChart({ version: 1, models: { low: ["haiku"], top: ["opus"], pins: { "tech-lead": "opus" } } }, builtin, { preset: "standard" });
    expect(ok.ok && ok.chart.models).toEqual({ tiers: { low: ["haiku"], mid: [], top: ["opus"] }, pins: { "tech-lead": "opus" } });
    expect(buildOrgChart({ version: 1, models: { pins: { wizard: "x" } } }, builtin, { preset: "standard" }).ok).toBe(false);
    const none = buildOrgChart(undefined, builtin, { preset: "solo" });
    expect(none.ok && none.chart.models).toEqual({ tiers: { low: [], mid: [], top: [] }, pins: {} });
  });
});
