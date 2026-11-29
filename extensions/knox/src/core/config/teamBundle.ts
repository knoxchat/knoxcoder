/**
 * Team sharing (K-052): export a project's shared Knox setup as one versioned
 * JSON bundle and import it into another checkout.
 *
 * Included: `.knoxrules`, `AGENTS.md`, `.knoxcoder/AGENTS.md`, `.knoxcoder/hooks.json`,
 * `.knoxcoder/agents/*.md`, `skills/**`, and the Knox Department definition
 * (ORG-011): `.knoxcoder/org/org.yaml`, `.knoxcoder/org/roles/*.md`, and
 * `.knoxcoder/org/adr/*.md`. Never included: `.knoxcoder/config.yaml` (can hold
 * provider settings), credentials, memory, checkpoints, or org state
 * (`org.sqlite`, tickets, ledger).
 *
 * Safety: export refuses files that contain secrets. Import only writes the
 * allowed paths, rejects anything that escapes the target directory, keeps
 * existing files unless `overwrite`, and skips `.knoxcoder/hooks.json` (it runs
 * commands) unless `allowHooks`.
 *
 * Org marketplace (ORG-144): a bundle can be signed (ed25519 over the
 * canonical JSON of its files). Import reports whether it is unsigned,
 * signed by a key, or tampered with; the host shows that before writing.
 * Every imported Department charter (`.knoxcoder/org/roles/*.md`) is written
 * as `status: candidate`, so it is never staffed until it passes the bench
 * and the CEO promotes it, whoever signed it.
 *
 * Recipes as SOPs (ORG-144): Memory Brain recipes are sqlite rows, not files.
 * The caller passes the project's recipes; each one that is skill-eligible
 * (`isSkillEligible`: verified, replayed ok, never reverted or failed) travels
 * as `skills/<name>/SKILL.md` built by `buildSkillFromRecipe` (metadata and
 * paths only, redacted). A skill already in the checkout with that name wins.
 * On import they are ordinary skill files: nothing replays them.
 */

import { createHash, createPrivateKey, createPublicKey, generateKeyPairSync, sign as edSign, verify as edVerify, type KeyObject } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import { buildSkillFromRecipe } from "../context/memory/recipes/skillFromRecipe";
import type { Recipe } from "../context/memory/recipes/types";
import { containsSecret } from "../util/redactSecrets";

export const TEAM_BUNDLE_VERSION = 1;
const MAX_FILE_BYTES = 256 * 1024;
const MAX_FILES = 200;

export interface TeamBundleFile {
  path: string;
  content: string;
}

export interface TeamBundleSignature {
  alg: "ed25519";
  /** SPKI DER, base64. */
  publicKey: string;
  /** Signature over `canonicalBundleBytes`, base64. */
  value: string;
}

export interface TeamBundle {
  format: "knox-team-bundle";
  version: number;
  name: string;
  createdAt: string;
  files: TeamBundleFile[];
  signature?: TeamBundleSignature;
}

const SINGLE_FILES = [
  ".knoxrules",
  "AGENTS.md",
  ".knoxcoder/AGENTS.md",
  ".knoxcoder/hooks.json",
  ".knoxcoder/org/org.yaml",
];
const DIRS = [
  { dir: ".knoxcoder/agents", ext: /\.md$/i },
  { dir: "skills", ext: /.*/ },
  { dir: ".knoxcoder/org/roles", ext: /\.md$/i },
  { dir: ".knoxcoder/org/adr", ext: /\.md$/i },
];

const HOOKS_PATH = ".knoxcoder/hooks.json";

export function isAllowedBundlePath(rel: string): boolean {
  if (!rel || rel.includes("\0") || path.isAbsolute(rel) || /^[a-z]:/i.test(rel)) {
    return false;
  }
  const norm = path.posix.normalize(rel.replace(/\\/g, "/"));
  if (norm.startsWith("../") || norm === ".." || norm.includes("/../")) {
    return false;
  }
  if (SINGLE_FILES.includes(norm)) {
    return true;
  }
  return DIRS.some(
    ({ dir, ext }) => norm.startsWith(`${dir}/`) && norm.length > dir.length + 1 && ext.test(norm),
  );
}

function walk(root: string, rel: string, out: string[]): void {
  let entries: fs.Dirent[];
  try {
    entries = fs.readdirSync(path.join(root, rel), { withFileTypes: true });
  } catch {
    return;
  }
  for (const e of entries.sort((a, b) => a.name.localeCompare(b.name))) {
    const next = `${rel}/${e.name}`;
    if (e.isDirectory()) {
      if (e.name !== "node_modules" && e.name !== ".git") walk(root, next, out);
    } else if (e.isFile()) {
      out.push(next);
    }
  }
}

export interface ExportResult {
  bundle: TeamBundle;
  /** Files left out and why (secret found, too large, too many). */
  skipped: { path: string; reason: string }[];
}

export interface ExportOptions {
  /** The project's recipes (ORG-144); eligible ones are exported as skill files. */
  recipes?: readonly Recipe[];
}

/** Skill files for the skill-eligible recipes, skipping names in `taken` (paths). Deterministic order. */
export function recipeSkillFiles(recipes: readonly Recipe[], taken: ReadonlySet<string> = new Set()): TeamBundleFile[] {
  const out: TeamBundleFile[] = [];
  const seen = new Set(taken);
  for (const recipe of [...recipes].sort((a, b) => a.id.localeCompare(b.id))) {
    const proposal = buildSkillFromRecipe(recipe);
    if (!proposal) continue;
    const rel = `skills/${proposal.name}/SKILL.md`;
    if (seen.has(rel) || containsSecret(proposal.content)) continue;
    seen.add(rel);
    out.push({ path: rel, content: proposal.content });
  }
  return out;
}

export function exportTeamBundle(dir: string, name?: string, options: ExportOptions = {}): ExportResult {
  const root = path.resolve(dir);
  const candidates = [...SINGLE_FILES];
  for (const { dir: d, ext } of DIRS) {
    const found: string[] = [];
    walk(root, d, found);
    candidates.push(...found.filter((f) => ext.test(f)));
  }
  const files: TeamBundleFile[] = [];
  const skipped: ExportResult["skipped"] = [];
  for (const rel of candidates) {
    const abs = path.join(root, rel);
    let stat: fs.Stats;
    try {
      stat = fs.statSync(abs);
    } catch {
      continue;
    }
    if (!stat.isFile()) continue;
    if (stat.size > MAX_FILE_BYTES) {
      skipped.push({ path: rel, reason: "larger than 256 KB" });
      continue;
    }
    if (files.length >= MAX_FILES) {
      skipped.push({ path: rel, reason: `more than ${MAX_FILES} files` });
      continue;
    }
    let content: string;
    try {
      content = fs.readFileSync(abs, "utf-8");
    } catch {
      continue;
    }
    if (content.includes("\0")) {
      skipped.push({ path: rel, reason: "binary file" });
      continue;
    }
    if (containsSecret(content)) {
      skipped.push({ path: rel, reason: "contains what looks like a secret" });
      continue;
    }
    files.push({ path: rel, content });
  }
  if (options.recipes?.length) {
    for (const file of recipeSkillFiles(options.recipes, new Set(candidates))) {
      if (files.length >= MAX_FILES) {
        skipped.push({ path: file.path, reason: `more than ${MAX_FILES} files` });
        continue;
      }
      files.push(file);
    }
  }
  return {
    bundle: {
      format: "knox-team-bundle",
      version: TEAM_BUNDLE_VERSION,
      name: name || path.basename(root),
      createdAt: new Date().toISOString(),
      files,
    },
    skipped,
  };
}

export function parseTeamBundle(text: string): TeamBundle | { error: string } {
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch {
    return { error: "not valid JSON" };
  }
  const b = raw as Partial<TeamBundle>;
  if (b?.format !== "knox-team-bundle" || !Array.isArray(b.files)) {
    return { error: "not a Knox team bundle" };
  }
  if (typeof b.version !== "number" || b.version > TEAM_BUNDLE_VERSION) {
    return { error: `bundle version ${b.version} is newer than this Knox understands (${TEAM_BUNDLE_VERSION})` };
  }
  const files = b.files.filter(
    (f): f is TeamBundleFile =>
      !!f && typeof f.path === "string" && typeof f.content === "string",
  );
  const s = b.signature as Partial<TeamBundleSignature> | undefined;
  const signature =
    s && s.alg === "ed25519" && typeof s.publicKey === "string" && typeof s.value === "string"
      ? { alg: "ed25519" as const, publicKey: s.publicKey, value: s.value }
      : undefined;
  return {
    format: "knox-team-bundle",
    version: b.version,
    name: typeof b.name === "string" ? b.name : "bundle",
    createdAt: typeof b.createdAt === "string" ? b.createdAt : "",
    files,
    ...(signature ? { signature } : {}),
  };
}

/** What a signature covers: format, version, name, createdAt, and the files sorted by path. */
export function canonicalBundleBytes(bundle: TeamBundle): Buffer {
  const files = [...bundle.files].map((f) => ({ path: f.path, content: f.content })).sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
  return Buffer.from(JSON.stringify({ format: bundle.format, version: bundle.version, name: bundle.name, createdAt: bundle.createdAt, files }), "utf8");
}

/** First 16 hex of sha-256 over the SPKI DER: what the CEO compares with the publisher. */
export function bundleKeyId(publicKeyBase64: string): string {
  return createHash("sha256").update(Buffer.from(publicKeyBase64, "base64")).digest("hex").slice(0, 16);
}

export function generateBundleKeyPair(): { privateKeyPem: string; publicKey: string } {
  const { privateKey, publicKey } = generateKeyPairSync("ed25519");
  return {
    privateKeyPem: privateKey.export({ type: "pkcs8", format: "pem" }).toString(),
    publicKey: publicKey.export({ type: "spki", format: "der" }).toString("base64"),
  };
}

export function signTeamBundle(bundle: TeamBundle, privateKeyPem: string | KeyObject): TeamBundle {
  const key = typeof privateKeyPem === "string" ? createPrivateKey(privateKeyPem) : privateKeyPem;
  const publicKey = createPublicKey(key).export({ type: "spki", format: "der" }).toString("base64");
  const { signature: _old, ...rest } = bundle;
  const value = edSign(null, canonicalBundleBytes(rest), key).toString("base64");
  return { ...rest, signature: { alg: "ed25519", publicKey, value } };
}

export type BundleTrust =
  | { status: "unsigned" }
  | { status: "invalid"; keyId?: string; reason: string }
  | { status: "valid"; keyId: string; trusted: boolean };

/** Verify a bundle's signature; `trustedKeyIds` marks publishers the user already trusts. */
export function verifyTeamBundle(bundle: TeamBundle, trustedKeyIds: readonly string[] = []): BundleTrust {
  const s = bundle.signature;
  if (!s) {
    return { status: "unsigned" };
  }
  let keyId: string | undefined;
  try {
    keyId = bundleKeyId(s.publicKey);
    const key = createPublicKey({ key: Buffer.from(s.publicKey, "base64"), format: "der", type: "spki" });
    if (key.asymmetricKeyType !== "ed25519") {
      return { status: "invalid", keyId, reason: `key type ${key.asymmetricKeyType} is not ed25519` };
    }
    const ok = edVerify(null, canonicalBundleBytes(bundle), key, Buffer.from(s.value, "base64"));
    return ok ? { status: "valid", keyId, trusted: trustedKeyIds.includes(keyId) } : { status: "invalid", keyId, reason: "the files do not match the signature" };
  } catch (error) {
    return { status: "invalid", keyId, reason: error instanceof Error ? error.message : String(error) };
  }
}

const ORG_ROLES_PREFIX = ".knoxcoder/org/roles/";

/**
 * Mark a charter file `status: candidate` (ORG-144). A file without a
 * `role` is a legacy custom agent, not a Department charter, and is left alone.
 */
export function markCharterCandidate(text: string): string {
  const m = /^(---\r?\n)([\s\S]*?)(\r?\n---\r?\n?)/.exec(text);
  if (!m || !/^role:\s*\S/m.test(m[2])) {
    return text;
  }
  const meta = /^status:.*$/m.test(m[2]) ? m[2].replace(/^status:.*$/m, "status: candidate") : `${m[2]}\nstatus: candidate`;
  return `${m[1]}${meta}${m[3]}${text.slice(m[0].length)}`;
}

export interface ImportResult {
  written: string[];
  skipped: { path: string; reason: string }[];
  /** Department charters written as `status: candidate` (ORG-144). */
  candidates: string[];
}

export function importTeamBundle(
  bundle: TeamBundle,
  dir: string,
  opts: { overwrite?: boolean; allowHooks?: boolean; dryRun?: boolean } = {},
): ImportResult {
  const root = path.resolve(dir);
  const written: string[] = [];
  const skipped: ImportResult["skipped"] = [];
  const candidates: string[] = [];
  for (const file of bundle.files) {
    // Normalise before every check: `.knoxcoder/agents/../hooks.json` is the
    // hooks file and must hit the allowHooks gate below.
    const rel = path.posix.normalize(file.path.replace(/\\/g, "/"));
    if (!isAllowedBundlePath(rel)) {
      skipped.push({ path: file.path, reason: "path not allowed" });
      continue;
    }
    if (rel === HOOKS_PATH && !opts.allowHooks) {
      skipped.push({ path: rel, reason: "hooks run commands; pass --allow-hooks to import" });
      continue;
    }
    if (file.content.length > MAX_FILE_BYTES) {
      skipped.push({ path: rel, reason: "larger than 256 KB" });
      continue;
    }
    const abs = path.resolve(root, rel);
    if (abs !== root && !abs.startsWith(root + path.sep)) {
      skipped.push({ path: rel, reason: "escapes the target directory" });
      continue;
    }
    if (fs.existsSync(abs) && !opts.overwrite) {
      skipped.push({ path: rel, reason: "exists (use --force to overwrite)" });
      continue;
    }
    const content = rel.startsWith(ORG_ROLES_PREFIX) ? markCharterCandidate(file.content) : file.content;
    if (content !== file.content || (rel.startsWith(ORG_ROLES_PREFIX) && /^status:\s*candidate\s*$/m.test(content))) {
      candidates.push(rel);
    }
    if (!opts.dryRun) {
      fs.mkdirSync(path.dirname(abs), { recursive: true });
      fs.writeFileSync(abs, content);
    }
    written.push(rel);
  }
  return { written, skipped, candidates };
}
