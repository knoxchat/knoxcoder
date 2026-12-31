/**
 * Dependency gate (ORG-101): a new or upgraded dependency gets a Security
 * review with audit evidence when the tools are there, and a license check.
 *
 * Everything is rules over local data:
 *  - `dependencyChanges` reads manifest lines from the patch (package.json,
 *    Cargo.toml, go.mod, requirements*.txt, pyproject.toml) and pairs a
 *    removed and an added line of the same name as an upgrade;
 *  - licenses come from what is already on disk in the worktree
 *    (`node_modules/<name>/package.json`, the cargo registry source) and are
 *    judged against the org's allow / deny lists (SPDX expressions: `OR`
 *    needs one allowed branch, `AND` needs every branch). Not found locally =
 *    "unknown", never "allowed";
 *  - audits run through the command policy. `cargo audit --no-fetch` reads
 *    the local advisory DB. `npm audit` asks the registry, so it runs only
 *    when org.yaml opts in (`dependencies.audit.npm: true`).
 *    No tool / not opted in / could not run = "not audited", never clean.
 *
 * Code turns the evidence into review findings: a denied license or a
 * critical / high advisory is a blocker (the security stage then blocks);
 * an unknown license is a minor finding the Security Officer weighs.
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { parseNpmAudit, type AuditSummary } from "../context/memory/selfImprove/healthReport";
import { BuiltInToolNames } from "../tools/builtIn";
import { evaluateToolPolicy } from "../tools/toolPolicy";
import { nodeCommandRunner, type CommandRunner } from "./ports";
import type { Review } from "./types";

export type Ecosystem = "npm" | "cargo" | "go" | "pip";

export interface DependencyChange {
  ecosystem: Ecosystem;
  manifest: string;
  name: string;
  from?: string;
  to: string;
  kind: "added" | "upgraded";
}

export interface DependencyPolicy {
  allowLicenses: string[];
  denyLicenses: string[];
  audit: { npm: boolean; cargo: boolean };
}

/** Permissive licenses; copyleft and source-available licenses need a person to allow them. */
export const DEFAULT_ALLOW_LICENSES: readonly string[] = [
  "MIT",
  "MIT-0",
  "ISC",
  "BSD-2-Clause",
  "BSD-3-Clause",
  "0BSD",
  "Apache-2.0",
  "Unlicense",
  "CC0-1.0",
  "Zlib",
  "BlueOak-1.0.0",
  "Python-2.0",
  "Unicode-3.0",
  "Unicode-DFS-2016",
];
export const DEFAULT_DENY_LICENSES: readonly string[] = ["AGPL-*", "SSPL-*", "BUSL-*", "Elastic-*", "Commons-Clause", "UNLICENSED"];

export const DEFAULT_DEPENDENCY_POLICY: DependencyPolicy = {
  allowLicenses: [...DEFAULT_ALLOW_LICENSES],
  denyLicenses: [...DEFAULT_DENY_LICENSES],
  audit: { npm: false, cargo: true },
};

// ---------------------------------------------------------------------------
// Changes from the patch

const ECOSYSTEM_OF: readonly [RegExp, Ecosystem][] = [
  [/(?:^|\/)package\.json$/i, "npm"],
  [/(?:^|\/)cargo\.toml$/i, "cargo"],
  [/(?:^|\/)go\.mod$/i, "go"],
  [/(?:^|\/)(?:requirements[^/]*\.txt|pyproject\.toml)$/i, "pip"],
];

/** Lines that are not dependencies even though they look like `key = "1.0"`. */
const NOT_A_DEP = new Set(["version", "edition", "rust-version", "name", "description", "license", "authors", "readme", "homepage", "repository", "go", "toolchain", "requires-python", "python"]);

function parseDepLine(ecosystem: Ecosystem, raw: string): { name: string; version: string } | undefined {
  const l = raw.trim().replace(/,$/, "");
  let m: RegExpExecArray | null;
  switch (ecosystem) {
    case "npm":
      m = /^"((?:@[\w.-]+\/)?[\w.-]+)"\s*:\s*"([^"]+)"$/.exec(l);
      return m && /^[~^<>=*]?\s*(?:\d|workspace:|npm:|git|https?:|file:|latest)/.test(m[2]) ? { name: m[1], version: m[2] } : undefined;
    case "cargo":
      m = /^([\w-]+)\s*=\s*(?:"([^"]+)"|\{.*?\bversion\s*=\s*"([^"]+)".*\}|\{.*\b(?:git|path)\s*=\s*"([^"]+)".*\})$/.exec(l);
      return m && !NOT_A_DEP.has(m[1]) ? { name: m[1], version: m[2] ?? m[3] ?? m[4] } : undefined;
    case "go":
      m = /^(?:require\s+)?([\w.-]+\.[\w.-]+\/[\w./-]+)\s+(v[\w.+-]+)/.exec(l);
      return m ? { name: m[1], version: m[2] } : undefined;
    case "pip":
      m = /^"?([A-Za-z0-9][\w.-]*)\s*(?:\[[\w,.-]+\])?\s*((?:==|>=|<=|~=|!=|>|<)\s*[\w.*+-]+)/.exec(l);
      return m && !NOT_A_DEP.has(m[1].toLowerCase()) ? { name: m[1], version: m[2].replace(/\s+/g, "") } : undefined;
  }
}

const NPM_DEP_SECTIONS = /^(?:dependencies|devDependencies|peerDependencies|optionalDependencies|bundleDependencies|bundledDependencies)$/;
const CARGO_DEP_SECTION = /^(?:(?:target\..+\.)?(?:dependencies|dev-dependencies|build-dependencies)(?:\..+)?|workspace\.dependencies)$/;
const PIP_DEP_SECTION = /^(?:project|project\.optional-dependencies|tool\.poetry\.(?:dev-)?dependencies|tool\.poetry\.group\..+\.dependencies)$/;

/**
 * Manifest lines of one file in patch order, with the section each sits in
 * (`dep` / `other`, or `unknown` when the header is outside the hunk).
 */
interface ManifestLine {
  sign: "+" | "-" | " ";
  text: string;
  section: "dep" | "other" | "unknown";
}

function manifestLines(patch: string): Map<string, ManifestLine[]> {
  const out = new Map<string, ManifestLine[]>();
  let file: string | undefined;
  let ecosystem: Ecosystem | undefined;
  let section: ManifestLine["section"] = "unknown";
  let oldFile: string | undefined;
  for (const raw of patch.split("\n")) {
    if (raw.startsWith("diff --git ")) {
      file = undefined;
      oldFile = undefined;
      continue;
    }
    if (raw.startsWith("--- ")) {
      const src = raw.slice(4).trim();
      oldFile = src === "/dev/null" ? undefined : src.replace(/^a\//, "");
      continue;
    }
    if (raw.startsWith("+++ ")) {
      const target = raw.slice(4).trim();
      file = target === "/dev/null" ? oldFile : target.replace(/^b\//, "");
      ecosystem = file ? ECOSYSTEM_OF.find(([re]) => re.test(file!))?.[1] : undefined;
      section = "unknown";
      continue;
    }
    if (raw.startsWith("@@")) {
      section = "unknown";
      continue;
    }
    if (!file || !ecosystem) {
      continue;
    }
    const sign = raw[0] === "+" || raw[0] === "-" ? raw[0] : " ";
    const text = sign === " " ? raw.slice(raw.startsWith(" ") ? 1 : 0) : raw.slice(1);
    if (ecosystem === "npm") {
      const open = /^\s*"([^"]+)"\s*:\s*\{\s*$/.exec(text);
      if (open) {
        section = NPM_DEP_SECTIONS.test(open[1]) ? "dep" : "other";
        continue;
      }
      if (/^\s*\},?\s*$/.test(text)) {
        section = "other";
        continue;
      }
    } else if (ecosystem === "cargo" || ecosystem === "pip") {
      const header = /^\s*\[+([^\]]+)\]+\s*$/.exec(text);
      if (header) {
        const name = header[1].trim();
        section = (ecosystem === "cargo" ? CARGO_DEP_SECTION : PIP_DEP_SECTION).test(name) ? "dep" : "other";
        continue;
      }
    }
    const list = out.get(file) ?? [];
    list.push({ sign, text, section });
    out.set(file, list);
  }
  return out;
}

export function dependencyChanges(patch: string): DependencyChange[] {
  const out: DependencyChange[] = [];
  for (const [file, lines] of manifestLines(patch)) {
    const ecosystem = ECOSYSTEM_OF.find(([re]) => re.test(file))![1];
    // go.mod and requirements*.txt have no non-dependency sections worth tracking.
    const counts = (l: ManifestLine) => l.section !== "other" || ecosystem === "go" || (ecosystem === "pip" && !/\.toml$/i.test(file));
    const before = new Map<string, string>();
    for (const l of lines.filter((x) => x.sign === "-" && counts(x))) {
      const dep = parseDepLine(ecosystem, l.text);
      if (dep) {
        before.set(dep.name, dep.version);
      }
    }
    for (const l of lines.filter((x) => x.sign === "+" && counts(x))) {
      const dep = parseDepLine(ecosystem, l.text);
      if (!dep || (l.section === "unknown" && NOT_A_DEP.has(dep.name.toLowerCase()))) {
        continue;
      }
      const from = before.get(dep.name);
      if (from === dep.version) {
        continue; // moved, not changed
      }
      out.push({ ecosystem, manifest: file, name: dep.name, to: dep.version, ...(from !== undefined ? { from, kind: "upgraded" as const } : { kind: "added" as const }) });
    }
  }
  return out.sort((a, b) => a.manifest.localeCompare(b.manifest) || a.name.localeCompare(b.name));
}

// ---------------------------------------------------------------------------
// Licenses

function globMatch(id: string, pattern: string): boolean {
  const p = pattern.toLowerCase();
  const s = id.toLowerCase();
  return p.endsWith("*") ? s.startsWith(p.slice(0, -1)) : s === p;
}

export type LicenseVerdict = "allowed" | "denied" | "unknown";

/**
 * Judge an SPDX expression. Deny wins in an AND; an OR is allowed when one
 * branch is allowed and denied only when every branch is. Anything not on
 * either list is unknown. Parentheses are flattened (lexical, conservative).
 */
export function licenseVerdict(expression: string | undefined, policy: Pick<DependencyPolicy, "allowLicenses" | "denyLicenses">): LicenseVerdict {
  const expr = (expression ?? "").replace(/[()]/g, " ").replace(/\s+/g, " ").trim();
  if (!expr) {
    return "unknown";
  }
  const one = (id: string): LicenseVerdict => {
    const clean = id.replace(/\+$/, "").replace(/\s+WITH\s+.*$/i, "").trim();
    if (policy.denyLicenses.some((p) => globMatch(clean, p))) {
      return "denied";
    }
    return policy.allowLicenses.some((p) => globMatch(clean, p)) ? "allowed" : "unknown";
  };
  const ors = expr.split(/\s+OR\s+|\s*\/\s*/i).map((branch) => {
    const ands = branch.split(/\s+AND\s+/i).map(one);
    return ands.includes("denied") ? "denied" : ands.every((v) => v === "allowed") ? "allowed" : "unknown";
  });
  if (ors.includes("allowed")) {
    return "allowed";
  }
  return ors.every((v) => v === "denied") ? "denied" : "unknown";
}

/** License of a dependency from files already on disk. Undefined = not found locally. */
export type LicenseLookup = (root: string, change: DependencyChange) => string | undefined;

function readJsonLicense(file: string): string | undefined {
  try {
    const pkg = JSON.parse(fs.readFileSync(file, "utf8")) as { license?: unknown; licenses?: { type?: string }[] };
    if (typeof pkg.license === "string") {
      return pkg.license;
    }
    if (pkg.license && typeof (pkg.license as { type?: unknown }).type === "string") {
      return (pkg.license as { type: string }).type;
    }
    return pkg.licenses?.map((l) => l.type).filter(Boolean).join(" OR ") || undefined;
  } catch {
    return undefined;
  }
}

function cargoRegistryLicense(name: string, version: string): string | undefined {
  const base = path.join(process.env.CARGO_HOME ?? path.join(os.homedir(), ".cargo"), "registry", "src");
  const exact = version.replace(/^[=^~]/, "");
  let indexes: string[];
  try {
    indexes = fs.readdirSync(base);
  } catch {
    return undefined;
  }
  for (const index of indexes) {
    let dirs: string[];
    try {
      dirs = fs.readdirSync(path.join(base, index)).filter((d) => d.startsWith(`${name}-`)).sort().reverse();
    } catch {
      continue;
    }
    const pick = dirs.find((d) => d === `${name}-${exact}`) ?? dirs.find((d) => d.startsWith(`${name}-${exact}`));
    if (!pick) {
      continue;
    }
    try {
      const toml = fs.readFileSync(path.join(base, index, pick, "Cargo.toml"), "utf8");
      const m = /^\s*license\s*=\s*"([^"]+)"/m.exec(toml);
      if (m) {
        return m[1];
      }
    } catch {
      // keep looking
    }
  }
  return undefined;
}

export const localLicenseLookup: LicenseLookup = (root, change) => {
  if (change.ecosystem === "npm") {
    const dir = path.join(root, path.dirname(change.manifest), "node_modules", ...change.name.split("/"));
    return readJsonLicense(path.join(dir, "package.json")) ?? readJsonLicense(path.join(root, "node_modules", ...change.name.split("/"), "package.json"));
  }
  if (change.ecosystem === "cargo") {
    return cargoRegistryLicense(change.name, change.to);
  }
  return undefined;
};

// ---------------------------------------------------------------------------
// Audits

export interface AuditEvidence {
  tool: "npm audit" | "cargo audit";
  command: string;
  /** False = not audited (not opted in, no tool, refused, or unparseable): never clean. */
  ran: boolean;
  counts?: AuditSummary;
  note: string;
}

export interface DependencyAuditor {
  audit(root: string, ecosystems: ReadonlySet<Ecosystem>, policy: DependencyPolicy): Promise<AuditEvidence[]>;
}

/** `cargo audit --json`: every listed vulnerability counts as high (RustSec lists vulnerabilities, not notes). */
export function parseCargoAudit(json: string): AuditSummary | undefined {
  try {
    const v = JSON.parse(json)?.vulnerabilities;
    if (!v || typeof v.count !== "number") {
      return undefined;
    }
    return { critical: 0, high: v.count, moderate: 0, low: 0 };
  } catch {
    return undefined;
  }
}

/** The JSON object in a command's output (tools print notes around it). */
function jsonPart(output: string): string {
  const start = output.indexOf("{");
  const end = output.lastIndexOf("}");
  return start >= 0 && end > start ? output.slice(start, end + 1) : output;
}

export function createCommandDependencyAuditor(options: { run?: CommandRunner; timeoutMs?: number } = {}): DependencyAuditor {
  const run = options.run ?? nodeCommandRunner;
  const timeoutMs = options.timeoutMs ?? 5 * 60_000;
  const attempt = async (
    tool: AuditEvidence["tool"],
    command: string,
    root: string,
    parse: (json: string) => AuditSummary | undefined,
  ): Promise<AuditEvidence> => {
    const policy = evaluateToolPolicy({ toolName: BuiltInToolNames.RunTerminalCommand, args: { command, cwd: root }, workspaceDirs: [root] });
    if (policy.action === "deny") {
      return { tool, command, ran: false, note: `refused by policy: ${policy.reason}` };
    }
    const { output } = await run(command, root, timeoutMs);
    const counts = parse(jsonPart(output));
    return counts ? { tool, command, ran: true, counts, note: "ran" } : { tool, command, ran: false, note: "did not run or printed no report (tool missing?)" };
  };
  return {
    async audit(root, ecosystems, policy) {
      const out: AuditEvidence[] = [];
      if (ecosystems.has("npm")) {
        out.push(
          policy.audit.npm
            ? await attempt("npm audit", "npm audit --json", root, parseNpmAudit)
            : { tool: "npm audit", command: "npm audit --json", ran: false, note: "not run: it contacts the registry; set dependencies.audit.npm: true in org.yaml to allow it" },
        );
      }
      if (ecosystems.has("cargo")) {
        out.push(
          policy.audit.cargo
            ? await attempt("cargo audit", "cargo audit --no-fetch --json", root, parseCargoAudit)
            : { tool: "cargo audit", command: "cargo audit --no-fetch --json", ran: false, note: "disabled in org.yaml" },
        );
      }
      return out;
    },
  };
}

// ---------------------------------------------------------------------------
// Evidence → findings

export interface DependencyEvidence {
  changes: DependencyChange[];
  licenses: { change: DependencyChange; license?: string; verdict: LicenseVerdict }[];
  audits: AuditEvidence[];
}

export async function gatherDependencyEvidence(input: {
  root: string;
  patch: string;
  policy?: DependencyPolicy;
  auditor?: DependencyAuditor;
  lookup?: LicenseLookup;
}): Promise<DependencyEvidence | undefined> {
  const changes = dependencyChanges(input.patch);
  if (!changes.length) {
    return undefined;
  }
  const policy = input.policy ?? DEFAULT_DEPENDENCY_POLICY;
  const lookup = input.lookup ?? localLicenseLookup;
  const licenses = changes.map((change) => {
    const license = (() => {
      try {
        return lookup(input.root, change);
      } catch {
        return undefined;
      }
    })();
    return { change, ...(license ? { license } : {}), verdict: licenseVerdict(license, policy) };
  });
  const audits = input.auditor ? await input.auditor.audit(input.root, new Set(changes.map((c) => c.ecosystem)), policy).catch(() => []) : [];
  return { changes, licenses, audits };
}

type Finding = Review["findings"][number];

const describe = (c: DependencyChange) => `${c.name} ${c.from ? `${c.from} → ` : ""}${c.to}`;

export function dependencyFindings(e: DependencyEvidence): Finding[] {
  const out: Finding[] = [];
  for (const l of e.licenses) {
    if (l.verdict === "denied") {
      out.push({ file: l.change.manifest, severity: "blocker", message: `${describe(l.change)}: license ${l.license} is on the org's deny list` });
    } else if (l.verdict === "unknown") {
      out.push({
        file: l.change.manifest,
        severity: "minor",
        message: `${describe(l.change)}: license ${l.license ? `${l.license} is not on the allow list` : "could not be read locally"}; confirm it before landing`,
      });
    }
  }
  for (const a of e.audits) {
    if (a.ran && a.counts && a.counts.critical + a.counts.high > 0) {
      const manifest = e.changes.find((c) => (a.tool === "npm audit" ? c.ecosystem === "npm" : c.ecosystem === "cargo"))?.manifest ?? e.changes[0].manifest;
      out.push({ file: manifest, severity: "blocker", message: `${a.tool}: ${a.counts.critical} critical, ${a.counts.high} high advisories` });
    }
  }
  return out;
}

export function formatDependencyEvidence(e: DependencyEvidence): string {
  const lines = [
    "Changes:",
    ...e.changes.map((c) => `- [${c.ecosystem}] ${c.manifest}: ${c.kind} ${describe(c)}`),
    "",
    "Licenses (local files only):",
    ...e.licenses.map((l) => `- ${l.change.name}: ${l.license ?? "not found locally"} → ${l.verdict}`),
    "",
    "Audits:",
    ...(e.audits.length
      ? e.audits.map((a) =>
          a.ran && a.counts
            ? `- ${a.tool}: ${a.counts.critical} critical, ${a.counts.high} high, ${a.counts.moderate} moderate, ${a.counts.low} low`
            : `- ${a.tool}: not audited (${a.note})`,
        )
      : ["- none available (not audited)"]),
  ];
  return lines.join("\n");
}
