/**
 * Security triggers (ORG-100): when a change needs the Security Officer.
 *
 * Rules, never a model (contract I-1). A change needs sign-off when any of
 * these fire:
 *  - the ticket is L3 (risk rules);
 *  - a changed path matches a security rule (auth, sandbox, command guard,
 *    tool / network policy, permissions, secrets, hooks, CI, dependency
 *    manifests and lockfiles) or one of the org's `riskyPaths`;
 *  - an added line of the patch carries a secret (`containsSecret`), a new
 *    or changed dependency in a manifest, process execution, dynamic code
 *    evaluation, or a raw network call.
 *
 * The patch scan is lexical and only looks at `+` lines, so a removal never
 * triggers. Results are cached by diff hash: the workflow asks on every guard.
 */

import fs from "node:fs";

import { containsSecret, isSensitiveSecretFile } from "../util/redactSecrets";
import { pathMatchesGlob } from "./ownership";
import type { ChangeRequest, Ticket } from "./types";
import { diffHash } from "./worktrees";

/** Path rules: glob → why. Lowercase match (paths are compared lowercased). */
export const SECURITY_PATH_RULES: readonly [string, string][] = [
  ["**/auth/**", "authentication code"],
  ["**/*auth*.*", "authentication code"],
  ["**/*login*.*", "authentication code"],
  ["**/sandbox/**", "sandbox"],
  ["**/*sandbox*.*", "sandbox"],
  ["**/*commandguard*.*", "command guard"],
  ["**/*toolpolicy*.*", "tool policy"],
  ["**/*networkpolicy*.*", "network policy"],
  ["**/*permission*.*", "permission code"],
  ["**/*secret*.*", "secrets handling"],
  ["**/*credential*.*", "credentials handling"],
  ["**/*crypto*.*", "cryptography"],
  ["**/hooks/**", "hooks"],
  ["**/hooks.json", "hooks"],
  [".github/**", "CI configuration"],
  [".gitlab-ci.yml", "CI configuration"],
  ["**/.circleci/**", "CI configuration"],
  ["**/jenkinsfile", "CI configuration"],
  ["package.json", "dependency manifest"],
  ["**/package.json", "dependency manifest"],
  ["**/package-lock.json", "dependency lockfile"],
  ["**/yarn.lock", "dependency lockfile"],
  ["**/pnpm-lock.yaml", "dependency lockfile"],
  ["**/cargo.toml", "dependency manifest"],
  ["**/cargo.lock", "dependency lockfile"],
  ["**/go.mod", "dependency manifest"],
  ["**/go.sum", "dependency lockfile"],
  ["**/requirements*.txt", "dependency manifest"],
  ["**/pyproject.toml", "dependency manifest"],
  ["**/dockerfile", "container image"],
];

const MANIFEST = /(?:^|\/)(?:package\.json|cargo\.toml|go\.mod|requirements[^/]*\.txt|pyproject\.toml)$/i;
/** An added manifest line that names a dependency and a version. */
const DEP_LINE: readonly RegExp[] = [
  /^\s*"(?:@[\w.-]+\/)?[\w.-]+"\s*:\s*"[~^<>=*]?\s*(?:\d|workspace:|npm:|git|https?:|file:|latest)/, // package.json
  /^\s*[\w-]+\s*=\s*(?:"[~^<>=*]?\d|\{\s*(?:version|git|path)\s*=)/, // Cargo.toml / pyproject
  /^\s*(?:require\s+)?[\w.-]+\.[\w.-]+\/[\w./-]+\s+v\d/, // go.mod
  /^\s*[A-Za-z0-9][\w.-]*\s*(?:\[[\w,.-]+\])?\s*(?:==|>=|<=|~=|!=|>|<)\s*\d/, // requirements.txt
];
/** Added code that runs processes, evaluates code, or opens raw sockets. */
const CODE_RULES: readonly [RegExp, string][] = [
  [/\b(?:child_process|execSync|execFileSync|spawnSync|(?<![.\w])(?:execFile|spawn|exec)\s*\(|os\.system\s*\(|subprocess\.|Command::new\s*\(|std::process::)/, "adds process execution"],
  [/\b(?:eval\s*\(|new\s+Function\s*\(|vm\.runIn\w*\s*\()/, "adds dynamic code evaluation"],
  [/\b(?:net\.connect|net\.createConnection|dgram\.createSocket|tls\.connect|TcpStream::connect|socket\.socket\s*\()/, "adds a raw network connection"],
];

export interface SecurityTriggers {
  required: boolean;
  reasons: string[];
}

/** Added lines per file from a unified git patch. */
export function addedLines(patch: string): Map<string, string[]> {
  const out = new Map<string, string[]>();
  let file: string | undefined;
  for (const line of patch.split("\n")) {
    if (line.startsWith("+++ ")) {
      const target = line.slice(4).trim();
      file = target === "/dev/null" ? undefined : target.replace(/^b\//, "");
      continue;
    }
    if (line.startsWith("diff --git ") || line.startsWith("--- ")) {
      continue;
    }
    if (file && line.startsWith("+")) {
      const list = out.get(file) ?? [];
      list.push(line.slice(1));
      out.set(file, list);
    }
  }
  return out;
}

/** What in this patch's added lines asks for a security review. */
export function patchTriggers(patch: string): string[] {
  const reasons = new Set<string>();
  for (const [file, lines] of addedLines(patch)) {
    if (isSensitiveSecretFile(file)) {
      reasons.add(`${file} is a secrets file`);
    }
    const manifest = MANIFEST.test(file);
    let deps = 0;
    for (const l of lines) {
      if (containsSecret(l)) {
        reasons.add(`${file} adds a line that looks like a secret`);
      }
      if (manifest && DEP_LINE.some((re) => re.test(l))) {
        deps++;
      }
      for (const [re, why] of CODE_RULES) {
        if (re.test(l)) {
          reasons.add(`${file} ${why}`);
        }
      }
    }
    if (deps) {
      reasons.add(`${file} adds or changes ${deps} dependenc${deps === 1 ? "y" : "ies"}`);
    }
  }
  return [...reasons].sort();
}

export function pathTriggers(paths: readonly string[], riskyPaths: readonly string[] = []): string[] {
  const reasons = new Set<string>();
  for (const p of paths) {
    const lower = p.toLowerCase();
    for (const [glob, why] of SECURITY_PATH_RULES) {
      if (pathMatchesGlob(lower, glob)) {
        reasons.add(`${p}: ${why}`);
        break;
      }
    }
    for (const glob of riskyPaths) {
      if (pathMatchesGlob(p, glob)) {
        reasons.add(`${p}: risky path ${glob}`);
        break;
      }
    }
  }
  return [...reasons].sort();
}

export function securityTriggers(input: {
  ticket?: Pick<Ticket, "risk" | "type">;
  paths: readonly string[];
  patch?: string;
  riskyPaths?: readonly string[];
}): SecurityTriggers {
  const reasons: string[] = [];
  if (input.ticket?.risk === "L3") {
    reasons.push("ticket is L3");
  }
  reasons.push(...pathTriggers(input.paths, input.riskyPaths));
  if (input.patch) {
    reasons.push(...patchTriggers(input.patch));
  }
  return { required: reasons.length > 0, reasons };
}

const cache = new Map<string, string[]>();
const CACHE_MAX = 256;

/** Patch triggers for a CR's head, read and hash-checked once per head. A missing patch adds nothing. */
export function changeRequestPatchTriggers(cr: Pick<ChangeRequest, "headDiffHash" | "patchPath">): string[] {
  const hit = cache.get(cr.headDiffHash);
  if (hit) {
    return hit;
  }
  let patch: string | undefined;
  try {
    patch = cr.patchPath ? fs.readFileSync(cr.patchPath, "utf8") : undefined;
  } catch {
    patch = undefined;
  }
  if (patch === undefined || diffHash(patch) !== cr.headDiffHash) {
    return []; // not readable yet: path rules still apply; not cached
  }
  const reasons = patchTriggers(patch);
  if (cache.size >= CACHE_MAX) {
    cache.delete(cache.keys().next().value!);
  }
  cache.set(cr.headDiffHash, reasons);
  return reasons;
}

/** Every trigger for a ticket and its current change request. */
export function changeSecurityTriggers(ticket: Pick<Ticket, "risk" | "type">, cr: ChangeRequest | undefined, riskyPaths: readonly string[]): SecurityTriggers {
  const reasons = [
    ...(ticket.risk === "L3" ? ["ticket is L3"] : []),
    ...(cr ? pathTriggers(Object.keys(cr.diffstat), riskyPaths) : []),
    ...(cr ? changeRequestPatchTriggers(cr) : []),
  ];
  return { required: reasons.length > 0, reasons };
}
