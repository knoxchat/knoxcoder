/**
 * Release ritual (ORG-110): group what landed since the last release, write
 * the changelog and notes, propose a version, and ask the CEO to tag.
 *
 *  - Unreleased = tickets that landed (landed / accepted / done) and are in
 *    no release the CEO approved. One proposal waits at a time.
 *  - The bump is a rule over each landed patch (lexical): an exported /
 *    `pub` declaration removed → major; one added, or a feature ticket →
 *    minor; else patch. Below 1.0.0 a breaking change bumps the minor.
 *  - The CHANGELOG entry is built by code from tickets (grouped by type)
 *    and approved ADRs; the Release seat adds a short summary and
 *    highlights. A failed session still proposes the code-built entry.
 *  - The DecisionRequest carries a `release.tag` effect. Only an approve
 *    runs the handler, which prepends the entry to CHANGELOG.md, commits
 *    that one file, and creates a local annotated tag. It never pushes.
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { registerDecisionEffect } from "../decisionEffects";
import { seatsWithRole, type Department } from "../department";
import { readPatch } from "../stages/common";
import { ORG_SCHEMA_VERSIONS, type DecisionRequest, type Rfc, type Ticket } from "../types";

export type SemverBump = "major" | "minor" | "patch";

const LANDED = new Set(["landed", "accepted", "done"]);

/** Exported declarations a patch removes or adds (TS / JS / Rust / Go), by name. */
export function apiChanges(patch: string): { removed: string[]; added: string[] } {
  const decl =
    /^[+-]\s*(?:export\s+(?:default\s+)?(?:declare\s+)?(?:async\s+)?(?:function\*?|const|let|var|class|interface|type|enum|abstract\s+class)\s+([A-Za-z_$][\w$]*)|pub(?:\([^)]*\))?\s+(?:async\s+)?(?:fn|struct|enum|trait|type|const|static|mod)\s+([A-Za-z_]\w*)|func\s+(?:\([^)]*\)\s*)?([A-Z]\w*)\s*\()/;
  const removed = new Set<string>();
  const added = new Set<string>();
  let file = "";
  for (const line of patch.split("\n")) {
    if (line.startsWith("+++ ")) {
      file = line.slice(4).replace(/^b\//, "");
      continue;
    }
    if (line.startsWith("--- ") || line.startsWith("diff --git ")) {
      continue;
    }
    if (/(?:^|\/)(?:test|tests|__tests__)\/|\.(?:test|spec)\.[^/]+$/.test(file)) {
      continue;
    }
    const m = decl.exec(line);
    if (!m) {
      continue;
    }
    const name = m[1] ?? m[2] ?? m[3];
    (line.startsWith("-") ? removed : added).add(name);
  }
  // A declaration that is removed and added again (moved or re-typed) is not removed.
  for (const n of added) {
    removed.delete(n);
  }
  return { removed: [...removed].sort(), added: [...added].sort() };
}

export function proposeBump(items: { ticket: Ticket; patch?: string }[]): { bump: SemverBump; reasons: string[] } {
  const reasons: string[] = [];
  let bump: SemverBump = "patch";
  for (const { ticket, patch } of items) {
    const api = patch ? apiChanges(patch) : { removed: [], added: [] };
    if (api.removed.length) {
      bump = "major";
      reasons.push(`${ticket.id} removes exported ${api.removed.slice(0, 5).join(", ")}`);
    } else if (api.added.length || ticket.type === "feature" || ticket.type === "contract") {
      if (bump === "patch") {
        bump = "minor";
      }
      reasons.push(api.added.length ? `${ticket.id} adds exported ${api.added.slice(0, 5).join(", ")}` : `${ticket.id} is a ${ticket.type}`);
    }
  }
  if (!reasons.length) {
    reasons.push("fixes and chores only");
  }
  return { bump, reasons };
}

export function nextVersion(current: string, bump: SemverBump): string | undefined {
  const m = /^v?(\d+)\.(\d+)\.(\d+)/.exec(current.trim());
  if (!m) {
    return undefined;
  }
  let [major, minor, patch] = [Number(m[1]), Number(m[2]), Number(m[3])];
  const effective: SemverBump = major === 0 && bump === "major" ? "minor" : bump;
  if (effective === "major") {
    major++;
    minor = 0;
    patch = 0;
  } else if (effective === "minor") {
    minor++;
    patch = 0;
  } else {
    patch++;
  }
  return `${major}.${minor}.${patch}`;
}

/** Version from the workspace manifest: package.json, else Cargo.toml `[package]`. */
export function readWorkspaceVersion(dir: string): { version: string; source: string } | undefined {
  try {
    const pkg = JSON.parse(fs.readFileSync(path.join(dir, "package.json"), "utf8")) as { version?: unknown };
    if (typeof pkg.version === "string") {
      return { version: pkg.version, source: "package.json" };
    }
  } catch {
    // not a node project
  }
  try {
    const toml = fs.readFileSync(path.join(dir, "Cargo.toml"), "utf8");
    const pkg = /\[package\]([\s\S]*?)(?:\n\[|$)/.exec(toml)?.[1] ?? "";
    const v = /^\s*version\s*=\s*"([^"]+)"/m.exec(pkg)?.[1];
    if (v) {
      return { version: v, source: "Cargo.toml" };
    }
  } catch {
    // not a cargo project
  }
  return undefined;
}

const GROUPS: [string, (t: Ticket) => boolean][] = [
  ["Features", (t) => t.type === "feature" || t.type === "contract"],
  ["Fixes", (t) => t.type === "bug" || t.type === "incident"],
  ["Docs", (t) => t.type === "docs"],
  ["Other", () => true],
];

const oneLine = (s: string) => s.replace(/\s+/g, " ").trim();

export function changelogEntry(input: { version: string; date: string; tickets: Ticket[]; adrs: Rfc[]; summary?: string; highlights?: string[] }): string {
  const lines = [`## ${input.version} (${input.date})`, ""];
  if (input.summary) {
    lines.push(oneLine(input.summary), "");
  }
  for (const h of input.highlights ?? []) {
    lines.push(`- ${oneLine(h)}`);
  }
  if (input.highlights?.length) {
    lines.push("");
  }
  const left = [...input.tickets].sort((a, b) => a.id.localeCompare(b.id, undefined, { numeric: true }));
  for (const [title, test] of GROUPS) {
    const group = left.filter(test);
    if (!group.length) {
      continue;
    }
    for (const t of group) {
      left.splice(left.indexOf(t), 1);
    }
    lines.push(`### ${title}`, "", ...group.map((t) => `- ${oneLine(t.title)} (${t.id})`), "");
  }
  if (input.adrs.length) {
    lines.push("### Decisions", "", ...input.adrs.map((r) => `- ${r.adrNumber ? `ADR ${r.adrNumber}: ` : ""}${oneLine(r.title)} (${r.id})`), "");
  }
  return `${lines.join("\n").trimEnd()}\n`;
}

const isRelease = (d: DecisionRequest) => d.effect?.kind === "release.tag";

/** Tickets that landed and are in no approved release. */
export async function unreleasedTickets(dep: Pick<Department, "store">): Promise<Ticket[]> {
  const released = new Set<string>();
  for (const d of (await dep.store.list("decision")).rows.filter(isRelease)) {
    if (d.state === "answered" && d.answer?.optionId === "approve") {
      for (const id of (d.effect?.data?.tickets ?? "").split(",")) {
        released.add(id.trim());
      }
    }
  }
  return (await dep.store.list("ticket")).rows
    .filter((t) => LANDED.has(t.state) && !released.has(t.id))
    .sort((a, b) => a.id.localeCompare(b.id, undefined, { numeric: true }));
}

export interface ReleaseResult {
  skipped?: string;
  decision?: DecisionRequest;
  version?: string;
  bump?: SemverBump;
  reasons?: string[];
  changelog?: string;
}

export async function runReleaseRitual(dep: Department, options: { workspaceDir: string; currentVersion?: string; date?: string }): Promise<ReleaseResult> {
  const decisions = (await dep.store.list("decision", { states: ["open"] })).rows;
  if (decisions.some(isRelease)) {
    return { skipped: "a release proposal is already waiting for the CEO" };
  }
  const tickets = await unreleasedTickets(dep);
  if (!tickets.length) {
    return { skipped: "nothing landed since the last release" };
  }
  const current = options.currentVersion ?? readWorkspaceVersion(options.workspaceDir)?.version;
  if (!current) {
    return { skipped: "no version found (package.json or Cargo.toml)" };
  }
  const items: { ticket: Ticket; patch?: string }[] = [];
  for (const ticket of tickets) {
    const cr = (await dep.store.list("changeRequest")).rows.filter((c) => c.ticketId === ticket.id && c.state === "landed").sort((a, b) => b.updatedAt - a.updatedAt)[0];
    items.push({ ticket, patch: cr ? readPatch(cr) : undefined });
  }
  const { bump, reasons } = proposeBump(items);
  const version = nextVersion(current, bump);
  if (!version) {
    return { skipped: `version ${current} is not semver` };
  }
  const epicIds = new Set(tickets.map((t) => t.epicId).filter(Boolean));
  const adrs = (await dep.store.list("rfc")).rows.filter((r) => r.state === "approved" && (tickets.some((t) => t.id === r.ticketId) || (r.epicId && epicIds.has(r.epicId))));
  const date = options.date ?? new Date(dep.now()).toISOString().slice(0, 10);

  const release = seatsWithRole(dep.chart, "release")[0];
  let summary: string | undefined;
  let highlights: string[] = [];
  if (release) {
    const session = await dep
      .runSeat({
        seatId: release.seat.id,
        output: "release_notes",
        sections: [
          { title: `Landed since ${current}`, body: tickets.map((t) => `${t.id} [${t.type}] ${t.title}`).join("\n") },
          { title: `Proposed ${version} (${bump})`, body: reasons.join("\n") },
          ...(adrs.length ? [{ title: "Decisions", body: adrs.map((r) => `${r.id} ${r.title}: ${r.decision ?? ""}`).join("\n") }] : []),
        ],
        task: `Write the release notes for ${version}: a short summary for users and up to 8 highlights. Do not invent changes that are not listed.`,
        maxSteps: 4,
      })
      .catch(() => undefined);
    if (session?.ok) {
      summary = session.output.summary;
      highlights = session.output.highlights;
    }
  }
  const changelog = changelogEntry({ version, date, tickets, adrs, summary, highlights });
  const tag = `v${version}`;
  const from = release?.seat.id ?? seatsWithRole(dep.chart, "head-of-engineering")[0]?.seat.id ?? "head-of-engineering";
  const decision: DecisionRequest = {
    schemaVersion: ORG_SCHEMA_VERSIONS.decision as 1,
    id: await dep.store.nextId("decision"),
    from,
    question: `Release ${tag} (${bump} from ${current}): ${tickets.length} ticket(s). Tag it?`.slice(0, 2_000),
    options: [
      { id: "approve", label: `Tag ${tag}`, consequence: `Adds the entry to CHANGELOG.md, commits that file, and creates the local tag ${tag}. Nothing is pushed.\n\n${changelog}`.slice(0, 2_000) },
      { id: "decline", label: "Not now", consequence: "The tickets stay unreleased; the next epic proposes again." },
    ],
    blocking: [],
    effect: { kind: "release.tag", ref: tag, data: { version, changelog: changelog.slice(0, 16_000), tickets: tickets.map((t) => t.id).join(",").slice(0, 16_000), reasons: reasons.join("\n").slice(0, 4_000) } },
    state: "open",
    createdAt: dep.now(),
  };
  const saved = await dep.store.put("decision", decision, { actor: from, reason: `release ${tag}` });
  return { decision: saved, version, bump, reasons, changelog };
}

/** Prepend an entry under the `# Changelog` heading (added when missing). */
export function changelogWith(existing: string | undefined, entry: string): string {
  const head = "# Changelog";
  const body = (existing ?? "").replace(/^﻿/, "");
  if (!body.trim()) {
    return `${head}\n\n${entry}`;
  }
  const m = /^# [^\n]*\n+/.exec(body);
  return m ? `${m[0]}${entry}\n${body.slice(m[0].length)}` : `${head}\n\n${entry}\n${body}`;
}

export type GitRunner = (args: string[], cwd: string) => Promise<{ ok: boolean; stdout: string; stderr: string }>;

/**
 * The `release.tag` handler: refuse an existing tag or a CHANGELOG.md with
 * uncommitted edits (they would be committed with the release), then write,
 * commit that one file, and tag. Never pushes.
 */
export function registerReleaseTag(options: { workspaceDir: () => Promise<string>; git: GitRunner }): () => void {
  return registerDecisionEffect("release.tag", async (_ctx, effect) => {
    const tag = effect.ref;
    const changelog = effect.data?.changelog;
    if (!/^v\d+\.\d+\.\d+$/.test(tag) || !changelog) {
      return { ok: false, message: "the proposal carries no valid tag or changelog" };
    }
    const dir = await options.workspaceDir();
    if (!dir) {
      return { ok: false, message: "no workspace folder" };
    }
    const exists = await options.git(["rev-parse", "-q", "--verify", `refs/tags/${tag}`], dir);
    if (exists.ok && exists.stdout.trim()) {
      return { ok: false, message: `tag ${tag} already exists` };
    }
    const dirty = await options.git(["status", "--porcelain", "--", "CHANGELOG.md"], dir);
    if (!dirty.ok) {
      return { ok: false, message: `git status failed: ${dirty.stderr.trim()}` };
    }
    if (dirty.stdout.trim()) {
      return { ok: false, message: "CHANGELOG.md has uncommitted edits; commit or discard them, then approve again" };
    }
    const file = path.join(dir, "CHANGELOG.md");
    const before = fs.existsSync(file) ? fs.readFileSync(file, "utf8") : undefined;
    fs.writeFileSync(file, changelogWith(before, changelog));
    const msgFile = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "knox-release-")), "msg.txt");
    try {
      fs.writeFileSync(msgFile, `Release ${tag}\n\n${changelog}`);
      const add = await options.git(["add", "--", "CHANGELOG.md"], dir);
      const commit = add.ok ? await options.git(["commit", "--only", "-F", msgFile, "--", "CHANGELOG.md"], dir) : add;
      if (!commit.ok) {
        // Leave the tree as it was.
        if (before === undefined) {
          fs.rmSync(file, { force: true });
        } else {
          fs.writeFileSync(file, before);
        }
        await options.git(["reset", "-q", "--", "CHANGELOG.md"], dir);
        return { ok: false, message: `commit failed: ${commit.stderr.trim()}` };
      }
      const tagged = await options.git(["tag", "-a", tag, "-F", msgFile], dir);
      if (!tagged.ok) {
        return { ok: false, message: `committed CHANGELOG.md, but tagging failed: ${tagged.stderr.trim()}` };
      }
      return { ok: true, message: `Tagged ${tag} (local, not pushed).` };
    } finally {
      fs.rmSync(path.dirname(msgFile), { recursive: true, force: true });
    }
  });
}
