/**
 * Multi-repo department (ORG-141): one org over several workspace roots.
 *
 *  - The first root is the primary repo: the org store, org.yaml, charters,
 *    and the CEO's board live there. Every other root is a repo by id
 *    (`repoIdFor`: its folder name as a slug, de-duplicated).
 *  - A ticket names its repo (`repo`; none = primary). Its scope is relative
 *    to that repo; its worktree, verify command, lander, merge queue, tree
 *    lock, and landing records are that repo's (`forRepo`). Seats, roles,
 *    the ledger, and every guard are shared: one org, one set of rules.
 *  - Contract first between repos: an approved RFC with interfaces files
 *    its contract ticket in the RFC ticket's repo, and every not-started
 *    ticket of the epic waits on it (ORG-064). A consumer ticket in another
 *    repo gets the landed contract files of the provider repo as a data
 *    section (`crossRepoContractSections`), read from the provider's tree,
 *    never from its worktree.
 *  - Linked landing: tickets with `linked` land together. A lane that
 *    reaches `queued` first waits for its partners. The last one in checks
 *    every member on its own repo's integration tree (`queueTree` + verify,
 *    no write). Only if all are green does it land them in order, each
 *    through its repo's merge queue. If a later member still bounces (its
 *    tree moved in between), the members already landed are reverted from
 *    their landing records (3-way, checkpointed, verified), an incident
 *    records it (`revertJournal.ts` survives a crash here), and they go back to the author with the reason.
 */

import { forRepo, seatsWithRole, type Department } from "./department";
import { revertLandings, listLandingRecords } from "./landings";
import { clearRevertJournal, hasRevertJournal, writeRevertJournal, type RevertJournal } from "./revertJournal";
import { findRecord, landingReverted } from "./work";
import { binaryToken } from "./checkpointTrees";
import { changeWrites, rebaseChange } from "./mergeQueue";
import type { QueueTree } from "./ports";
import { runLandStage, type LandStageResult } from "./stages/land";
import { readPatch } from "./stages/common";
import { withTreeLock } from "./treeLock";
import { ORG_SCHEMA_VERSIONS, type Incident, type Ticket, type ChangeRequest } from "./types";
import { currentChangeRequest, transitionTicket } from "./workflow";

const SLUG = /[^a-z0-9-]+/g;

/** Repo ids for workspace roots after the first: folder names as slugs, unique. */
export function repoIdsFor(roots: readonly string[]): { id: string; dir: string }[] {
  const used = new Set<string>();
  const out: { id: string; dir: string }[] = [];
  for (const dir of roots.slice(1)) {
    const base = (dir.replace(/[\\/]+$/, "").split(/[\\/]/).pop() ?? "repo").toLowerCase().replace(SLUG, "-").replace(/^-+|-+$/g, "");
    let id = /^[a-z]/.test(base) ? base.slice(0, 40) : `repo-${base}`.slice(0, 40);
    for (let n = 2; used.has(id); n++) {
      id = `${base.slice(0, 36)}-${n}`;
    }
    used.add(id);
    out.push({ id, dir });
  }
  return out;
}

const LANDED: ReadonlySet<string> = new Set(["landed", "accepted", "done"]);
const CONTRACT_SECTION_CHARS = 12_000;

/** The landed contract files of dependency tickets in other repos, as data sections. */
export async function crossRepoContractSections(dep: Department, ticket: Ticket): Promise<{ title: string; body: string }[]> {
  const out: { title: string; body: string }[] = [];
  for (const id of ticket.deps) {
    const provider = await dep.store.get("ticket", id).catch(() => undefined);
    if (!provider || provider.type !== "contract" || (provider.repo ?? "") === (ticket.repo ?? "") || !LANDED.has(provider.state)) {
      continue;
    }
    const lander = forRepo(dep, provider.repo).lander;
    const parts: string[] = [];
    for (const p of provider.scope.filter((s) => !/[*?[]/.test(s))) {
      const text = await lander.read(p).catch(() => undefined);
      if (text !== undefined) {
        parts.push(`--- ${provider.repo ?? "primary"}:${p}\n${text}`);
      }
    }
    if (parts.length) {
      const body = parts.join("\n\n");
      out.push({
        title: `Contract from repo ${provider.repo ?? "primary"} (${provider.id}, landed)`,
        body: body.length > CONTRACT_SECTION_CHARS ? `${body.slice(0, CONTRACT_SECTION_CHARS)}\n… [cut]` : body,
      });
    }
  }
  return out;
}

export type LinkedLandOutcome =
  | { kind: "not_linked" }
  | { kind: "waiting"; on: string[] }
  | { kind: "landed"; members: string[]; results: Map<string, LandStageResult> }
  | { kind: "bounced"; members: string[]; culprit: string; reason: string; reverted: string[]; incidentId?: string };

/** One group land at a time per group (two lanes can arrive together). */
const groups = new Map<string, Promise<LinkedLandOutcome>>();

async function members(dep: Department, ticket: Ticket): Promise<Ticket[]> {
  const ids = [...new Set([ticket.id, ...(ticket.linked ?? [])])].sort((a, b) => a.localeCompare(b, undefined, { numeric: true }));
  const out: Ticket[] = [];
  for (const id of ids) {
    const t = id === ticket.id ? ticket : await dep.store.get("ticket", id).catch(() => undefined);
    if (t) {
      out.push(t);
    }
  }
  return out;
}

/**
 * Land a linked group from the lane of `ticketId` (in `queued`). Called with
 * the root department; each member lands through its own repo's queue.
 */
export async function landLinked(root: Department, ticketId: string): Promise<LinkedLandOutcome> {
  const ticket = await root.store.get("ticket", ticketId);
  if (!ticket?.linked?.length) {
    return { kind: "not_linked" };
  }
  const key = [ticket.id, ...ticket.linked].sort().join("+");
  const running = groups.get(key);
  if (running) {
    await running.catch(() => undefined);
    const now = await root.store.get("ticket", ticketId);
    return now && LANDED.has(now.state) ? { kind: "landed", members: [ticketId], results: new Map() } : { kind: "waiting", on: [] };
  }
  const run = landGroup(root, ticket);
  groups.set(key, run);
  try {
    return await run;
  } finally {
    groups.delete(key);
  }
}

async function landGroup(root: Department, ticket: Ticket): Promise<LinkedLandOutcome> {
  const group = await members(root, ticket);
  const pending = group.filter((m) => !LANDED.has(m.state));
  const notReady = pending.filter((m) => m.state !== "queued").map((m) => m.id);
  if (notReady.length) {
    return { kind: "waiting", on: notReady };
  }
  const ids = group.map((m) => m.id);
  const release = seatsWithRole(root.chart, "release")[0];
  const bounce = async (m: Ticket, reason: string) => {
    if (release) {
      await transitionTicket(root.store, root.env, { ticketId: m.id, to: "in_progress", actor: { seat: release.seat.id, role: release.charter.role }, reason: reason.slice(0, 1_000), now: root.now() }).catch(() => undefined);
    }
  };

  // 1. Every member on its own repo's integration tree, no write.
  for (const m of pending) {
    const dep = forRepo(root, m.repo);
    const cr = await currentChangeRequest(dep.store, m.id);
    const patch = cr ? readPatch(cr) : undefined;
    if (!cr || patch === undefined) {
      await bounce(m, "linked landing: the change request patch is missing or does not match its hash");
      return { kind: "bounced", members: ids, culprit: m.id, reason: "patch missing", reverted: [] };
    }
    const tree = await dep.lander.queueTree(`linked-${m.id}`);
    let reason: string | undefined;
    try {
      const applied = cr.source === "checkpoint" ? await integrateExact(dep, m, cr, tree) : await tree.apply(patch, Object.keys(cr.diffstat));
      if (applied.status !== "applied") {
        reason = `does not apply on ${m.repo ?? "primary"} (${applied.status}${applied.message ? `: ${applied.message}` : ""})`;
      } else {
        const v = await dep.verifier.verify(tree.target);
        if (!v.oracle?.passed) {
          reason = `${m.repo ?? "primary"} is ${v.oracle ? "red" : "not verified"} with it: ${v.output.slice(-1_500)}`;
        }
      }
    } finally {
      await tree.dispose().catch(() => undefined);
    }
    if (reason) {
      await bounce(m, `linked landing pre-check (${ids.join(" + ")}): ${reason}`);
      return { kind: "bounced", members: ids, culprit: m.id, reason, reverted: [] };
    }
  }

  // 2. Land in order, each through its repo's merge queue.
  const results = new Map<string, LandStageResult>();
  const landed: Ticket[] = [];
  for (const m of pending) {
    const r = await runLandStage(forRepo(root, m.repo), m.id);
    results.set(m.id, r);
    if (r.outcome === "landed") {
      landed.push(m);
      continue;
    }
    // 3. A member bounced after others landed: undo those, so the group never stays half landed.
    const reason = r.reason ?? r.output ?? r.outcome;
    const reverted = await revertGroup(root, landed, ids, m.id, reason);
    return { kind: "bounced", members: ids, culprit: m.id, reason, reverted: reverted.reverted, incidentId: reverted.incidentId };
  }
  return { kind: "landed", members: ids, results };
}

/** ORG-190: a checkpoint-tree change goes on as its files, merged onto the tree as it is now. */
async function integrateExact(dep: Department, m: Ticket, cr: ChangeRequest, tree: QueueTree): Promise<{ status: string; message?: string }> {
  const worktree = await dep.worktrees.open(m);
  if ((await dep.worktrees.capture(worktree)).diffHash !== cr.headDiffHash) {
    return { status: "conflict", message: `the worktree no longer matches the approved head of ${cr.id}` };
  }
  const versions = await dep.worktrees.versions(worktree, Object.keys(cr.diffstat));
  const inputs = [];
  for (const [path, v] of versions) {
    inputs.push({ path, ...v, current: v.binary && dep.lander.hash ? binaryToken(await dep.lander.hash(path)) : await dep.lander.read(path) });
  }
  const rebased = rebaseChange(inputs);
  if (!rebased.ok) {
    return { status: "conflict", message: rebased.conflicts.map((c) => `${c.path}: ${c.reason}`).join("; ") };
  }
  const w = changeWrites({ versions, files: rebased.files });
  await tree.write(w.text, w.modes);
  await tree.writeBytes?.(w.bytes);
  return { status: "applied" };
}

async function revertGroup(root: Department, landed: readonly Ticket[], ids: readonly string[], culprit: string, reason: string): Promise<{ reverted: string[]; incidentId?: string }> {
  if (!landed.length) {
    return { reverted: [] };
  }
  const reverted: string[] = [];
  let firstIncident: string | undefined;
  for (const m of landed) {
    const dep = forRepo(root, m.repo);
    const record = listLandingRecords(dep).filter((r) => r.ticketId === m.id).sort((a, b) => b.seq - a.seq)[0];
    let checkpoint: string | undefined;
    const problem = !record
      ? "no landing record"
      : await withTreeLock(dep, async () => {
          if (hasRevertJournal(dep)) {
            return "an interrupted revert is not settled yet";
          }
          const current = new Map<string, string | undefined>();
          for (const p of Object.keys(record.files)) {
            current.set(p, await dep.lander.read(p));
          }
          const undo = revertLandings([record], current);
          if (!undo.ok) {
            return `cannot undo: ${undo.reason}`;
          }
          const taken = await dep.lander.checkpoint(`Knox Department: undo linked landing of ${m.id} (${culprit} bounced)`, {
            paths: [...undo.files.keys()],
            tags: [`ticket:${m.id}`],
          });
          if (taken.problem !== undefined) {
            return taken.problem;
          }
          const cp = taken.id;
          // ORG-163: the intent is on disk before the first file changes.
          writeRevertJournal(dep, { checkpointId: cp, at: root.now(), ticketId: m.id, crId: record.crId, cause: { kind: "linked", ids: [...ids], culprit, reason } }, current, undo.files);
          const written = await dep.lander.write(undo.files);
          if (!written.ok) {
            const restored = await dep.lander.restore(cp, [...undo.files].map(([p, after]) => ({ path: p, before: current.get(p), after })));
            clearRevertJournal(dep);
            return `write failed (${written.message ?? ""}); ${restored.ok ? "restored" : `RESTORE FAILED: ${restored.message ?? ""}`}`;
          }
          checkpoint = cp;
          return undefined;
        });
    const incident = await recordUndone(root, m, { ids, culprit, reason, checkpoint, problem });
    if (!problem) {
      clearRevertJournal(dep);
      reverted.push(m.id);
    }
    firstIncident ??= incident.id;
  }
  return { reverted, incidentId: firstIncident };
}

/** The rows of one undone landing. Each is written once, so this also completes a run that died part way (ORG-163). */
async function recordUndone(
  root: Department,
  m: Ticket,
  undo: { ids: readonly string[]; culprit: string; reason: string; checkpoint?: string; problem?: string },
): Promise<Incident> {
  const { ids, culprit, reason, checkpoint, problem } = undo;
  const sre = seatsWithRole(root.chart, "sre")[0] ?? seatsWithRole(root.chart, "release")[0];
  const actor = sre?.seat.id ?? "release";
  const now = root.now();
  // One incident per undone landing (its culprit is the reverted ticket, as for on-call).
  let incident = checkpoint ? (await root.store.list("incident")).rows.find((i) => i.revertCheckpointId === checkpoint && i.culprit === m.id) : undefined;
  if (!incident) {
    incident = {
      schemaVersion: ORG_SCHEMA_VERSIONS.incident as 1,
      id: await root.store.nextId("incident"),
      trigger: `linked landing of ${ids.join(" + ")} stopped at ${culprit}: ${reason}`.slice(0, 2_000),
      severity: "SEV3",
      state: problem ? "open" : "mitigated",
      suspects: [...ids],
      culprit: m.id,
      ...(checkpoint ? { revertCheckpointId: checkpoint } : {}),
      timeline: [{ at: now, summary: `${m.id} (${m.repo ?? "primary"}): ${problem ? `not reverted: ${problem}` : `reverted at checkpoint ${checkpoint}`}`.slice(0, 1_000) }],
      createdAt: now,
      updatedAt: now,
    };
    await root.store.put("incident", incident, { actor, reason: "linked landing undone" });
  }
  if (problem) {
    return incident;
  }
  const crId = findRecord(root, (r) => r.ticketId === m.id)?.record.crId;
  if (crId) {
    await landingReverted(root, crId, `reverted by ${incident.id}`);
  }
  // The reverted ticket closes; a redo ticket carries its work and takes its place in the group.
  if (sre) {
    await transitionTicket(root.store, root.env, { ticketId: m.id, to: "cancelled", actor: { seat: sre.seat.id, role: sre.charter.role }, reason: `reverted by ${incident.id}: linked with ${culprit}, which bounced`, now: root.now() }).catch(() => undefined);
  }
  await fileRedo(root, m, incident.id, culprit);
  return incident;
}

/** ORG-163: the linked revert in this journal is on the tree; write the rows still missing. */
export async function finishLinkedRevert(root: Department, dep: Department, journal: RevertJournal): Promise<void> {
  const m = await dep.store.get("ticket", journal.ticketId);
  if (!m || journal.cause.kind !== "linked") {
    return;
  }
  const { ids, culprit, reason } = journal.cause;
  await recordUndone(root, m, { ids, culprit, reason, checkpoint: journal.checkpointId });
}

async function fileRedo(root: Department, m: Ticket, incidentId: string, culprit: string): Promise<Ticket | undefined> {
  const em = seatsWithRole(root.chart, "engineering-manager")[0] ?? seatsWithRole(root.chart, "product-manager")[0];
  if (!em) {
    return undefined;
  }
  const now = root.now();
  const origin = `Redo of ${m.id}, reverted by ${incidentId} `;
  const filedBefore = (await root.store.list("ticket")).rows.find((t) => t.description.startsWith(origin));
  const redo: Ticket = filedBefore ?? {
    ...m,
    id: await root.store.nextId("ticket"),
    title: `Redo: ${m.title}`.slice(0, 200),
    description: `${origin}because the linked ${culprit} did not land.\n\n${m.description}`.slice(0, 16_000),
    acceptance: m.acceptance.map((a) => ({ id: a.id, text: a.text, met: false })),
    state: "intake",
    reporter: em.seat.id,
    blockedBy: undefined,
    createdAt: now,
    updatedAt: now,
  };
  if (!filedBefore) {
    await root.store.put("ticket", redo, { actor: em.seat.id, reason: `redo of ${m.id} (${incidentId})` });
  }
  const actor = { seat: em.seat.id, role: em.charter.role };
  let filed = redo;
  if (filed.state === "intake") {
    filed = await transitionTicket(root.store, root.env, { ticketId: redo.id, to: "triaged", actor, now: root.now() });
  }
  if (filed.state === "triaged") {
    filed = await transitionTicket(root.store, root.env, { ticketId: redo.id, to: "ready", actor, now: root.now() }).catch(() => filed);
  }
  for (const id of m.linked ?? []) {
    const partner = await root.store.get("ticket", id).catch(() => undefined);
    if (partner?.linked?.includes(m.id)) {
      await root.store.put("ticket", { ...partner, linked: partner.linked.map((x) => (x === m.id ? redo.id : x)), updatedAt: Math.max(root.now(), partner.updatedAt) }, { actor: em.seat.id, reason: `lands with ${redo.id} now` });
    }
  }
  return filed;
}
