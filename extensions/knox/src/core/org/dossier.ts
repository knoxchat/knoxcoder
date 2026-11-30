/**
 * File dossiers (ORG-082): what the department knows about a file, for any
 * seat whose ticket touches it.
 *
 *   owners · last 5 landings · past incidents · known gotchas · linked ADRs
 *
 * Assembled lexically from the org record and the Brain, never by a model:
 *  - owners: the ownership map (declared globs, then learned landings);
 *  - landings: landed change requests whose diff touched the file;
 *  - incidents: incidents whose culprit or suspects touched the file, or
 *    whose trigger names it;
 *  - gotchas: memories tagged `file:<path>` (ORG-080 scope, strong);
 *  - ADRs: approved RFCs whose interfaces or text name the file or its
 *    directory.
 * An empty dossier (owner only, nothing on record) is not injected.
 */

import type { Department } from "./department";
import { literalScopeFiles, memoryToken } from "./memory";
import { pathMatchesGlob } from "./ownership";
import type { ChangeRequest, Incident, Rfc, Ticket } from "./types";

export interface FileDossier {
  path: string;
  owners: string[];
  landings: { ticketId: string; title: string; changeRequestId: string; at: number }[];
  incidents: { id: string; severity: Incident["severity"]; state: Incident["state"]; trigger: string }[];
  gotchas: { id: string; text: string }[];
  adrs: { id: string; title: string; adrNumber?: number }[];
}

export type DossierDepartment = Pick<Department, "store" | "ownership"> & Partial<Pick<Department, "memory">>;

const MAX_LANDINGS = 5;
const MAX_FILES = 5;

function dirOf(p: string): string {
  const i = p.lastIndexOf("/");
  return i > 0 ? p.slice(0, i) : "";
}

function rfcNames(rfc: Rfc, file: string): boolean {
  const hay = [...(rfc.interfaces ?? []), rfc.title, rfc.problem, rfc.decision ?? "", rfc.consequences ?? ""].join("\n");
  const dir = dirOf(file);
  return hay.includes(file) || (dir.includes("/") && new RegExp(`(^|[\\s\`'"(])${dir.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}/`).test(hay));
}

/** Everything on record about one file. */
export async function buildFileDossier(dep: DossierDepartment, file: string, cache?: DossierCache): Promise<FileDossier> {
  const c = cache ?? (await loadDossierCache(dep));
  const owner = dep.ownership.ownerOf(file);
  const owners = [owner.team ? `team ${owner.team}` : undefined, owner.seat ? `seat ${owner.seat} (${owner.source})` : undefined].filter(
    (x): x is string => Boolean(x),
  );
  const touched = c.landed.filter((cr) => Object.prototype.hasOwnProperty.call(cr.diffstat, file));
  const landings = touched
    .map((cr) => ({ ticketId: cr.ticketId, title: c.tickets.get(cr.ticketId)?.title ?? "", changeRequestId: cr.id, at: cr.updatedAt }))
    .sort((a, b) => b.at - a.at || b.changeRequestId.localeCompare(a.changeRequestId, undefined, { numeric: true }))
    .slice(0, MAX_LANDINGS);
  const touchedTickets = new Set(touched.map((cr) => cr.ticketId));
  const incidents = c.incidents
    .filter((i) => (i.culprit && touchedTickets.has(i.culprit)) || i.suspects.some((s) => touchedTickets.has(s)) || i.trigger.includes(file))
    .sort((a, b) => b.createdAt - a.createdAt)
    .slice(0, 5)
    .map((i) => ({ id: i.id, severity: i.severity, state: i.state, trigger: i.trigger.slice(0, 300) }));
  const adrs = c.rfcs.filter((r) => r.state === "approved" && rfcNames(r, file)).map((r) => ({ id: r.id, title: r.title, adrNumber: r.adrNumber }));
  let gotchas: FileDossier["gotchas"] = [];
  if (dep.memory) {
    const hits = await dep.memory.recall({ query: file, scopes: [`file:${file}`], limit: 3 }).catch(() => []);
    gotchas = hits.filter((h) => h.scopeMatch).map((h) => ({ id: h.id, text: h.text.replace(/\s+/g, " ").slice(0, 400) }));
  }
  return { path: file, owners, landings, incidents, gotchas, adrs };
}

export interface DossierCache {
  landed: ChangeRequest[];
  tickets: Map<string, Ticket>;
  incidents: Incident[];
  rfcs: Rfc[];
}

export async function loadDossierCache(dep: Pick<Department, "store">): Promise<DossierCache> {
  const [crs, tickets, incidents, rfcs] = await Promise.all([
    dep.store.list("changeRequest", { states: ["landed"] }),
    dep.store.list("ticket"),
    dep.store.list("incident"),
    dep.store.list("rfc"),
  ]);
  return {
    landed: crs.rows,
    tickets: new Map(tickets.rows.map((t) => [t.id, t])),
    incidents: incidents.rows,
    rfcs: rfcs.rows,
  };
}

export function isEmptyDossier(d: FileDossier): boolean {
  return !d.landings.length && !d.incidents.length && !d.gotchas.length && !d.adrs.length;
}

export function formatDossier(d: FileDossier): string {
  const lines: string[] = [];
  if (d.owners.length) {
    lines.push(`Owners: ${d.owners.join(", ")}`);
  }
  if (d.landings.length) {
    lines.push("Last landings:", ...d.landings.map((l) => `- ${l.ticketId} ${l.title} (${l.changeRequestId})`));
  }
  if (d.incidents.length) {
    lines.push("Past incidents:", ...d.incidents.map((i) => `- ${i.id} ${i.severity} ${i.state}: ${i.trigger}`));
  }
  if (d.gotchas.length) {
    lines.push("Known gotchas:", ...d.gotchas.map((g) => `- ${memoryToken(g.id)} ${g.text}`));
  }
  if (d.adrs.length) {
    lines.push("Design records:", ...d.adrs.map((a) => `- ${a.adrNumber ? `ADR-${a.adrNumber} ` : ""}${a.id} ${a.title}`));
  }
  return lines.join("\n");
}

/**
 * Files a ticket touches: its literal scope paths, then files of earlier
 * landings that match its scope globs (most recently landed first).
 */
export function ticketFiles(ticket: Pick<Ticket, "scope">, cache: DossierCache): string[] {
  const out = new Set(literalScopeFiles(ticket.scope));
  const globs = ticket.scope.filter((g) => /[*?]/.test(g));
  if (globs.length) {
    const landed = [...cache.landed].sort((a, b) => b.updatedAt - a.updatedAt);
    for (const cr of landed) {
      for (const f of Object.keys(cr.diffstat)) {
        if (globs.some((g) => pathMatchesGlob(f, g))) {
          out.add(f);
        }
      }
      if (out.size >= MAX_FILES * 2) {
        break;
      }
    }
  }
  return [...out].slice(0, MAX_FILES * 2);
}

export interface DossierSection {
  title: string;
  body: string;
  /** Ids of the memories it shows (ORG-184). */
  memories: string[];
}

/** Dossier sections for a seat session on `ticket` (non-empty dossiers only, at most 5). */
export async function dossierSections(dep: DossierDepartment, ticket: Pick<Ticket, "scope">): Promise<DossierSection[]> {
  try {
    const cache = await loadDossierCache(dep);
    const out: DossierSection[] = [];
    for (const file of ticketFiles(ticket, cache)) {
      if (out.length >= MAX_FILES) {
        break;
      }
      const d = await buildFileDossier(dep, file, cache);
      if (!isEmptyDossier(d)) {
        out.push({ title: `Dossier: ${file}`, body: formatDossier(d), memories: d.gotchas.map((g) => g.id) });
      }
    }
    return out;
  } catch {
    return [];
  }
}
