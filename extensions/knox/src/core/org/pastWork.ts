/**
 * What the department already did that looks like a request (ORG-184), for
 * planning: similar finished tickets, incidents on the paths they touched,
 * and nothing a model chose. Lexical only: shared words of four letters or
 * more, counted once each.
 */

import { listLandingRecords } from "./landings";
import type { Department } from "./department";

const MAX_TICKETS = 5;
const MAX_INCIDENTS = 5;
const MIN_SHARED = 2;

function words(text: string): Set<string> {
  return new Set(text.toLowerCase().match(/[\p{L}\p{N}_-]{4,}|[\p{Script=Han}]{2}/gu) ?? []);
}

export async function pastWorkSection(dep: Pick<Department, "store">, request: string): Promise<{ title: string; body: string } | undefined> {
  const asked = words(request);
  if (!asked.size) {
    return undefined;
  }
  const tickets = (await dep.store.list("ticket", { states: ["landed", "accepted", "done", "cancelled"] })).rows;
  const records = new Map(listLandingRecords(dep).map((r) => [r.ticketId, r]));
  const similar = tickets
    .filter((t) => t.state !== "cancelled" || records.has(t.id))
    .map((t) => ({ t, shared: [...words(`${t.title} ${t.scope.join(" ")}`)].filter((w) => asked.has(w)).length }))
    .filter((x) => x.shared >= MIN_SHARED)
    .sort((a, b) => b.shared - a.shared || b.t.updatedAt - a.t.updatedAt)
    .slice(0, MAX_TICKETS);
  if (!similar.length) {
    return undefined;
  }
  const ids = new Set(similar.map((x) => x.t.id));
  const incidents = (await dep.store.list("incident")).rows
    .filter((i) => (i.culprit && ids.has(i.culprit)) || i.suspects.some((s) => ids.has(s)))
    .sort((a, b) => b.createdAt - a.createdAt)
    .slice(0, MAX_INCIDENTS);
  const status = (id: string) => {
    const work = records.get(id)?.work;
    return work && work.status !== "live" ? `, ${work.status === "reverted" ? "reverted" : "no longer on the tree"}` : "";
  };
  return {
    title: "Similar past work",
    body: [
      ...similar.map(({ t }) => `- ${t.id} [${t.state}${status(t.id)}] ${t.title} (scope: ${t.scope.slice(0, 6).join(", ")})`),
      ...(incidents.length ? ["Incidents on it:", ...incidents.map((i) => `- ${i.id} ${i.severity}: ${i.trigger.slice(0, 300)}`)] : []),
    ].join("\n"),
  };
}
