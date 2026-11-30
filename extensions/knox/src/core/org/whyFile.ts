/**
 * "Why is this here?" (ORG-194): what the Department's records say about one
 * file. Work records → ticket, reviewers, decision, lessons, incidents, owner.
 * Built from the org store and landing records; no model, and nothing from git.
 */

import type { BoardContext } from "./board";
import { buildFileDossier, loadDossierCache } from "./dossier";
import { listLandingRecords } from "./landings";
import type { OrgMemoryPort } from "./memory";
import type { OrgWhyFile } from "../protocol/org";
import { redactSecrets } from "../util/redactSecrets";

const MAX_LANDINGS = 20;

export async function whyFile(ctx: Pick<BoardContext, "store" | "ownership">, rel: string, options: { memory?: Pick<OrgMemoryPort, "titles" | "recall">; repo?: string } = {}): Promise<OrgWhyFile> {
  const path = rel.replace(/\\/g, "/").replace(/^\.\//, "");
  const cache = await loadDossierCache(ctx);
  const records = listLandingRecords({ store: ctx.store, repo: options.repo })
    .filter((r) => Object.prototype.hasOwnProperty.call(r.files, path))
    .reverse()
    .slice(0, MAX_LANDINGS);
  const landings: OrgWhyFile["landings"] = [];
  for (const r of records) {
    const made = r.work?.memoriesMade ?? [];
    const titles = made.length ? await options.memory?.titles?.(made.map((m) => m.id)).catch(() => undefined) : undefined;
    const ticket = cache.tickets.get(r.ticketId);
    landings.push({
      ticketId: r.ticketId,
      title: redactSecrets(ticket?.title ?? ""),
      epicId: r.work?.epicId ?? ticket?.epicId,
      changeRequestId: r.crId,
      checkpointId: r.checkpointId,
      at: r.at,
      status: r.work?.status ?? "live",
      reason: r.work?.reason,
      author: r.work?.author,
      reviewers: r.work?.reviewers ?? [],
      check: r.work?.oracle?.command,
      recipeId: r.work?.recipe?.id,
      learned: made.flatMap((m) => {
        const title = titles?.get(m.id);
        return title ? [{ kind: m.kind, text: redactSecrets(title), closed: Boolean(m.closed) }] : [];
      }),
    });
  }
  const dossier = ctx.ownership ? await buildFileDossier({ store: ctx.store, ownership: ctx.ownership }, path, cache) : undefined;
  return {
    path,
    owners: dossier?.owners ?? [],
    landings,
    incidents: (dossier?.incidents ?? []).map((i) => ({ id: i.id, severity: i.severity, trigger: redactSecrets(i.trigger) })),
    decisions: (dossier?.adrs ?? []).map((a) => ({ id: a.id, title: redactSecrets(a.title), adrNumber: a.adrNumber })),
  };
}

/** Markdown for the editor. */
export function formatWhyFile(w: OrgWhyFile): string {
  if (!w.landings.length) {
    return `# ${w.path}\n\nThe Department has not changed this file.\n`;
  }
  const line = (l: OrgWhyFile["landings"][number]) => [
    `## ${l.ticketId} ${l.title}`,
    "",
    `${new Date(l.at).toISOString().slice(0, 16).replace("T", " ")} UTC · ${l.changeRequestId}${l.epicId ? ` · ${l.epicId}` : ""} · checkpoint ${l.checkpointId}`,
    ...(l.status === "live" ? [] : [`**${l.status === "reverted" ? "Reverted" : "No longer on the tree"}**${l.reason ? `: ${l.reason}` : ""}`]),
    ...(l.author ? [`By ${l.author}${l.reviewers.length ? `, reviewed by ${l.reviewers.join(", ")}` : ""}${l.check ? `, verified by \`${l.check}\`` : ""}`] : []),
    ...l.learned.map((m) => `- ${m.kind}${m.closed ? " (no longer true)" : ""}: ${m.text}`),
    "",
  ];
  return [
    `# ${w.path}`,
    "",
    ...(w.owners.length ? [`Owners: ${w.owners.join(", ")}`, ""] : []),
    ...w.landings.flatMap(line),
    ...(w.decisions.length ? ["## Decisions", "", ...w.decisions.map((d) => `- ${d.adrNumber ? `ADR-${d.adrNumber} ` : ""}${d.id} ${d.title}`), ""] : []),
    ...(w.incidents.length ? ["## Incidents", "", ...w.incidents.map((i) => `- ${i.id} ${i.severity}: ${i.trigger}`), ""] : []),
  ].join("\n");
}
