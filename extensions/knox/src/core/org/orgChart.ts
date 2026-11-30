/**
 * Org chart loader (ORG-007).
 *
 * `.knoxcoder/org/org.yaml` (workspace, shareable) defines teams, seats,
 * owned paths, risky paths, and headcount. Without the file, the preset
 * named by `knoxchat.org.preset` applies. Presets are data in this file,
 * not YAML on disk, so a missing asset can never silently change the org.
 *
 * version: 1
 * preset: standard            # base: solo | standard | systems | rust | auto
 * headcount: { seatsInFlight: 3, worktrees: 6, background: 2 }
 * riskyPaths: ["src/auth/**", ".github/**"]
 * teams:                       # replaces the preset's teams when present
 *   - { id: backend, name: Backend, lead: backend-lead, owns: ["src/server/**"] }
 * seats:                       # replaces the preset's seats when present
 *   - { id: backend-lead, charter: tech-lead, team: backend }
 *   - { charter: engineer, team: backend, count: 2 }   # engineer-1, engineer-2
 *
 * Rules (docs/org/contract.md):
 *  - Fail closed: any validation error returns no chart. The department does
 *    not run on an org it could not validate.
 *  - The department never edits this file (I-5). It proposes a diff.
 *  - Errors use the config.yaml shape (`{ fatal, message }`) so the GUI can
 *    show them next to config errors.
 */

import path from "path";

import * as YAML from "yaml";
import { z } from "zod";

import type { IDE } from "..";
import {
  detectWorkspaceKindFromIde,
  resolveAgentProfile,
} from "../config/agentProfile";
import { localPathOrUriToPath, localPathToUri } from "../util/pathToUri";
import { DEFAULT_DEPENDENCY_POLICY, type DependencyPolicy } from "./dependencies";
import { loadPresetCharters, type Charter, type CharterSet } from "./roles/charter";
import {
  CEO_SEAT_ID,
  ORG_SCHEMA_VERSIONS,
  orgRoleSchema,
  parseOrgRow,
  scopePathSchema,
  seatIdSchema,
  seatTierSchema,
  teamIdSchema,
  type OrgRole,
  type Seat,
  type SeatTier,
  type Team,
} from "./types";
import type { TreeSetupConfig } from "./treeSetup";

export const ORG_PRESETS = ["solo", "standard", "systems", "rust"] as const;
export type OrgPreset = (typeof ORG_PRESETS)[number];
export const ORG_PRESET_SETTINGS = [...ORG_PRESETS, "auto"] as const;
export type OrgPresetSetting = (typeof ORG_PRESET_SETTINGS)[number];

export const WORKSPACE_ORG_DIR = ".knoxcoder/org";
export const WORKSPACE_ORG_YAML = `${WORKSPACE_ORG_DIR}/org.yaml`;

/** Seats in flight: default 3, hard cap 8 (= MAX_SUBAGENT_CONCURRENCY). */
export const HEADCOUNT_DEFAULTS = { seatsInFlight: 3, worktrees: 6, background: 2 } as const;
export const HEADCOUNT_CAPS = { seatsInFlight: 8, worktrees: 32, background: 2 } as const;

// ---------------------------------------------------------------------------
// org.yaml schema

const seatSpecSchema = z
  .object({
    id: seatIdSchema.optional(),
    charter: z.string().trim().min(1).max(48),
    team: teamIdSchema.optional(),
    tier: seatTierSchema.optional(),
    model: z.string().trim().min(1).max(256).optional(),
    holder: z.enum(["agent", "human"]).default("agent"),
    /** ORG-145: hours a person in this seat has before a review reminder (human seats only; default 24). */
    slaHours: z.number().int().min(1).max(24 * 14).optional(),
    budgetTokens: z.number().int().positive().max(100_000_000).optional(),
    /** Staffed only when a rule asks for the role (Security, SRE, Writer). */
    onDemand: z.boolean().default(false),
    /** Runs between turns (Librarian). Counts against headcount.background. */
    background: z.boolean().default(false),
    /** Expand to `<id-or-charter>-1..count`. */
    count: z.number().int().min(1).max(16).optional(),
  })
  .strict();
export type SeatSpec = z.input<typeof seatSpecSchema>;

const teamSpecSchema = z
  .object({
    id: teamIdSchema,
    name: z.string().trim().min(1).max(200),
    lead: seatIdSchema.optional(),
    owns: z.array(scopePathSchema).max(200).default([]),
  })
  .strict();
export type TeamSpec = z.input<typeof teamSpecSchema>;

const headcountSchema = z
  .object({
    seatsInFlight: z.number().int().min(1).max(HEADCOUNT_CAPS.seatsInFlight).optional(),
    worktrees: z.number().int().min(1).max(HEADCOUNT_CAPS.worktrees).optional(),
    background: z.number().int().min(0).max(HEADCOUNT_CAPS.background).optional(),
  })
  .strict();

/**
 * ORG-085: model titles each tier may staff (cheapest first), and a model
 * pinned per role. Titles are the config's model titles; a title the config
 * does not have falls back to the chat model at run time.
 */
const modelTitle = z.string().trim().min(1).max(256);
const modelsSchema = z
  .object({
    low: z.array(modelTitle).max(8).optional(),
    mid: z.array(modelTitle).max(8).optional(),
    top: z.array(modelTitle).max(8).optional(),
    pins: z.partialRecord(orgRoleSchema, modelTitle).optional(),
  })
  .strict();

/** ORG-101: license lists add to the defaults; `audit.npm` opts in to a registry call. */
const licenseId = z.string().trim().min(1).max(64);
const dependenciesSchema = z
  .object({
    allowLicenses: z.array(licenseId).max(100).optional(),
    denyLicenses: z.array(licenseId).max(100).optional(),
    audit: z.object({ npm: z.boolean().optional(), cargo: z.boolean().optional() }).strict().optional(),
  })
  .strict();

/** ORG-151: how a ticket worktree or queue tree is made runnable. */
const worktreeSchema = z
  .object({
    /** Command run in each fresh checkout (an install, a codegen step). */
    setup: z.string().trim().min(1).max(1_000).optional(),
    /** Untracked paths to symlink from the workspace (`.venv`, test data). */
    link: z
      .array(
        z
          .string()
          .trim()
          .min(1)
          .max(500)
          .refine((p) => !/^([\\/]|[A-Za-z]:)/.test(p) && !p.split(/[\\/]/).some((s) => s === ".." || s === "." || s === "" || s === ".git" || s === ".knoxcoder"), "must be a plain path inside the workspace"),
      )
      .max(50)
      .optional(),
    /** Mirror `node_modules` next to each tracked package.json. Default true. */
    linkDependencies: z.boolean().optional(),
    /** ORG-190: what ticket and queue trees are made from. */
    trees: z.enum(["git", "checkpoint"]).optional(),
  })
  .strict();

/** ORG-152: default token cap of a new epic; 0 = no cap. */
export const DEFAULT_EPIC_TOKENS = 2_000_000;
const budgetYamlSchema = z.object({ epicTokens: z.number().int().min(0).max(1_000_000_000).optional() }).strict();

export const orgYamlSchema = z
  .object({
    version: z.literal(1),
    dependencies: dependenciesSchema.optional(),
    preset: z.enum(ORG_PRESET_SETTINGS).optional(),
    headcount: headcountSchema.optional(),
    worktree: worktreeSchema.optional(),
    budget: budgetYamlSchema.optional(),
    models: modelsSchema.optional(),
    riskyPaths: z.array(scopePathSchema).max(200).optional(),
    teams: z.array(teamSpecSchema).max(50).optional(),
    seats: z.array(seatSpecSchema).max(100).optional(),
  })
  .strict();
export type OrgYaml = z.input<typeof orgYamlSchema>;

// ---------------------------------------------------------------------------
// Presets

interface PresetSpec {
  teams: TeamSpec[];
  seats: SeatSpec[];
  riskyPaths: string[];
}

/** Paths that make a change L3 in every preset; org.yaml adds more. */
export const DEFAULT_RISKY_PATHS: readonly string[] = [
  ".github/**",
  ".gitlab-ci.yml",
  "**/auth/**",
  "**/*auth*.*",
  "**/migrations/**",
  "**/sandbox/**",
  "**/*permission*.*",
  "**/*secret*.*",
  "package.json",
  "**/package.json",
  "**/package-lock.json",
  "**/Cargo.toml",
  "**/Cargo.lock",
  "**/go.mod",
  "**/requirements*.txt",
  "**/pyproject.toml",
];

const CORE_TEAM: TeamSpec = { id: "core", name: "Core", lead: "tech-lead", owns: ["**"] };

const STANDARD_SEATS: SeatSpec[] = [
  { id: "head-of-engineering", charter: "head-of-engineering" },
  { id: "product-manager", charter: "product-manager" },
  { id: "architect", charter: "architect" },
  { id: "engineering-manager", charter: "engineering-manager", team: "core" },
  { id: "tech-lead", charter: "tech-lead", team: "core" },
  { id: "engineer", charter: "engineer", team: "core", count: 2 },
  { id: "qa", charter: "qa", team: "core" },
  { id: "security", charter: "security", onDemand: true },
  { id: "release", charter: "release" },
  { id: "sre", charter: "sre", onDemand: true },
  { id: "writer", charter: "writer", onDemand: true },
  { id: "librarian", charter: "librarian", background: true },
  { id: "scout", charter: "scout", count: 2 },
];

export const PRESETS: Record<OrgPreset, PresetSpec> = {
  solo: {
    teams: [CORE_TEAM],
    seats: [
      { id: "head-of-engineering", charter: "head-of-engineering" },
      { id: "engineer", charter: "engineer", team: "core" },
      { id: "tech-lead", charter: "tech-lead", team: "core" },
      { id: "release", charter: "release" },
    ],
    riskyPaths: [...DEFAULT_RISKY_PATHS],
  },
  standard: {
    teams: [CORE_TEAM],
    seats: STANDARD_SEATS,
    riskyPaths: [...DEFAULT_RISKY_PATHS],
  },
  systems: {
    teams: [CORE_TEAM],
    seats: [
      ...STANDARD_SEATS,
      { id: "bring-up-engineer", charter: "bring-up-engineer", team: "core" },
      { id: "bisect-specialist", charter: "bisect-specialist", onDemand: true },
    ],
    riskyPaths: [
      ...DEFAULT_RISKY_PATHS,
      "**/Kconfig",
      "**/Kconfig.*",
      "**/defconfig",
      "**/*_defconfig",
      "**/Makefile",
      "**/*.lds",
      "**/*.ld",
    ],
  },
  rust: {
    teams: [{ ...CORE_TEAM, lead: "rust-reviewer" }],
    seats: [
      ...STANDARD_SEATS.filter((s) => s.charter !== "tech-lead" && s.charter !== "architect"),
      { id: "api-steward", charter: "api-steward" },
      { id: "rust-reviewer", charter: "rust-reviewer", team: "core" },
      { id: "borrowck-specialist", charter: "borrowck-specialist", onDemand: true },
    ],
    riskyPaths: [...DEFAULT_RISKY_PATHS, "**/build.rs", "**/lib.rs"],
  },
};

/**
 * The charter set a preset staffs from: the loaded set plus the preset's
 * shipped extras (`presets/<name>/`). Loaded charters keep precedence, so a
 * workspace `rust-reviewer.md` still overrides the shipped one.
 */
export function withPresetCharters(set: CharterSet, preset: OrgPreset, dir?: string): CharterSet {
  const extra = loadPresetCharters(preset, dir);
  const charters = new Map(set.charters);
  for (const [name, charter] of extra.charters) {
    if (!charters.has(name)) {
      charters.set(name, charter);
    }
  }
  return {
    charters,
    errors: [...set.errors, ...extra.errors],
    warnings: [...set.warnings, ...extra.warnings],
  };
}

export function isOrgPresetSetting(value: unknown): value is OrgPresetSetting {
  return typeof value === "string" && (ORG_PRESET_SETTINGS as readonly string[]).includes(value);
}

/** `auto`: kernel / QEMU tree → systems, root Cargo.toml → rust, else standard. */
export function resolveOrgPreset(
  raw: unknown,
  hints: { systems?: boolean; cargo?: boolean } = {},
): OrgPreset {
  if (raw === "auto") {
    const profile = resolveAgentProfile("auto", hints);
    return profile === "systems" ? "systems" : profile === "rust" ? "rust" : "standard";
  }
  return (ORG_PRESETS as readonly string[]).includes(raw as string) ? (raw as OrgPreset) : "standard";
}

// ---------------------------------------------------------------------------
// Chart

export interface StaffedSeat {
  seat: Seat;
  charter: Charter;
  onDemand: boolean;
  background: boolean;
  /** ORG-145: review SLA for a human seat. */
  slaHours?: number;
}

export interface OrgChart {
  preset: OrgPreset;
  /** True when org.yaml was read; false = preset only. */
  fromFile: boolean;
  teams: Team[];
  seats: StaffedSeat[];
  riskyPaths: string[];
  headcount: { seatsInFlight: number; worktrees: number; background: number };
  /** Staffing models per tier and pinned per role (ORG-085). Empty = every seat uses the chat model. */
  models: { tiers: Record<SeatTier, string[]>; pins: Partial<Record<OrgRole, string>> };
  /** Dependency gate policy (ORG-101). Absent = `DEFAULT_DEPENDENCY_POLICY`. */
  dependencies?: DependencyPolicy;
  /** ORG-151: checkout setup. Absent = link dependencies, no setup command. */
  worktree?: TreeSetupConfig;
  /** ORG-152: token cap new epics get; undefined or 0 = none. */
  epicTokens?: number;
}

export interface OrgChartError {
  fatal: boolean;
  message: string;
}

export type OrgChartResult =
  | { ok: true; chart: OrgChart; warnings: OrgChartError[] }
  | { ok: false; errors: OrgChartError[] };

function zodIssues(prefix: string, error: z.ZodError): OrgChartError[] {
  return error.issues.slice(0, 10).map((issue) => ({
    fatal: true,
    message: `${prefix}: ${issue.path.join(".") || "(root)"}: ${issue.message}`,
  }));
}

function expandSeats(specs: SeatSpec[]): { id: string; spec: z.output<typeof seatSpecSchema> }[] {
  const out: { id: string; spec: z.output<typeof seatSpecSchema> }[] = [];
  for (const raw of specs) {
    const spec = seatSpecSchema.parse(raw);
    const base = spec.id ?? spec.charter;
    if (spec.count === undefined) {
      out.push({ id: base, spec });
      continue;
    }
    for (let i = 1; i <= spec.count; i++) {
      out.push({ id: `${base}-${i}`, spec });
    }
  }
  return out;
}

/**
 * Validate a parsed org.yaml (or `undefined` for preset only) against the
 * charters. Pure: no IO. Every cross-row rule lives here.
 */
export function buildOrgChart(
  yamlValue: unknown,
  charters: CharterSet,
  opts: { preset?: OrgPreset; fromFile?: boolean; source?: string } = {},
): OrgChartResult {
  const source = opts.source ?? WORKSPACE_ORG_YAML;
  const parsed = yamlValue === undefined ? undefined : orgYamlSchema.safeParse(yamlValue);
  if (parsed && !parsed.success) {
    return { ok: false, errors: zodIssues(source, parsed.error) };
  }
  const file = parsed?.data;
  const preset =
    file?.preset && file.preset !== "auto" ? file.preset : (opts.preset ?? "standard");
  const base = PRESETS[preset];
  const errors: OrgChartError[] = [];
  const warnings: OrgChartError[] = [];
  const fail = (message: string) => errors.push({ fatal: true, message: `${source}: ${message}` });

  const teamSpecs = (file?.teams ?? base.teams).map((t) => teamSpecSchema.parse(t));
  let seatRows: ReturnType<typeof expandSeats>;
  try {
    seatRows = expandSeats(file?.seats ?? base.seats);
  } catch (error) {
    return {
      ok: false,
      errors: error instanceof z.ZodError ? zodIssues(source, error) : [{ fatal: true, message: String(error) }],
    };
  }

  const teamIds = new Set<string>();
  for (const team of teamSpecs) {
    if (teamIds.has(team.id)) {
      fail(`teams: duplicate team id "${team.id}"`);
    }
    teamIds.add(team.id);
  }

  const seats: StaffedSeat[] = [];
  const seatIds = new Set<string>();
  for (const { id, spec } of seatRows) {
    if (id === CEO_SEAT_ID) {
      fail(`seats: "${CEO_SEAT_ID}" is reserved for the human`);
      continue;
    }
    if (seatIds.has(id)) {
      fail(`seats: duplicate seat id "${id}"`);
      continue;
    }
    seatIds.add(id);
    const charter = charters.charters.get(spec.charter);
    if (!charter) {
      fail(`seats.${id}: unknown charter "${spec.charter}"`);
      continue;
    }
    if (spec.team && !teamIds.has(spec.team)) {
      fail(`seats.${id}: unknown team "${spec.team}"`);
      continue;
    }
    const memoryScope = [...charter.memoryScope];
    if (spec.team && !memoryScope.includes(`team:${spec.team}`)) {
      memoryScope.push(`team:${spec.team}`);
    }
    const row = parseOrgRow("seat", {
      schemaVersion: ORG_SCHEMA_VERSIONS.seat,
      id,
      role: charter.role,
      team: spec.team,
      tier: spec.tier ?? charter.tier,
      model: spec.model ?? charter.model,
      holder: spec.holder,
      budgetTokens: spec.budgetTokens ?? charter.budgetDefault.tokens,
      memoryScope: memoryScope.slice(0, 20),
      status: "idle",
    });
    if (!row.ok) {
      fail(`seats.${id}: ${row.error}`);
      continue;
    }
    if (spec.slaHours !== undefined && spec.holder !== "human") {
      fail(`seats.${id}: slaHours is for seats a person holds (holder: human)`);
      continue;
    }
    seats.push({ seat: row.value, charter, onDemand: spec.onDemand, background: spec.background, ...(spec.slaHours ? { slaHours: spec.slaHours } : {}) });
  }

  const teams: Team[] = [];
  for (const spec of teamSpecs) {
    const members = seats.filter((s) => s.seat.team === spec.id).map((s) => s.seat.id);
    let lead = spec.lead;
    if (spec.lead !== undefined) {
      const leadSeat = seats.find((s) => s.seat.id === spec.lead);
      if (!leadSeat) {
        fail(`teams.${spec.id}: lead "${spec.lead}" is not a seat`);
        continue;
      }
      if (leadSeat.seat.team !== spec.id) {
        fail(`teams.${spec.id}: lead "${spec.lead}" is not on the team`);
        continue;
      }
      if (leadSeat.charter.role !== "tech-lead") {
        fail(`teams.${spec.id}: lead "${spec.lead}" must hold a tech-lead charter`);
        continue;
      }
      if (leadSeat.charter.candidate) {
        // ORG-142 / ORG-144: never a reviewer before promotion; the team runs without a lead meanwhile.
        warnings.push({
          fatal: false,
          message: `${source}: teams.${spec.id}: lead "${spec.lead}" holds the candidate charter "${leadSeat.charter.name}"; it does not review until promoted, so a second engineer reviews the team's paths`,
        });
        lead = undefined;
      }
    } else if (spec.owns.length) {
      warnings.push({
        fatal: false,
        message: `${source}: teams.${spec.id}: owns paths but has no lead; a second engineer reviews them`,
      });
    }
    const row = parseOrgRow("team", {
      schemaVersion: ORG_SCHEMA_VERSIONS.team,
      id: spec.id,
      name: spec.name,
      lead,
      ownedPaths: spec.owns,
      seats: members.slice(0, 50),
    });
    if (!row.ok) {
      fail(`teams.${spec.id}: ${row.error}`);
      continue;
    }
    teams.push(row.value);
  }

  const count = (role: OrgRole) => seats.filter((s) => s.charter.role === role).length;
  if (count("head-of-engineering") !== 1) {
    fail(`seats: exactly one head-of-engineering seat is required (found ${count("head-of-engineering")})`);
  }
  if (count("release") < 1) {
    fail("seats: at least one release seat is required (only Release lands)");
  }
  if (count("engineer") < 1) {
    fail("seats: at least one engineer seat is required");
  }
  const reviewers = seats.filter(
    (s) => (s.charter.role === "tech-lead" || s.charter.role === "engineer") && !s.charter.candidate,
  );
  if (reviewers.length < 2) {
    fail("seats: a reviewer other than the author is required (a tech-lead or a second engineer)");
  }

  for (const s of seats) {
    if (s.charter.droppedAuthority.length) {
      warnings.push({
        fatal: false,
        message: `${source}: seats.${s.seat.id}: role ${s.charter.role} cannot claim ${s.charter.droppedAuthority.join(", ")}`,
      });
    }
  }

  const headcount = { ...HEADCOUNT_DEFAULTS, ...(file?.headcount ?? {}) };
  if (headcount.worktrees < headcount.seatsInFlight) {
    fail(`headcount: worktrees (${headcount.worktrees}) must be ≥ seatsInFlight (${headcount.seatsInFlight})`);
  }
  const backgroundSeats = seats.filter((s) => s.background).length;
  if (backgroundSeats > 0 && headcount.background === 0) {
    warnings.push({
      fatal: false,
      message: `${source}: headcount.background is 0; ${backgroundSeats} background seat(s) will not run`,
    });
  }

  if (errors.length) {
    return { ok: false, errors };
  }
  const riskyPaths = [...new Set([...base.riskyPaths, ...(file?.riskyPaths ?? [])])];
  return {
    ok: true,
    chart: {
      preset,
      fromFile: opts.fromFile ?? yamlValue !== undefined,
      teams,
      seats,
      riskyPaths,
      headcount,
      worktree: { ...(file?.worktree ?? {}) },
      epicTokens: file?.budget?.epicTokens ?? DEFAULT_EPIC_TOKENS,
      models: {
        tiers: { low: [...(file?.models?.low ?? [])], mid: [...(file?.models?.mid ?? [])], top: [...(file?.models?.top ?? [])] },
        pins: { ...(file?.models?.pins ?? {}) },
      },
      dependencies: {
        allowLicenses: [...new Set([...DEFAULT_DEPENDENCY_POLICY.allowLicenses, ...(file?.dependencies?.allowLicenses ?? [])])],
        denyLicenses: [...new Set([...DEFAULT_DEPENDENCY_POLICY.denyLicenses, ...(file?.dependencies?.denyLicenses ?? [])])],
        audit: { ...DEFAULT_DEPENDENCY_POLICY.audit, ...(file?.dependencies?.audit ?? {}) },
      },
    },
    warnings,
  };
}

/** Parse org.yaml text. YAML syntax errors come back in the config error shape. */
export function parseOrgYamlText(
  text: string,
  source = WORKSPACE_ORG_YAML,
): { ok: true; value: unknown } | { ok: false; errors: OrgChartError[] } {
  try {
    const doc = YAML.parseDocument(text, { prettyErrors: false, uniqueKeys: true });
    if (doc.errors.length) {
      return {
        ok: false,
        errors: doc.errors.slice(0, 5).map((e) => ({ fatal: true, message: `${source}: ${e.message}` })),
      };
    }
    return { ok: true, value: doc.toJS({ maxAliasCount: 50 }) };
  } catch (error) {
    return {
      ok: false,
      errors: [{ fatal: true, message: `${source}: ${error instanceof Error ? error.message : String(error)}` }],
    };
  }
}

/** The preset the setting names; `auto` looks at the workspace kind. */
export async function resolvePresetForWorkspace(ide: IDE, setting: unknown): Promise<OrgPreset> {
  let hints: { systems?: boolean; cargo?: boolean } = {};
  if (setting === "auto") {
    const kind = await detectWorkspaceKindFromIde(ide).catch(() => null);
    hints = { systems: kind === "kernel" || kind === "qemu", cargo: kind === "cargo" };
  }
  return resolveOrgPreset(setting, hints);
}

/**
 * Load the workspace org: org.yaml from the first workspace root, else the
 * preset (`auto` resolved from the workspace kind). Charters come from the
 * caller (`loadCharters` plus `loadPresetCharters` for systems / rust).
 */
export async function loadOrgChart(
  ide: IDE,
  charters: CharterSet,
  opts: { preset?: unknown } = {},
): Promise<OrgChartResult> {
  const dirs = await ide.getWorkspaceDirs().catch(() => [] as string[]);
  const root = dirs[0];
  const preset = await resolvePresetForWorkspace(ide, opts.preset);
  if (!root) {
    return buildOrgChart(undefined, withPresetCharters(charters, preset), { preset, fromFile: false });
  }
  const file = path.join(localPathOrUriToPath(root).replace(/[\\/]+$/, ""), WORKSPACE_ORG_YAML);
  const uri = localPathToUri(file);
  let text: string | undefined;
  try {
    if (await ide.fileExists(uri)) {
      text = await ide.readFile(uri);
    }
  } catch {
    text = undefined;
  }
  if (text === undefined) {
    return buildOrgChart(undefined, withPresetCharters(charters, preset), { preset, fromFile: false });
  }
  const parsed = parseOrgYamlText(text, uri);
  if (!parsed.ok) {
    return parsed;
  }
  const value = parsed.value ?? {};
  const filePreset = (value as { preset?: unknown }).preset;
  const effective =
    isOrgPresetSetting(filePreset) && filePreset !== "auto" ? filePreset : preset;
  return buildOrgChart(value, withPresetCharters(charters, effective), {
    preset,
    fromFile: true,
    source: uri,
  });
}

export function seatById(chart: OrgChart, id: string): StaffedSeat | undefined {
  return chart.seats.find((s) => s.seat.id === id);
}
