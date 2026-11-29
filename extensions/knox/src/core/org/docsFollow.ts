/**
 * Docs follow code (ORG-114): after a ticket lands, code decides whether the
 * docs need work and, if so, files a `docs` ticket for the Tech Writer.
 *
 * Triggers are lexical rules over the landed patch and the docs on disk; no
 * model is asked whether docs are stale:
 *
 *  - `api`: an exported / `pub` / Go-exported declaration added or removed
 *    (`apiChanges`, the release ritual's rule; tests ignored);
 *  - `setting`: a dotted setting key defined or removed in a `package.json`
 *    (`"knoxchat.foo.bar": {`);
 *  - `command`: a contributed command id, a `registerCommand("…")`, or a CLI
 *    `.option("--flag")` added or removed;
 *  - `stale_link`: a Markdown link or a backticked path in `docs/**` or a
 *    root `*.md` points at a file this change deleted or renamed;
 *  - `stale_name`: such a doc names (in backticks) an exported symbol this
 *    change removed.
 *
 * The first three are skipped when the change already edited a doc file (the
 * author followed the code). Stale references are always checked, and only
 * ones this change broke are reported, so old broken links are not blamed on
 * it. A docs ticket never triggers another; one follow-up per landed ticket.
 *
 * The ticket goes to the backlog (`ready`, assigned to the Writer, outside
 * the epic) so docs never hold an epic open; the board shows it.
 */

import fs from "node:fs";
import path from "node:path";

import { seatsWithRole, type Department } from "./department";
import { classifyWrite } from "./policy";
import { apiChanges } from "./rituals/release";
import { readPatch } from "./stages/common";
import { ORG_SCHEMA_VERSIONS, type Ticket } from "./types";
import { checkTransition, currentChangeRequest, loadWorkflowFacts, transitionTicket } from "./workflow";

export type DocsTriggerKind = "api" | "setting" | "command" | "stale_link" | "stale_name";

export interface DocsTrigger {
  kind: DocsTriggerKind;
  /** The name, id, or path the rule saw. */
  subject: string;
  change: "added" | "removed" | "changed" | "stale";
  /** Doc files that refer to it (stale triggers). */
  docs?: string[];
}

export interface DocsFollowResult {
  triggers: DocsTrigger[];
  ticket?: Ticket;
  skipped?: string;
}

const MAX_DOC_FILES = 400;
const MAX_DOC_BYTES = 1024 * 1024;
const SKIP_DIRS = new Set(["node_modules", ".git", ".knoxcoder", "dist", "out", "build", "target", "vendor"]);

/** Files a patch deletes or renames away (`b/` side gone). */
export function removedPaths(patch: string): string[] {
  const out = new Set<string>();
  let current: string | undefined;
  for (const line of patch.split("\n")) {
    const header = /^diff --git a\/(.+?) b\/(.+)$/.exec(line);
    if (header) {
      current = header[1];
      if (header[1] !== header[2]) {
        out.add(header[1]); // renamed
      }
      continue;
    }
    if (current && (/^deleted file mode/.test(line) || line === "+++ /dev/null")) {
      out.add(current);
    }
    const rename = /^rename from (.+)$/.exec(line);
    if (rename) {
      out.add(rename[1]);
    }
  }
  return [...out].sort();
}

/** Per-file added / removed lines of a unified diff. */
function changedLines(patch: string): { file: string; sign: "+" | "-"; text: string }[] {
  const out: { file: string; sign: "+" | "-"; text: string }[] = [];
  let file = "";
  for (const line of patch.split("\n")) {
    const header = /^diff --git a\/(.+?) b\/(.+)$/.exec(line);
    if (header) {
      file = header[2];
      continue;
    }
    if (line.startsWith("+++ ") || line.startsWith("--- ")) {
      continue;
    }
    if (line.startsWith("+") || line.startsWith("-")) {
      out.push({ file, sign: line[0] as "+" | "-", text: line.slice(1) });
    }
  }
  return out;
}

const isTestFile = (f: string) => /(?:^|\/)(?:test|tests|__tests__)\/|\.(?:test|spec)\.[^/]+$/.test(f);

/** The patch without -/+ line pairs whose text is identical within a file (whole-file rewrites). */
function withoutUnchangedPairs(patch: string): string {
  const lines = patch.split("\n");
  const drop = new Set<number>();
  let start = 0;
  const flush = (end: number) => {
    const minus = new Map<string, number[]>();
    for (let i = start; i < end; i++) {
      if (lines[i].startsWith("-") && !lines[i].startsWith("--- ")) {
        minus.set(lines[i].slice(1), [...(minus.get(lines[i].slice(1)) ?? []), i]);
      }
    }
    for (let i = start; i < end; i++) {
      if (lines[i].startsWith("+") && !lines[i].startsWith("+++ ")) {
        const hit = minus.get(lines[i].slice(1));
        if (hit?.length) {
          drop.add(hit.shift()!);
          drop.add(i);
        }
      }
    }
  };
  lines.forEach((l, i) => {
    if (l.startsWith("diff --git ")) {
      flush(i);
      start = i;
    }
  });
  flush(lines.length);
  return lines.filter((_, i) => !drop.has(i)).join("\n");
}

/** Rules that read only the patch. */
export function patchDocsTriggers(rawPatch: string): DocsTrigger[] {
  const patch = withoutUnchangedPairs(rawPatch);
  const triggers: DocsTrigger[] = [];
  const api = apiChanges(patch);
  // A name declared on both sides was re-declared (signature or body changed).
  const redeclared = new Set(apiChanges(patch.split("\n").filter((l) => !l.startsWith("+") || l.startsWith("+++ ")).join("\n")).removed);
  for (const name of api.added) {
    triggers.push({ kind: "api", subject: name, change: redeclared.has(name) ? "changed" : "added" });
  }
  for (const name of api.removed) {
    triggers.push({ kind: "api", subject: name, change: "removed" });
  }
  const seen = new Map<string, { kind: DocsTriggerKind; signs: Set<string> }>();
  const note = (kind: DocsTriggerKind, subject: string, sign: string) => {
    const key = `${kind}:${subject}`;
    const hit = seen.get(key) ?? { kind, signs: new Set<string>() };
    hit.signs.add(sign);
    seen.set(key, hit);
  };
  for (const { file, sign, text } of changedLines(patch)) {
    if (isTestFile(file)) {
      continue;
    }
    if (/(?:^|\/)package\.json$/.test(file)) {
      const setting = /^\s*"([a-zA-Z][\w-]*(?:\.[\w-]+)+)"\s*:\s*\{/.exec(text);
      if (setting) {
        note("setting", setting[1], sign);
      }
      const command = /"command"\s*:\s*"([\w.-]+)"/.exec(text);
      if (command) {
        note("command", command[1], sign);
      }
      continue;
    }
    const registered = /registerCommand\(\s*['"`]([\w.-]+)['"`]/.exec(text);
    if (registered) {
      note("command", registered[1], sign);
    }
    const flag = /\.option\(\s*['"`](--[\w-]+)/.exec(text);
    if (flag) {
      note("command", flag[1], sign);
    }
  }
  for (const [key, v] of seen) {
    // Moved or re-formatted (on both sides): not a docs change.
    if (v.signs.size === 2) {
      continue;
    }
    triggers.push({ kind: v.kind, subject: key.slice(v.kind.length + 1), change: v.signs.has("+") ? "added" : "removed" });
  }
  return triggers;
}

/** `docs/**` and root `*.md` (no CHANGELOG), workspace-relative, bounded. */
export function listDocFiles(workspaceDir: string): string[] {
  const out: string[] = [];
  const walk = (rel: string) => {
    if (out.length >= MAX_DOC_FILES) {
      return;
    }
    let entries: fs.Dirent[];
    try {
      entries = fs.readdirSync(path.join(workspaceDir, rel), { withFileTypes: true });
    } catch {
      return;
    }
    for (const e of entries.sort((a, b) => a.name.localeCompare(b.name))) {
      const child = rel ? `${rel}/${e.name}` : e.name;
      if (e.isDirectory()) {
        if (!SKIP_DIRS.has(e.name)) {
          walk(child);
        }
      } else if (e.isFile() && /\.(?:md|mdx|rst)$/i.test(e.name) && out.length < MAX_DOC_FILES) {
        out.push(child);
      }
    }
  };
  walk("docs");
  try {
    for (const e of fs.readdirSync(workspaceDir, { withFileTypes: true })) {
      if (e.isFile() && /\.mdx?$/i.test(e.name) && !/^changelog/i.test(e.name)) {
        out.push(e.name);
      }
    }
  } catch {
    // no workspace
  }
  return [...new Set(out)].sort();
}

/** References in one doc to removed paths or removed names. */
export function staleReferences(doc: string, text: string, removed: { paths: readonly string[]; names: readonly string[] }): DocsTrigger[] {
  const out: DocsTrigger[] = [];
  const paths = new Set(removed.paths);
  const dir = path.posix.dirname(doc);
  const hit = (p: string) => paths.has(p);
  for (const m of text.matchAll(/\]\(\s*<?([^)\s>#?]+)/g)) {
    const target = m[1];
    if (/^[a-z][a-z0-9+.-]*:/i.test(target) || target.startsWith("/")) {
      continue;
    }
    const rel = path.posix.normalize(path.posix.join(dir === "." ? "" : dir, decodeURI(target)));
    if (hit(rel)) {
      out.push({ kind: "stale_link", subject: rel, change: "stale", docs: [doc] });
    }
  }
  for (const m of text.matchAll(/`([^`\n]{2,200})`/g)) {
    const code = m[1].trim().replace(/^\.\//, "");
    if (code.includes("/") && hit(code)) {
      out.push({ kind: "stale_link", subject: code, change: "stale", docs: [doc] });
    }
    const name = /^([A-Za-z_$][\w$]*)(?:\(\))?$/.exec(code)?.[1];
    if (name && removed.names.includes(name)) {
      out.push({ kind: "stale_name", subject: name, change: "stale", docs: [doc] });
    }
  }
  return out;
}

function mergeTriggers(triggers: DocsTrigger[]): DocsTrigger[] {
  const byKey = new Map<string, DocsTrigger>();
  for (const t of triggers) {
    const key = `${t.kind}:${t.subject}:${t.change}`;
    const prev = byKey.get(key);
    byKey.set(key, prev ? { ...prev, docs: [...new Set([...(prev.docs ?? []), ...(t.docs ?? [])])].sort() } : t);
  }
  return [...byKey.values()];
}

/** Every trigger for a landed patch, reading docs under `workspaceDir` when given. */
export function docsTriggersFor(patch: string, workspaceDir?: string): DocsTrigger[] {
  const files = [...new Set(changedLines(patch).map((l) => l.file))];
  const docsEdited = files.some((f) => classifyWrite(f) === "docs" && !/^changelog/i.test(path.posix.basename(f)));
  const triggers = docsEdited ? [] : patchDocsTriggers(patch);
  const removed = { paths: removedPaths(patch), names: apiChanges(patch).removed };
  if (workspaceDir && (removed.paths.length || removed.names.length)) {
    for (const doc of listDocFiles(workspaceDir)) {
      let text: string;
      try {
        const abs = path.join(workspaceDir, doc);
        if (fs.statSync(abs).size > MAX_DOC_BYTES) {
          continue;
        }
        text = fs.readFileSync(abs, "utf8");
      } catch {
        continue;
      }
      triggers.push(...staleReferences(doc, text, removed));
    }
  }
  return mergeTriggers(triggers);
}

function acceptanceFor(t: DocsTrigger): string {
  switch (t.kind) {
    case "api":
      return t.change === "added"
        ? `The docs describe the new exported \`${t.subject}\``
        : t.change === "changed"
          ? `The docs match the current \`${t.subject}\``
          : `No doc still documents the removed \`${t.subject}\``;
    case "setting":
      return t.change === "added" ? `The setting \`${t.subject}\` is documented (purpose, default)` : `No doc still lists the removed setting \`${t.subject}\``;
    case "command":
      return t.change === "added" ? `The command \`${t.subject}\` is documented` : `No doc still mentions the removed command \`${t.subject}\``;
    case "stale_link":
      return `No link in ${t.docs?.join(", ")} points at the removed \`${t.subject}\``;
    case "stale_name":
      return `${t.docs?.join(", ")} no longer refers to the removed \`${t.subject}\``;
  }
}

const MARKER = (id: string) => `Docs follow-up for ${id}.`;

/** Run the rules for a landed ticket and file the Writer's ticket. Never throws for a missing seat or patch. */
export async function fileDocsFollowUp(dep: Department, ticketId: string): Promise<DocsFollowResult> {
  const source = await dep.store.get("ticket", ticketId);
  if (!source) {
    return { triggers: [], skipped: `no ticket ${ticketId}` };
  }
  if (source.type === "docs") {
    return { triggers: [], skipped: "a docs ticket does not trigger another" };
  }
  const writer = seatsWithRole(dep.chart, "writer")[0];
  if (!writer) {
    return { triggers: [], skipped: "no Writer seat" };
  }
  const cr = await currentChangeRequest(dep.store, ticketId);
  const patch = cr?.state === "landed" ? readPatch(cr) : undefined;
  if (!patch) {
    return { triggers: [], skipped: "no landed patch" };
  }
  const triggers = docsTriggersFor(patch, dep.workspaceDir);
  if (!triggers.length) {
    return { triggers };
  }
  const existing = (await dep.store.list("ticket")).rows.find((t) => t.type === "docs" && t.description.startsWith(MARKER(ticketId)));
  if (existing) {
    return { triggers, ticket: existing, skipped: `${existing.id} already follows ${ticketId}` };
  }
  const docs = [...new Set(triggers.flatMap((t) => t.docs ?? []))];
  const scope = [...new Set([...docs, "docs/**", "README.md"])].slice(0, 100);
  const now = dep.now();
  const draft: Ticket = {
    schemaVersion: ORG_SCHEMA_VERSIONS.ticket as 1,
    id: await dep.store.nextId("ticket"),
    // Backlog, not the epic: docs never hold an epic open.
    type: "docs",
    title: `Docs: follow ${source.id} (${[...new Set(triggers.map((t) => t.kind.replace("_", " ")))].join(", ")})`.slice(0, 200),
    description: [
      MARKER(source.id),
      "",
      `${source.id}: ${source.title}${source.epicId ? ` (${source.epicId})` : ""}`,
      "",
      "What the rules saw:",
      ...triggers.map((t) => `- ${t.kind} ${t.change}: ${t.subject}${t.docs?.length ? ` (in ${t.docs.join(", ")})` : ""}`),
    ]
      .join("\n")
      .slice(0, 16_000),
    acceptance: triggers.slice(0, 50).map((t, i) => ({ id: `ac-${i + 1}`, text: acceptanceFor(t).slice(0, 500), met: false })),
    scope,
    priority: "P3",
    risk: "L1",
    estimate: triggers.length > 6 ? 2 : 1,
    state: "triaged",
    reporter: writer.seat.id,
    assignee: writer.seat.id,
    deps: [],
    createdAt: now,
    updatedAt: now,
  };
  let ticket = await dep.store.put("ticket", draft, { actor: writer.seat.id, reason: `docs follow ${source.id}` });
  const em = seatsWithRole(dep.chart, "engineering-manager")[0];
  if (em) {
    const actor = { seat: em.seat.id, role: em.charter.role };
    if (checkTransition(await loadWorkflowFacts(dep.store, ticket, dep.env), { to: "ready", actor }).ok) {
      ticket = await transitionTicket(dep.store, dep.env, { ticketId: ticket.id, to: "ready", actor, reason: `docs follow ${source.id}`, now: dep.now() });
    }
  }
  dep.log(`${ticket.id}: docs follow-up for ${source.id} (${triggers.length} trigger(s))`);
  return { triggers, ticket };
}
