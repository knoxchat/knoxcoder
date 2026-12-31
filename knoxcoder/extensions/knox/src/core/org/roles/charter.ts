/**
 * Role charters (ORG-005).
 *
 * A charter is a markdown file with YAML frontmatter, a superset of the
 * custom agent format (`.knoxcoder/agents/*.md`, `customAgents.ts`):
 *
 * ---
 * name: tech-lead                 # charter id (seat role slots reference it)
 * description: Owns a component    # one line
 * role: tech-lead                  # one of ORG_ROLES; absent = legacy agent
 * tier: top                        # low | mid | top
 * tools: [builtin_read_file]       # optional allowlist (narrows only)
 * readonly: true                   # optional; forced true for read-only roles
 * model: my-model                  # optional model title hint
 * authority: [pr.approve]          # org actions this charter claims
 * forbids: [code.write]            # org actions it gives up (beats authority)
 * writeScope: ["docs/**"]          # optional write globs (narrows ticket scope)
 * memoryScope: [project, role:tech-lead]
 * outputSchema: review             # typed result the seat must return
 * budgetDefault: { tokens: 60000, maxSteps: 16 }
 * escalatesTo: engineering-manager # role id or `ceo`
 * status: candidate                # optional; a candidate is never staffed (ORG-142)
 * ---
 * System prompt body (the charter text)...
 *
 * Rules (docs/org/contract.md):
 *  - A charter can only narrow. Its authority is intersected with the role's
 *    ceiling in code (`ROLE_AUTHORITY_CEILING`), so a workspace override can
 *    never grant an engineer `land` or a reviewer `code.write` (I-4, I-5).
 *  - No charter action edits org.yaml or charters; that is the CEO's alone
 *    and has no action name at all.
 *  - A file without `role` is a legacy custom agent and parses exactly as
 *    `parseCustomAgent` does, staffed as an engineer-like custom seat.
 */

import fs from "fs";
import os from "os";
import path from "path";

import { z } from "zod";

import type { IDE } from "../..";
import {
  parseCustomAgent,
  splitAgentFrontmatter,
  type CustomAgentDef,
} from "../../tools/subagent/customAgents";
import { KNOX_GLOBAL_DIR_NAME } from "../../util/globalDirName";
import { localPathOrUriToPath, localPathToUri } from "../../util/pathToUri";
import {
  CEO_SEAT_ID,
  ORG_ROLES,
  orgRoleSchema,
  scopePathSchema,
  seatTierSchema,
  type OrgRole,
} from "../types";

// ---------------------------------------------------------------------------
// Org actions (the separation-of-duties vocabulary)

export const ORG_ACTIONS = [
  "epic.open",
  "ticket.create",
  "ticket.edit",
  "ticket.assign",
  "ticket.priority.high",
  "scope.request",
  "scope.approve",
  "rfc.write",
  "rfc.approve",
  "design.veto",
  "spike.write",
  /** Interface stubs on a `contract` ticket only (ORG-064). */
  "contract.write",
  "code.write",
  "tests.write",
  "docs.write",
  "pr.approve",
  "pr.request_changes",
  "security.signoff",
  "merge.block",
  "land",
  "revert",
  "incident.open",
  "release.propose",
  "memory.write",
  "feature.accept",
  "decision.open",
  "department.pause",
] as const;
export const orgActionSchema = z.enum(ORG_ACTIONS);
export type OrgAction = z.infer<typeof orgActionSchema>;

/**
 * The most each role may ever do. Charter `authority` is intersected with
 * this; nothing outside it can be claimed by editing a charter.
 */
export const ROLE_AUTHORITY_CEILING: Record<OrgRole, readonly OrgAction[]> = {
  "head-of-engineering": [
    "epic.open",
    "ticket.create",
    "ticket.edit",
    "ticket.priority.high",
    "rfc.approve",
    "decision.open",
    "department.pause",
  ],
  "product-manager": [
    "ticket.create",
    "ticket.edit",
    "feature.accept",
    "decision.open",
  ],
  architect: [
    "rfc.write",
    "rfc.approve",
    "design.veto",
    "spike.write",
    "contract.write",
    "decision.open",
  ],
  "engineering-manager": [
    "ticket.create",
    "ticket.edit",
    "ticket.assign",
    "scope.approve",
    "decision.open",
  ],
  "tech-lead": [
    "ticket.create",
    "ticket.edit",
    "scope.approve",
    "pr.approve",
    "pr.request_changes",
  ],
  // pr.approve: a second engineer seat reviews paths with no owner.
  engineer: ["code.write", "tests.write", "scope.request", "pr.approve", "pr.request_changes"],
  qa: ["ticket.create", "tests.write", "pr.request_changes"],
  security: ["ticket.create", "security.signoff", "merge.block"],
  release: ["land", "revert", "release.propose"],
  sre: ["ticket.create", "incident.open", "revert", "code.write"],
  writer: ["docs.write"],
  librarian: ["memory.write"],
  // pr.approve: L0 auto-review only; the workflow enforces the risk level.
  scout: ["pr.approve"],
};

/** Roles that may write files at all. Every other role runs read-only. */
export const ROLES_THAT_WRITE: ReadonlySet<OrgRole> = new Set<OrgRole>([
  "architect", // spike or contract ticket only (policy checks the ticket type)
  "engineer",
  "qa",
  "release",
  "sre",
  "writer",
]);

/** Write globs a role can never widen past. Undefined = ticket scope only. */
export const ROLE_WRITE_CEILING: Partial<Record<OrgRole, readonly string[]>> = {
  qa: [
    "**/*.test.*",
    "**/*.spec.*",
    "**/test/**",
    "**/tests/**",
    "**/__tests__/**",
    "**/testdata/**",
  ],
  writer: ["docs/**", "**/*.md", "**/*.mdx", "**/*.rst", "**/*.txt"],
};

// ---------------------------------------------------------------------------
// Typed results

/** Result shapes a seat may be asked to return. Schemas live in seat.ts (ORG-020). */
export const CHARTER_OUTPUT_SCHEMAS = [
  "summary",
  "status_report",
  "plan",
  "rfc",
  "change_request",
  "review",
  "test_report",
  "security_review",
  "land_report",
  "incident",
  "docs_change",
  "memory_entries",
  "findings",
] as const;
export const charterOutputSchemaSchema = z.enum(CHARTER_OUTPUT_SCHEMAS);
export type CharterOutputSchema = z.infer<typeof charterOutputSchemaSchema>;

// ---------------------------------------------------------------------------
// Charter

const NAME_RE = /^[a-zA-Z0-9][a-zA-Z0-9_-]{0,47}$/;
const MEMORY_SCOPE_RE = /^(project|(team|role|file|ticket):[^\s]{1,200})$/;

export const CHARTER_SOURCES = ["builtin", "global", "workspace", "legacy"] as const;
export type CharterOrigin = (typeof CHARTER_SOURCES)[number];

const stringList = z
  .union([z.array(z.string()), z.string()])
  .transform((v) =>
    (Array.isArray(v) ? v : v.split(","))
      .map((s) => s.trim())
      .filter(Boolean),
  );

const charterMetaSchema = z
  .object({
    name: z.string().trim().regex(NAME_RE, "expected a charter name").optional(),
    description: z.string().trim().max(500).optional(),
    role: orgRoleSchema,
    tier: seatTierSchema.default("mid"),
    tools: stringList.optional(),
    readonly: z.boolean().optional(),
    model: z.string().trim().min(1).max(256).optional(),
    authority: z.array(orgActionSchema).max(ORG_ACTIONS.length).optional(),
    forbids: z.array(orgActionSchema).max(ORG_ACTIONS.length).default([]),
    writeScope: z.array(scopePathSchema).max(100).optional(),
    memoryScope: z
      .array(z.string().regex(MEMORY_SCOPE_RE, "expected project | team:<id> | role:<id> | file:<path> | ticket:<id>"))
      .max(20)
      .optional(),
    outputSchema: charterOutputSchemaSchema.default("summary"),
    budgetDefault: z
      .object({
        tokens: z.number().int().positive().max(10_000_000).optional(),
        maxSteps: z.number().int().positive().max(200).optional(),
      })
      .strict()
      .default({}),
    escalatesTo: z.union([orgRoleSchema, z.literal(CEO_SEAT_ID)]).optional(),
    /**
     * ORG-142 / ORG-144: a hired or imported charter starts as `candidate`
     * and is never staffed until the bench passes and the CEO promotes it.
     */
    status: z.enum(["active", "candidate"]).default("active"),
  })
  .strict();

export interface Charter {
  /** Charter id. Built-ins use the role id (`tech-lead`). */
  name: string;
  description: string;
  /** Charter text (system prompt body). */
  prompt: string;
  role: OrgRole;
  tier: z.infer<typeof seatTierSchema>;
  /** Tool-name allowlist. Undefined = everything the role's profile allows. */
  tools?: string[];
  /** Effective: true for every role outside ROLES_THAT_WRITE. */
  readonly: boolean;
  model?: string;
  /** Effective authority: (claimed ∩ role ceiling) − forbids. Sorted. */
  authority: OrgAction[];
  forbids: OrgAction[];
  /** Effective write globs. `[]` = no writes; undefined = ticket scope only. */
  writeScope?: string[];
  memoryScope: string[];
  outputSchema: CharterOutputSchema;
  budgetDefault: { tokens?: number; maxSteps?: number };
  escalatesTo: OrgRole | typeof CEO_SEAT_ID;
  origin: CharterOrigin;
  source: string;
  /** True for an old `.knoxcoder/agents/*.md` file with no `role`. */
  legacy: boolean;
  /** Authority the file claimed that the role ceiling dropped (shown as a warning). */
  droppedAuthority: OrgAction[];
  /** Hired or imported, not yet proven on the bench: never staffed (ORG-142, ORG-144). */
  candidate: boolean;
}

export type CharterParseResult =
  | { ok: true; charter: Charter }
  | { ok: false; source: string; error: string };

/** Default escalation path from the org chart. */
export const DEFAULT_ESCALATION: Record<OrgRole, OrgRole | typeof CEO_SEAT_ID> = {
  "head-of-engineering": CEO_SEAT_ID,
  "product-manager": "head-of-engineering",
  architect: "head-of-engineering",
  "engineering-manager": "head-of-engineering",
  "tech-lead": "engineering-manager",
  engineer: "tech-lead",
  qa: "head-of-engineering",
  security: "head-of-engineering",
  release: "head-of-engineering",
  sre: "head-of-engineering",
  writer: "engineering-manager",
  librarian: "head-of-engineering",
  scout: "engineering-manager",
};

function sortActions(actions: Iterable<OrgAction>): OrgAction[] {
  const order = new Map(ORG_ACTIONS.map((a, i) => [a, i]));
  return [...new Set(actions)].sort((a, b) => order.get(a)! - order.get(b)!);
}

/** (claimed ∩ ceiling) − forbids, plus what the ceiling dropped. */
export function effectiveAuthority(
  role: OrgRole,
  claimed: readonly OrgAction[] | undefined,
  forbids: readonly OrgAction[],
): { authority: OrgAction[]; dropped: OrgAction[] } {
  const ceiling = new Set(ROLE_AUTHORITY_CEILING[role]);
  const want = claimed ?? ROLE_AUTHORITY_CEILING[role];
  const deny = new Set(forbids);
  return {
    authority: sortActions(want.filter((a) => ceiling.has(a) && !deny.has(a))),
    dropped: sortActions(want.filter((a) => !ceiling.has(a))),
  };
}

/**
 * Glob narrowing: keep a charter glob only if the role ceiling has no write
 * list, or the glob is literally in it. Lexical, not set algebra over globs:
 * a broader custom glob is dropped rather than guessed at.
 */
function effectiveWriteScope(
  role: OrgRole,
  readonly: boolean,
  claimed: string[] | undefined,
): string[] | undefined {
  if (readonly) {
    return [];
  }
  const ceiling = ROLE_WRITE_CEILING[role];
  if (!ceiling) {
    return claimed;
  }
  if (!claimed) {
    return [...ceiling];
  }
  const allowed = new Set(ceiling);
  return claimed.filter((g) => allowed.has(g));
}

function formatZodError(error: z.ZodError): string {
  return error.issues
    .slice(0, 5)
    .map((issue) => `${issue.path.join(".") || "(root)"}: ${issue.message}`)
    .join("; ");
}

function fileStem(source: string): string {
  return source.replace(/^.*[\\/]/, "").replace(/\.md$/i, "");
}

/** Legacy custom agent → engineer-like custom seat. Fields copied unchanged. */
export function charterFromCustomAgent(def: CustomAgentDef): Charter {
  const writes = !def.readonly;
  return {
    name: def.name,
    description: def.description,
    prompt: def.prompt,
    role: "engineer",
    tier: "mid",
    tools: def.tools,
    readonly: def.readonly,
    model: def.model,
    authority: writes ? sortActions(["code.write", "tests.write", "scope.request"]) : [],
    forbids: [],
    writeScope: writes ? undefined : [],
    memoryScope: ["project"],
    outputSchema: "summary",
    budgetDefault: {},
    escalatesTo: DEFAULT_ESCALATION.engineer,
    origin: "legacy",
    source: def.source,
    legacy: true,
    droppedAuthority: [],
    candidate: false,
  };
}

/**
 * Parse one charter file. Never throws. A file with no `role` is a legacy
 * custom agent (same result as `parseCustomAgent`, wrapped).
 */
export function parseCharter(
  text: string,
  source: string,
  origin: Exclude<CharterOrigin, "legacy"> = "workspace",
): CharterParseResult {
  const split = splitAgentFrontmatter(text);
  if (!split) {
    return { ok: false, source, error: "frontmatter is not valid YAML" };
  }
  if (split.meta.role === undefined) {
    const def = parseCustomAgent(text, source);
    if (!def) {
      return { ok: false, source, error: "not a charter or custom agent (missing name or body)" };
    }
    return { ok: true, charter: charterFromCustomAgent(def) };
  }
  const parsed = charterMetaSchema.safeParse(split.meta);
  if (!parsed.success) {
    return { ok: false, source, error: formatZodError(parsed.error) };
  }
  const meta = parsed.data;
  const name = meta.name ?? fileStem(source);
  if (!NAME_RE.test(name)) {
    return { ok: false, source, error: `name: invalid charter name "${name}"` };
  }
  const prompt = split.body.trim();
  if (!prompt) {
    return { ok: false, source, error: "charter body is empty" };
  }
  const readonly = meta.readonly === true || !ROLES_THAT_WRITE.has(meta.role);
  const { authority, dropped } = effectiveAuthority(meta.role, meta.authority, meta.forbids);
  const tools = meta.tools && meta.tools.length ? meta.tools : undefined;
  return {
    ok: true,
    charter: {
      name,
      description: meta.description ?? "",
      prompt,
      role: meta.role,
      tier: meta.tier,
      tools,
      readonly,
      model: meta.model,
      authority,
      forbids: sortActions(meta.forbids),
      writeScope: effectiveWriteScope(meta.role, readonly, meta.writeScope),
      memoryScope: meta.memoryScope ?? ["project", `role:${meta.role}`],
      outputSchema: meta.outputSchema,
      budgetDefault: meta.budgetDefault,
      escalatesTo: meta.escalatesTo ?? DEFAULT_ESCALATION[meta.role],
      origin,
      source,
      legacy: false,
      droppedAuthority: dropped,
      candidate: meta.status === "candidate",
    },
  };
}

export function charterCan(charter: Charter, action: OrgAction): boolean {
  return charter.authority.includes(action);
}

// ---------------------------------------------------------------------------
// Loading

export const WORKSPACE_ORG_ROLES_DIR = ".knoxcoder/org/roles";

export function globalOrgRolesDir(): string {
  const root = (
    process.env.KNOX_GLOBAL_DIR ?? path.join(os.homedir(), KNOX_GLOBAL_DIR_NAME)
  ).replace(/[\\/]+$/, "");
  return path.join(root, "org", "roles");
}

function moduleDir(): string {
  try {
    // CJS bundle. Do not use import.meta (core compiles as commonjs too).
    if (typeof __dirname === "string" && __dirname.length > 0) {
      return __dirname;
    }
  } catch {
    // ESM runtime without __dirname
  }
  return path.join(process.cwd(), "org", "roles");
}

/**
 * Shipped charters: `org/roles/builtin` in source, `org-roles` next to the
 * bundle after esbuild (copied by scripts/copy-native.mts).
 */
export function getBuiltinChartersPath(): string {
  const dir = moduleDir();
  for (const candidate of [path.join(dir, "builtin"), path.join(dir, "org-roles")]) {
    if (fs.existsSync(candidate)) {
      return candidate;
    }
  }
  return path.join(dir, "builtin");
}

export interface CharterSet {
  /** By charter name. Workspace beats global beats builtin. */
  charters: Map<string, Charter>;
  /** Files that failed to parse; surfaced like config.yaml errors. */
  errors: { source: string; error: string }[];
  /** Non-fatal notes (authority dropped by a role ceiling). */
  warnings: { source: string; message: string }[];
}

function addParsed(set: CharterSet, result: CharterParseResult): void {
  if (!result.ok) {
    set.errors.push({ source: result.source, error: result.error });
    return;
  }
  const { charter } = result;
  if (charter.droppedAuthority.length) {
    set.warnings.push({
      source: charter.source,
      message: `role ${charter.role} cannot claim: ${charter.droppedAuthority.join(", ")}`,
    });
  }
  if (!set.charters.has(charter.name)) {
    set.charters.set(charter.name, charter);
  }
}

/** Shipped charters, read synchronously from disk. A preset may filter them. */
export function loadBuiltinCharters(dir = getBuiltinChartersPath()): CharterSet {
  const set: CharterSet = { charters: new Map(), errors: [], warnings: [] };
  let files: string[];
  try {
    files = fs.readdirSync(dir).filter((f) => f.toLowerCase().endsWith(".md")).sort();
  } catch {
    return set;
  }
  for (const file of files) {
    const source = path.join(dir, file);
    addParsed(set, parseCharter(fs.readFileSync(source, "utf8"), source, "builtin"));
  }
  return set;
}

/** Extra charters a preset ships (`presets/<name>/*.md`); none for unknown names. */
export function loadPresetCharters(
  preset: string,
  dir = getBuiltinChartersPath(),
): CharterSet {
  if (!/^[a-z][a-z0-9-]{0,31}$/.test(preset)) {
    return { charters: new Map(), errors: [], warnings: [] };
  }
  return loadBuiltinCharters(path.join(dir, "presets", preset));
}

async function loadDir(
  ide: IDE,
  dirPath: string,
  origin: "workspace" | "global",
  set: CharterSet,
): Promise<void> {
  const dirUri = localPathToUri(dirPath);
  let entries: [string, number][];
  try {
    entries = await ide.listDir(dirUri);
  } catch {
    return;
  }
  for (const [file] of entries.sort((a, b) => a[0].localeCompare(b[0]))) {
    if (!file.toLowerCase().endsWith(".md")) {
      continue;
    }
    const source = `${dirUri}/${file}`;
    let text: string;
    try {
      text = await ide.readFile(source);
    } catch {
      continue;
    }
    addParsed(set, parseCharter(text, source, origin));
  }
}

/**
 * All charters visible to a workspace: workspace `.knoxcoder/org/roles`,
 * then global `~/.knoxcoder/org/roles`, then the shipped built-ins. Legacy
 * custom agents are added by name only when no charter already uses it.
 */
export async function loadCharters(
  ide: IDE,
  opts: { builtinDir?: string; legacyAgents?: CustomAgentDef[] } = {},
): Promise<CharterSet> {
  const set: CharterSet = { charters: new Map(), errors: [], warnings: [] };
  try {
    for (const dir of await ide.getWorkspaceDirs()) {
      const root = localPathOrUriToPath(dir).replace(/[\\/]+$/, "");
      await loadDir(ide, path.join(root, WORKSPACE_ORG_ROLES_DIR), "workspace", set);
    }
  } catch {
    // unreadable workspace: still load global and built-ins
  }
  await loadDir(ide, globalOrgRolesDir(), "global", set);
  const builtin = loadBuiltinCharters(opts.builtinDir);
  for (const charter of builtin.charters.values()) {
    if (!set.charters.has(charter.name)) {
      set.charters.set(charter.name, charter);
    }
  }
  set.errors.push(...builtin.errors);
  set.warnings.push(...builtin.warnings);
  for (const def of opts.legacyAgents ?? []) {
    if (!set.charters.has(def.name)) {
      set.charters.set(def.name, charterFromCustomAgent(def));
    }
  }
  return set;
}

/** Every role has a shipped charter (asserted by tests). */
export const BUILTIN_CHARTER_NAMES: readonly OrgRole[] = ORG_ROLES;
