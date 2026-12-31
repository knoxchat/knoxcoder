/**
 * Department settings tab (ORG-170): what the person at the editor can see
 * and change about the org, and nothing a seat can reach.
 *
 * Reads work with the Department off (nothing opens the org store, contract
 * I-11), so an org can be set up before it is turned on. Writes edit
 * org.yaml in place (comments kept) and are refused unless the whole file
 * then builds a valid org: the same fail-closed check the Department runs on.
 * A write carries the hash of the text it was made against, so an edit made
 * elsewhere in between is never overwritten.
 *
 * These are CEO edits from the GUI. Seats have no message channel, so the
 * rule that the department never edits org.yaml or charters (I-5) holds.
 */

import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import * as YAML from "yaml";

import type { IDE } from "..";
import type { OrgConfigOp, OrgConfigResult, OrgConfigSnapshot, OrgInsights } from "../protocol/org";
import { localPathOrUriToPath, localPathToUri } from "../util/pathToUri";
import type { BoardContext } from "./board";
import { DEFAULT_DEPENDENCY_POLICY } from "./dependencies";
import {
  buildOrgChart,
  DEFAULT_EPIC_TOKENS,
  HEADCOUNT_CAPS,
  HEADCOUNT_DEFAULTS,
  isOrgPresetSetting,
  orgYamlSchema,
  parseOrgYamlText,
  PRESETS,
  resolvePresetForWorkspace,
  withPresetCharters,
  WORKSPACE_ORG_DIR,
  WORKSPACE_ORG_YAML,
  type OrgPreset,
} from "./orgChart";
import { repoProblem } from "./preflight";
import { activeRoadmap, roadmapSpend } from "./roadmap";
import { globalOrgRolesDir, loadCharters, WORKSPACE_ORG_ROLES_DIR, type CharterSet } from "./roles/charter";
import { computeScorecards, loadScorecardData } from "./scorecard";
import { orgStorePath } from "./store/orgStore";

/** Top-level org.yaml keys the settings tab may edit. `version` is fixed. */
const EDITABLE_KEYS = new Set(["preset", "headcount", "worktree", "budget", "models", "riskyPaths", "dependencies", "teams", "seats"]);
const PATH_KEY_RE = /^[a-z][A-Za-z-]{0,31}$/;
const MAX_OPS = 50;
const NEW_FILE = "version: 1\n";

export function orgTextHash(text: string | undefined): string {
  return text === undefined ? "" : createHash("sha256").update(text).digest("hex").slice(0, 16);
}

type EditResult = { ok: true; text: string } | { ok: false; error: string };

function badPath(p: unknown): string | undefined {
  if (!Array.isArray(p) || p.length < 1 || p.length > 4 || typeof p[0] !== "string" || !EDITABLE_KEYS.has(p[0])) {
    return "not an editable org.yaml setting";
  }
  for (const key of p) {
    const fine = typeof key === "number" ? Number.isInteger(key) && key >= 0 && key < 1_000 : typeof key === "string" && PATH_KEY_RE.test(key);
    if (!fine) {
      return "not an editable org.yaml setting";
    }
  }
  return undefined;
}

/**
 * Apply edits to org.yaml text. Pure. The result is returned only if it
 * still builds a valid org; otherwise the reason is returned and nothing
 * should be written.
 */
export function editOrgYaml(
  current: string | undefined,
  ops: readonly OrgConfigOp[],
  ctx: { charters: CharterSet; preset: OrgPreset },
): EditResult {
  if (!Array.isArray(ops) || ops.length > MAX_OPS) {
    return { ok: false, error: "too many changes at once" };
  }
  let text: string;
  try {
    const doc = YAML.parseDocument(current ?? NEW_FILE, { prettyErrors: false, uniqueKeys: true });
    if (doc.errors.length) {
      return { ok: false, error: `${WORKSPACE_ORG_YAML} is not valid YAML (${doc.errors[0].message}). Fix it in the editor first.` };
    }
    if (!YAML.isMap(doc.contents)) {
      if (doc.contents !== null && !(YAML.isScalar(doc.contents) && doc.contents.value === null)) {
        return { ok: false, error: `${WORKSPACE_ORG_YAML} is not a map. Fix it in the editor first.` };
      }
      doc.contents = doc.createNode({ version: 1 }) as unknown as typeof doc.contents;
    }
    if (doc.get("version") === undefined) {
      doc.set("version", 1);
    }
    for (const op of ops) {
      const bad = badPath(op?.path);
      if (bad) {
        return { ok: false, error: bad };
      }
      const key = op.path[0];
      if ((key === "teams" || key === "seats") && (op.path.length > 1 || op.op === "add") && !YAML.isSeq(doc.get(key, true))) {
        // The file uses the preset's rows: write them out, and pin the preset they came from.
        const filePreset = doc.get("preset");
        const preset: OrgPreset = isOrgPresetSetting(filePreset) && filePreset !== "auto" ? filePreset : ctx.preset;
        doc.set("preset", preset);
        doc.set(key, doc.createNode(key === "teams" ? PRESETS[preset].teams : PRESETS[preset].seats, { aliasDuplicateObjects: false }));
      }
      if (op.op === "unset") {
        doc.deleteIn(op.path);
      } else if (op.op === "add") {
        const list = doc.getIn(op.path, true);
        if (YAML.isSeq(list)) {
          list.add(doc.createNode(op.value));
        } else {
          doc.setIn(op.path, doc.createNode([op.value]));
        }
      } else if (op.op === "set") {
        const scalar = op.value === null || typeof op.value !== "object";
        doc.setIn(op.path, scalar ? op.value : doc.createNode(op.value));
      } else {
        return { ok: false, error: "unknown change" };
      }
    }
    text = doc.toString({ lineWidth: 0 });
  } catch (error) {
    return { ok: false, error: error instanceof Error ? error.message : String(error) };
  }
  const parsed = parseOrgYamlText(text);
  if (!parsed.ok) {
    return { ok: false, error: parsed.errors[0].message };
  }
  const filePreset = (parsed.value as { preset?: unknown } | null)?.preset;
  const effective = isOrgPresetSetting(filePreset) && filePreset !== "auto" ? filePreset : ctx.preset;
  const chart = buildOrgChart(parsed.value ?? {}, withPresetCharters(ctx.charters, effective), { preset: ctx.preset, fromFile: true });
  return chart.ok ? { ok: true, text } : { ok: false, error: chart.errors.map((e) => e.message).join("\n") };
}

async function rootOf(ide: IDE): Promise<string> {
  const dirs = await ide.getWorkspaceDirs().catch(() => [] as string[]);
  return dirs[0] ? localPathOrUriToPath(dirs[0]).replace(/[\\/]+$/, "") : "";
}

function readText(file: string): string | undefined {
  try {
    return fs.readFileSync(file, "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") {
      return undefined;
    }
    throw error;
  }
}

const asUri = (source: string) => (/^[a-z][a-z0-9+.-]+:\/\//i.test(source) ? source : localPathToUri(source));

/** The whole settings tab, from disk. Never opens the org store. */
export async function readOrgConfig(ide: IDE, opts: { preset?: unknown; globalDir?: string } = {}): Promise<OrgConfigSnapshot> {
  const root = await rootOf(ide);
  const preset = await resolvePresetForWorkspace(ide, opts.preset);
  const base = await loadCharters(ide);
  let text: string | undefined;
  const errors: string[] = [];
  const file = root ? path.join(root, WORKSPACE_ORG_YAML) : "";
  if (file) {
    try {
      text = readText(file);
    } catch (error) {
      errors.push(`${WORKSPACE_ORG_YAML}: ${error instanceof Error ? error.message : String(error)}`);
    }
  }
  let value: unknown;
  if (text !== undefined) {
    const parsed = parseOrgYamlText(text);
    if (parsed.ok) {
      value = parsed.value ?? {};
    } else {
      errors.push(...parsed.errors.map((e) => e.message));
    }
  }
  const filePreset = (value as { preset?: unknown } | undefined)?.preset;
  const effective = isOrgPresetSetting(filePreset) && filePreset !== "auto" ? filePreset : preset;
  const charters = withPresetCharters(base, effective);
  const schema = value === undefined ? undefined : orgYamlSchema.safeParse(value);
  const data = schema?.success ? schema.data : undefined;
  const chart = errors.length ? undefined : buildOrgChart(value, charters, { preset, fromFile: text !== undefined });
  if (chart && !chart.ok) {
    errors.push(...chart.errors.map((e) => e.message));
  }
  const seatsOf = new Map<string, string[]>();
  if (chart?.ok) {
    for (const s of chart.chart.seats) {
      seatsOf.set(s.charter.name, [...(seatsOf.get(s.charter.name) ?? []), s.seat.id]);
    }
  }
  return {
    workspace: root || undefined,
    problem: root ? await repoProblem(root) : undefined,
    file: { path: WORKSPACE_ORG_YAML, uri: file ? localPathToUri(file) : undefined, exists: text !== undefined, hash: orgTextHash(text) },
    errors,
    warnings: [
      ...(chart?.ok ? chart.warnings.map((w) => w.message) : []),
      ...charters.errors.map((e) => `${e.source}: ${e.error}`),
      ...charters.warnings.map((w) => `${w.source}: ${w.message}`),
    ],
    preset: effective,
    filePreset: typeof filePreset === "string" ? filePreset : undefined,
    headcount: { ...HEADCOUNT_DEFAULTS, ...(data?.headcount ?? {}) },
    headcountCaps: { ...HEADCOUNT_CAPS },
    epicTokens: data?.budget?.epicTokens ?? DEFAULT_EPIC_TOKENS,
    worktree: {
      setup: data?.worktree?.setup,
      link: [...(data?.worktree?.link ?? [])],
      linkDependencies: data?.worktree?.linkDependencies !== false,
      ...(data?.worktree?.trees ? { trees: data.worktree.trees } : {}),
    },
    riskyPaths: [...(data?.riskyPaths ?? [])],
    builtinRiskyPaths: [...PRESETS[effective].riskyPaths],
    dependencies: {
      allowLicenses: [...(data?.dependencies?.allowLicenses ?? [])],
      denyLicenses: [...(data?.dependencies?.denyLicenses ?? [])],
      builtinAllow: [...DEFAULT_DEPENDENCY_POLICY.allowLicenses],
      builtinDeny: [...DEFAULT_DEPENDENCY_POLICY.denyLicenses],
      auditNpm: data?.dependencies?.audit?.npm ?? DEFAULT_DEPENDENCY_POLICY.audit.npm,
      auditCargo: data?.dependencies?.audit?.cargo ?? DEFAULT_DEPENDENCY_POLICY.audit.cargo,
    },
    models: {
      low: [...(data?.models?.low ?? [])],
      mid: [...(data?.models?.mid ?? [])],
      top: [...(data?.models?.top ?? [])],
      pins: { ...(data?.models?.pins ?? {}) } as Record<string, string>,
    },
    teamsFromFile: data?.teams !== undefined,
    teams: (data?.teams ?? PRESETS[effective].teams).map((team) => ({ id: team.id, name: team.name, lead: team.lead, owns: [...(team.owns ?? [])] })),
    seatsFromFile: data?.seats !== undefined,
    seats: (data?.seats ?? PRESETS[effective].seats).map((s) => ({
      id: s.id,
      charter: s.charter,
      team: s.team,
      tier: s.tier,
      model: s.model,
      holder: s.holder ?? "agent",
      slaHours: s.slaHours,
      budgetTokens: s.budgetTokens,
      onDemand: s.onDemand === true,
      background: s.background === true,
      count: s.count,
    })),
    charters: [...charters.charters.values()]
      .map((c) => ({
        name: c.name,
        description: c.description,
        role: c.role,
        tier: c.tier,
        readonly: c.readonly,
        authority: [...c.authority],
        writeScope: c.writeScope ? [...c.writeScope] : undefined,
        model: c.model,
        origin: c.origin,
        candidate: c.candidate,
        uri: asUri(c.source),
        seats: seatsOf.get(c.name) ?? [],
      }))
      .sort((a, b) => a.name.localeCompare(b.name)),
    paths: {
      rolesDir: WORKSPACE_ORG_ROLES_DIR,
      globalRolesDir: globalOrgRolesDir(),
      adrDir: `${WORKSPACE_ORG_DIR}/adr`,
      stateDir: root ? path.dirname(orgStorePath(root, opts.globalDir)) : undefined,
    },
  };
}

/** Edit org.yaml from the settings tab. With no ops, creates the file if it is missing. */
export async function writeOrgConfig(
  ide: IDE,
  request: { hash?: unknown; ops?: unknown } | undefined,
  opts: { preset?: unknown; globalDir?: string } = {},
): Promise<OrgConfigResult> {
  const root = await rootOf(ide);
  if (!root) {
    return { ok: false, error: "Open a folder to set up the Department." };
  }
  try {
    const file = path.join(root, WORKSPACE_ORG_YAML);
    const current = readText(file);
    if (request?.hash !== orgTextHash(current)) {
      return { ok: false, error: `${WORKSPACE_ORG_YAML} changed since this page read it. The page was reloaded; make the change again.`, config: await readOrgConfig(ide, opts) };
    }
    const preset = await resolvePresetForWorkspace(ide, opts.preset);
    const edited = editOrgYaml(current, (request?.ops ?? []) as OrgConfigOp[], { charters: await loadCharters(ide), preset });
    if (!edited.ok) {
      return edited;
    }
    if (edited.text !== current) {
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, edited.text);
    }
    return { ok: true, config: await readOrgConfig(ide, opts) };
  } catch (error) {
    return { ok: false, error: error instanceof Error ? error.message : String(error) };
  }
}

/** Copy a shipped or global charter into the workspace, where it overrides the original. Never overwrites. */
export async function customizeCharter(ide: IDE, name: unknown, opts: { preset?: unknown; globalDir?: string } = {}): Promise<OrgConfigResult & { uri?: string }> {
  const root = await rootOf(ide);
  if (!root) {
    return { ok: false, error: "Open a folder to set up the Department." };
  }
  const snapshot = await readOrgConfig(ide, opts);
  const charters = withPresetCharters(await loadCharters(ide), snapshot.preset as OrgPreset);
  const charter = typeof name === "string" ? charters.charters.get(name) : undefined;
  if (!charter) {
    return { ok: false, error: "No such role." };
  }
  if (charter.origin === "workspace" || charter.origin === "legacy") {
    return { ok: true, uri: asUri(charter.source), config: snapshot };
  }
  try {
    const file = path.join(root, WORKSPACE_ORG_ROLES_DIR, `${charter.name}.md`);
    const text = fs.readFileSync(localPathOrUriToPath(charter.source), "utf8");
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, text, { flag: "wx" });
    return { ok: true, uri: localPathToUri(file), config: await readOrgConfig(ide, opts) };
  } catch (error) {
    return { ok: false, error: error instanceof Error ? error.message : String(error) };
  }
}

/** The active roadmap and the seats' scorecards (read only; needs the Department on). */
export async function orgInsights(ctx: Pick<BoardContext, "store" | "chart">): Promise<OrgInsights> {
  const roadmap = await activeRoadmap(ctx.store);
  const data = await loadScorecardData(ctx.store);
  const out: OrgInsights = {
    scorecards: computeScorecards(data, ctx.chart).bySeat.map((c) => ({
      seat: c.key,
      role: c.role,
      tickets: c.tickets,
      sessions: c.sessions,
      firstPass: { k: c.firstPassApproval.k, n: c.firstPassApproval.n },
      redOracle: { k: c.redOracle.k, n: c.redOracle.n },
      reopen: { k: c.reopen.k, n: c.reopen.n },
      reverts: c.reverts,
      bounces: c.bounces,
      tokens: c.tokens,
    })),
  };
  if (roadmap) {
    const epics = new Map((await ctx.store.list("epic")).rows.map((e) => [e.id, e]));
    const ids = new Set(roadmap.items.flatMap((i) => (i.epicId ? [i.epicId] : [])));
    out.roadmap = {
      id: roadmap.id,
      title: roadmap.title,
      goal: roadmap.goal,
      start: roadmap.period.start,
      end: roadmap.period.end,
      budgetTokens: roadmap.budget?.tokens,
      spentTokens: roadmapSpend(ids, data.tickets, data.ledger),
      items: roadmap.items.map((i) => ({
        id: i.id,
        title: i.title,
        milestone: roadmap.milestones.find((m) => m.id === i.milestone)?.title ?? i.milestone,
        epicId: i.epicId,
        state: i.skipped ?? (i.epicId ? (epics.get(i.epicId)?.state ?? "open") : "planned"),
      })),
    };
  }
  return out;
}
