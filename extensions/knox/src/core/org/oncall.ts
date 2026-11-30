/**
 * On-call (ORG-111): a red verify on the user's tree opens an Incident, and
 * the SRE puts the tree back to green.
 *
 * Code decides every step; the SRE seat only writes the narrative.
 *
 *  1. Open (or join) the incident. Suspects are the recent landings
 *     (`landings.ts` records, newest `MAX_SUSPECTS`, since the last
 *     mitigated incident, skipping ones already reverted). Severity is a
 *     rule: SEV1 when a suspect is L3 or P0, SEV2 with suspects, SEV3 without.
 *  2. Bisect: probe k = the current tree with suspects k… undone (pure 3-way
 *     revert from the records), written to a throwaway queue tree and
 *     verified. The user's tree is not touched. A user-build trigger is
 *     reproduced first: the department's oracle must be red on the tree as
 *     it is, or there is nothing to bisect.
 *  3. Revert only the culprit's landing, after proving that tree green on a
 *     queue tree: take a workspace checkpoint (so the revert itself can be
 *     undone), check the tree has not moved, write, then re-verify the user's
 *     tree. Checkpoint restore of the land's own checkpoint would also throw
 *     away every later landing and the user's edits since, so the record's
 *     3-way revert is used instead; `revertCheckpointId` is the checkpoint
 *     taken just before the revert.
 *  4. Close the culprit (`→ cancelled`, guarded by this incident) and file a
 *     fix ticket for the team that owns its files: a bug in the same epic
 *     with the original acceptance criteria plus a regression test, assigned
 *     to the original author when that seat still exists.
 *
 * Absent evidence is never a pass: an unverifiable probe stops the bisect
 * (`inconclusive`), and an unverified post-revert tree leaves the incident
 * `open`. Every revert is an incident; nothing here pushes or touches git.
 * A crash between the revert and its rows is settled by `revertRecovery.ts`.
 */

import type { SoulOracle } from "../context/soul/oracleVerdict";
import { pickSeat, seatsWithRole, type Department } from "./department";
import { bisectLandings, listLandingRecords, recordPaths, revertLandings, type LandingRecord, type ProbeResult } from "./landings";
import { clearRevertJournal, hasRevertJournal, writeRevertJournal, type RevertJournal } from "./revertJournal";
import { readPatch } from "./stages/common";
import { withTreeLock } from "./treeLock";
import { CEO_SEAT_ID, ORG_SCHEMA_VERSIONS, PRIORITIES, type Incident, type Memo, type Ticket } from "./types";
import { landingReverted } from "./work";
import { checkTransition, loadWorkflowFacts, transitionTicket } from "./workflow";

export const MAX_SUSPECTS = 8;
const OUTPUT_TAIL = 3_000;

export interface RedTreeReport {
  /** One line: what went red. */
  trigger: string;
  /** `post_land`: the queue's verify after a land. `user_build`: a red build the user saw (TerminalMonitor). */
  source: "post_land" | "user_build";
  output?: string;
  oracle?: SoulOracle;
  /** The ticket whose land preceded the red verify. */
  afterTicket?: string;
}

export type OnCallOutcome =
  | "reverted"
  /** Reverted, but the user's tree did not verify green afterwards. */
  | "revert_unverified"
  /** Red even with every suspect undone: not a landing. */
  | "not_landings"
  /** The department's verify is green on the tree as it is. */
  | "not_reproduced"
  | "inconclusive"
  /** Undoing the culprit alone is not green (later landings depend on it), or not possible. */
  | "revert_refused"
  | "no_suspects"
  | "no_sre";

export interface OnCallResult {
  /** Absent when a user build was not worth an incident (no landing to blame, or not reproduced). */
  incident?: Incident;
  outcome: OnCallOutcome;
  culprit?: string;
  fixTicket?: Ticket;
  probes: number;
  reason?: string;
}

const tail = (s: string | undefined) => (!s ? "" : s.length <= OUTPUT_TAIL ? s : `…${s.slice(-OUTPUT_TAIL)}`);

function step(summary: string, at: number, soulKind?: string): Incident["timeline"][number] {
  return { at, summary: summary.replace(/\s+/g, " ").slice(0, 1_000), ...(soulKind ? { soulKind } : {}) };
}

async function saveIncident(dep: Department, incident: Incident, actor: string, reason: string): Promise<Incident> {
  return dep.store.put("incident", { ...incident, timeline: incident.timeline.slice(-500), updatedAt: Math.max(dep.now(), incident.updatedAt) }, { actor, reason });
}

async function memoCeo(dep: Department, from: string, subject: string, body: string, links: string[]): Promise<void> {
  const memo: Memo = {
    schemaVersion: ORG_SCHEMA_VERSIONS.memo as 1,
    id: await dep.store.nextId("memo"),
    from,
    to: { kind: "seat", seat: CEO_SEAT_ID },
    subject: subject.slice(0, 200),
    body: body.slice(0, 16_000),
    links: [...new Set(links)].slice(0, 20),
    createdAt: dep.now(),
  };
  await dep.store.put("memo", memo, { actor: from, reason: "incident" });
}

/** Landings the incident may blame: newest first in the window, oldest first in the result. */
export async function suspectLandings(dep: Department): Promise<LandingRecord[]> {
  const incidents = (await dep.store.list("incident")).rows;
  const since = Math.max(0, ...incidents.filter((i) => i.state !== "open" && i.revertCheckpointId).map((i) => i.updatedAt));
  const reverted = new Set(incidents.map((i) => (i.revertCheckpointId ? i.culprit : undefined)).filter(Boolean));
  const out: LandingRecord[] = [];
  for (const r of listLandingRecords(dep).filter((r) => r.at > since && !reverted.has(r.ticketId))) {
    const t = await dep.store.get("ticket", r.ticketId).catch(() => undefined);
    if (t && t.state !== "cancelled") {
      out.push(r);
    }
  }
  return out.slice(-MAX_SUSPECTS);
}

async function severityFor(dep: Department, suspects: readonly LandingRecord[]): Promise<Incident["severity"]> {
  if (!suspects.length) {
    return "SEV3";
  }
  for (const r of suspects) {
    const t = await dep.store.get("ticket", r.ticketId).catch(() => undefined);
    if (t && (t.risk === "L3" || t.priority === "P0")) {
      return "SEV1";
    }
  }
  return "SEV2";
}

/** Verify a candidate tree (the user's tree with `files` written over it) on a throwaway queue tree. */
async function probeTree(dep: Department, label: string, files: ReadonlyMap<string, string | undefined>): Promise<{ result: ProbeResult; oracle?: SoulOracle; output: string }> {
  const tree = await dep.lander.queueTree(label);
  try {
    await tree.write(files);
    const v = await dep.verifier.verify(tree.target);
    return { result: !v.oracle ? "unknown" : v.oracle.passed ? "green" : "red", oracle: v.oracle, output: v.output };
  } catch (error) {
    return { result: "unknown", output: error instanceof Error ? error.message : String(error) };
  } finally {
    await tree.dispose().catch(() => undefined);
  }
}

async function readPaths(dep: Department, paths: readonly string[]): Promise<Map<string, string | undefined>> {
  const out = new Map<string, string | undefined>();
  for (const p of paths) {
    out.set(p, await dep.lander.read(p));
  }
  return out;
}

/**
 * A red tree was seen: open or join the incident and run on-call. Takes the
 * tree lock, so no land runs while the SRE bisects and reverts.
 */
export function reportRedTree(dep: Department, report: RedTreeReport): Promise<OnCallResult> {
  return withTreeLock(dep, () => runOnCallLocked(dep, report));
}

/** @internal The merge queue calls this with the tree lock already held. */
export async function runOnCallLocked(dep: Department, report: RedTreeReport): Promise<OnCallResult> {
  const sre = seatsWithRole(dep.chart, "sre")[0];
  const hoe = seatsWithRole(dep.chart, "head-of-engineering")[0];
  const actor = sre?.seat.id ?? hoe?.seat.id ?? CEO_SEAT_ID;
  if (hasRevertJournal(dep)) {
    return { outcome: "inconclusive", probes: 0, reason: "an interrupted revert is not settled yet; continue the department's work first" };
  }
  const suspects = await suspectLandings(dep);
  let probes = 0;
  // A user's red build is only an incident when a department landing may be
  // behind it and the department's own verify reproduces it.
  if (report.source === "user_build") {
    if (!suspects.length) {
      return { outcome: "no_suspects", probes, reason: "no department landing since the last incident" };
    }
    probes++;
    const repro = await probeTree(dep, "oncall-repro", new Map());
    if (repro.result !== "red") {
      return {
        outcome: "not_reproduced",
        probes,
        reason: repro.result === "green" ? "the department's verify command is green on the tree as it is" : "the tree could not be verified",
      };
    }
  }
  const now = dep.now();

  // 1. Open, or join the incident already open.
  const open = (await dep.store.list("incident")).rows.filter((i) => i.state === "open").sort((a, b) => b.createdAt - a.createdAt)[0];
  const first = step(`${report.source === "post_land" ? "Post-land verify" : "User build"} red${report.afterTicket ? ` after ${report.afterTicket}` : ""}: ${report.trigger}`, now, "oracle_fail");
  let incident: Incident = open
    ? { ...open, suspects: [...new Set([...open.suspects, ...suspects.map((s) => s.ticketId)])].slice(-50), timeline: [...open.timeline, first] }
    : {
        schemaVersion: ORG_SCHEMA_VERSIONS.incident as 1,
        id: await dep.store.nextId("incident"),
        trigger: report.trigger.slice(0, 2_000),
        severity: await severityFor(dep, suspects),
        state: "open",
        suspects: suspects.map((s) => s.ticketId),
        timeline: [first],
        createdAt: now,
        updatedAt: now,
      };
  incident = await saveIncident(dep, incident, actor, open ? "red tree again" : "incident opened");
  dep.log(`${incident.id}: ${incident.severity} opened (${suspects.length} suspect landings)`);
  const finish = async (outcome: OnCallOutcome, reason: string, extra: Partial<OnCallResult> = {}, probes = 0): Promise<OnCallResult> => {
    incident = await saveIncident(dep, { ...incident, timeline: [...incident.timeline, step(reason, dep.now())] }, actor, outcome);
    if (outcome !== "reverted") {
      await memoCeo(dep, actor, `${incident.id}: ${outcome.replace(/_/g, " ")}`, `${incident.trigger}\n\n${reason}\n\n${tail(report.output)}`, [incident.id, ...incident.suspects]).catch(() => undefined);
    }
    dep.log(`${incident.id}: ${outcome} (${reason})`);
    return { incident, outcome, probes, reason, ...extra };
  };

  if (!sre) {
    return finish("no_sre", "no SRE seat in this org; the CEO decides what to revert");
  }
  if (!suspects.length) {
    return finish("no_suspects", "no department landing since the last incident; not caused by the department's changes");
  }

  // 2. Bisect on queue trees.
  const paths = recordPaths(suspects);
  const current = await readPaths(dep, paths);
  const probe = async (k: number): Promise<ProbeResult> => {
    const undo = revertLandings(suspects.slice(k), current);
    if (!undo.ok) {
      incident.timeline.push(step(`probe ${k}/${suspects.length}: cannot undo (${undo.reason})`, dep.now()));
      return "unknown";
    }
    const r = await probeTree(dep, `${incident.id}-p${k}`, undo.files);
    incident.timeline.push(step(`probe: first ${k} of ${suspects.length} landings applied → ${r.result}`, dep.now(), r.oracle ? (r.oracle.passed ? "oracle_pass" : "oracle_fail") : undefined));
    return r.result;
  };
  const bisect = await bisectLandings(suspects.length, probe);
  probes += bisect.probes;
  if (bisect.kind === "not_landings") {
    return finish("not_landings", `still red with all ${suspects.length} suspect landings undone; the cause is not a department landing`, {}, probes);
  }
  if (bisect.kind === "inconclusive") {
    return finish("inconclusive", bisect.reason, {}, probes);
  }
  const culprit = suspects[bisect.index];
  incident = { ...incident, culprit: culprit.ticketId, timeline: [...incident.timeline, step(`bisect: ${culprit.ticketId} (${culprit.crId}) turns the tree red`, dep.now())] };
  incident = await saveIncident(dep, incident, actor, "culprit found");

  // 3. Revert only the culprit, proven green first.
  const undo = revertLandings([culprit], current);
  if (!undo.ok) {
    return finish("revert_refused", `cannot undo ${culprit.crId}: ${undo.reason}`, { culprit: culprit.ticketId }, probes);
  }
  probes++;
  const proof = await probeTree(dep, `${incident.id}-revert`, undo.files);
  if (proof.result !== "green") {
    return finish(
      "revert_refused",
      `undoing ${culprit.crId} alone is ${proof.result === "red" ? "still red (a later landing depends on it)" : "not verifiable"}; nothing reverted`,
      { culprit: culprit.ticketId },
      probes,
    );
  }
  const checkpoint = await dep.lander.checkpoint(`Knox Department: ${incident.id} revert ${culprit.crId} (${culprit.ticketId})`, {
    paths: [...undo.files.keys()],
    tags: [`incident:${incident.id}`, `ticket:${culprit.ticketId}`],
  });
  if (checkpoint.problem !== undefined) {
    return finish("revert_refused", `${checkpoint.problem}; not reverting`, { culprit: culprit.ticketId }, probes);
  }
  const checkpointId = checkpoint.id;
  for (const [p, text] of current) {
    if ((await dep.lander.read(p)) !== text) {
      return finish("revert_refused", `${p} changed on the tree during the bisect; run on-call again`, { culprit: culprit.ticketId }, probes);
    }
  }
  // ORG-163: the intent is on disk before the first file changes.
  const { trigger, source, output, afterTicket } = report;
  writeRevertJournal(
    dep,
    { checkpointId, at: dep.now(), ticketId: culprit.ticketId, crId: culprit.crId, cause: { kind: "oncall", incidentId: incident.id, report: { trigger, source, output: output && tail(output), afterTicket }, probes } },
    current,
    undo.files,
  );
  const written = await dep.lander.write(undo.files);
  if (!written.ok) {
    const restored = await dep.lander.restore(checkpointId, [...undo.files].map(([p, after]) => ({ path: p, before: current.get(p), after })));
    clearRevertJournal(dep);
    return finish(
      "revert_refused",
      `could not write the revert (${written.message ?? "error"}); ${restored.ok ? `restored checkpoint ${checkpointId}` : `RESTORE FAILED: ${restored.message ?? ""}`}`,
      { culprit: culprit.ticketId },
      probes,
    );
  }
  const done = await recordRevert(dep, { incident, culprit, paths: [...undo.files.keys()], checkpointId, report, probes, actor });
  clearRevertJournal(dep);
  return done;
}

/** What the rows and the fix ticket need to know about the reverted landing. */
type RevertedLanding = Pick<LandingRecord, "crId" | "ticketId"> & { files: Record<string, unknown> };

interface RevertOnTree {
  incident: Incident;
  culprit: RevertedLanding;
  paths: readonly string[];
  checkpointId: string;
  report: RedTreeReport;
  probes: number;
  actor: string;
}

/**
 * The revert is on the tree: verify it, record it, close the culprit, file the
 * fix. Each row is written once, so this also completes a run that died part
 * way (ORG-163).
 */
async function recordRevert(dep: Department, r: RevertOnTree): Promise<OnCallResult> {
  const { culprit, checkpointId, report, probes, actor } = r;
  let incident = r.incident;
  if (incident.revertCheckpointId !== checkpointId) {
    const after = await dep.verifier.verify(await dep.lander.target());
    const passed = after.oracle?.passed === true;
    incident = {
      ...incident,
      state: passed ? "mitigated" : "open",
      revertCheckpointId: checkpointId,
      timeline: [
        ...incident.timeline,
        step(`reverted ${culprit.crId} (${r.paths.join(", ")}) at checkpoint ${checkpointId}`, dep.now()),
        step(`user tree after the revert: ${after.oracle ? (passed ? "green" : "red") : "not verified"}`, dep.now(), after.oracle ? (passed ? "oracle_pass" : "oracle_fail") : undefined),
      ],
    };
    incident = await saveIncident(dep, incident, actor, passed ? "mitigated" : "reverted, not green");
  }
  const green = incident.state !== "open";
  // ORG-185: what the landing recorded about the code no longer holds.
  await landingReverted(dep, culprit.crId, `reverted by ${incident.id}`);

  // 4. Close the culprit, file the fix.
  const sre = seatsWithRole(dep.chart, "sre")[0];
  const culpritTicket = await dep.store.get("ticket", culprit.ticketId);
  if (sre && culpritTicket) {
    const sreActor = { seat: sre.seat.id, role: sre.charter.role };
    if (checkTransition(await loadWorkflowFacts(dep.store, culpritTicket, dep.env), { to: "cancelled", actor: sreActor }).ok) {
      await transitionTicket(dep.store, dep.env, { ticketId: culprit.ticketId, to: "cancelled", actor: sreActor, reason: `reverted by ${incident.id} at checkpoint ${checkpointId}`, now: dep.now() });
    }
  }
  const title = fixTitle(culprit.ticketId, incident.id);
  let fixTicket = (await dep.store.list("ticket")).rows.find((t) => t.id === incident.fixTicket || t.title === title);
  if (!fixTicket && culpritTicket) {
    fixTicket = await fileFixTicket(dep, incident, culpritTicket, culprit, report, actor);
  }
  if (fixTicket && incident.fixTicket !== fixTicket.id) {
    incident = await saveIncident(
      dep,
      { ...incident, fixTicket: fixTicket.id, timeline: [...incident.timeline, step(`fix ticket ${fixTicket.id} filed (${fixTicket.state}${fixTicket.assignee ? `, ${fixTicket.assignee}` : ""})`, dep.now())] },
      actor,
      "fix ticket filed",
    );
  }

  // The memo is the last row: with it on record, everything is.
  const subject = `${incident.id}: reverted ${culprit.ticketId}`;
  if (!(await dep.store.list("memo")).rows.some((m) => m.subject === subject)) {
    // The narrative (never a gate).
    if (sre) {
      await sreNarrative(dep, sre.seat.id, incident, culprit, report).then(
        async (line) => {
          if (line) {
            incident = await saveIncident(dep, { ...incident, timeline: [...incident.timeline, step(`SRE: ${line}`, dep.now())] }, actor, "sre notes");
          }
        },
        () => undefined,
      );
    }
    await memoCeo(
      dep,
      actor,
      subject,
      [
        `${incident.trigger}`,
        `Culprit: ${culprit.ticketId} (${culprit.crId}), found in ${probes} verify runs.`,
        `Reverted at checkpoint ${checkpointId} (restore it to undo the revert). ${incident.timeline.find((t) => t.summary.startsWith("user tree after the revert"))?.summary ?? ""}.`,
        fixTicket ? `Fix ticket: ${fixTicket.id} (${fixTicket.state}).` : "No fix ticket filed.",
      ].join("\n"),
      [incident.id, culprit.ticketId, ...(fixTicket ? [fixTicket.id] : [])],
    ).catch(() => undefined);
  }
  dep.log(`${incident.id}: reverted ${culprit.ticketId} at ${checkpointId}${fixTicket ? `; fix ${fixTicket.id}` : ""}`);
  return { incident, outcome: green ? "reverted" : "revert_unverified", culprit: culprit.ticketId, fixTicket, probes };
}

/** ORG-163: the revert in this journal is on the tree; write the rows still missing. Tree lock held. */
export async function finishOnCallRevert(dep: Department, journal: RevertJournal): Promise<OnCallResult | undefined> {
  if (journal.cause.kind !== "oncall") {
    return undefined;
  }
  const incident = await dep.store.get("incident", journal.cause.incidentId);
  if (!incident) {
    return undefined;
  }
  const actor = (seatsWithRole(dep.chart, "sre")[0] ?? seatsWithRole(dep.chart, "head-of-engineering")[0])?.seat.id ?? CEO_SEAT_ID;
  const paths = journal.files.map((f) => f.path);
  const record = listLandingRecords(dep).find((r) => r.crId === journal.crId);
  return recordRevert(dep, {
    incident: { ...incident, culprit: journal.ticketId },
    culprit: { crId: journal.crId, ticketId: journal.ticketId, files: record?.files ?? Object.fromEntries(paths.map((p) => [p, true])) },
    paths,
    checkpointId: journal.checkpointId,
    report: journal.cause.report,
    probes: journal.cause.probes,
    actor,
  });
}

const fixTitle = (ticketId: string, incidentId: string) => `Re-land ${ticketId} without the regression (${incidentId})`.slice(0, 200);

async function fileFixTicket(dep: Department, incident: Incident, culprit: Ticket, record: RevertedLanding, report: RedTreeReport, sreSeat: string): Promise<Ticket | undefined> {
  const files = Object.keys(record.files);
  const now = dep.now();
  const priority = PRIORITIES.indexOf(culprit.priority) <= PRIORITIES.indexOf("P1") ? culprit.priority : "P1";
  const draft: Ticket = {
    schemaVersion: ORG_SCHEMA_VERSIONS.ticket as 1,
    id: await dep.store.nextId("ticket"),
    ...(culprit.epicId ? { epicId: culprit.epicId } : {}),
    type: "bug",
    title: fixTitle(culprit.id, incident.id),
    description: [
      `${incident.id} reverted ${culprit.id} (${record.crId}) at checkpoint ${incident.revertCheckpointId}: ${incident.trigger}`,
      "",
      "Red output:",
      tail(report.output) || "(none)",
      "",
      `Original ticket: ${culprit.title}`,
      culprit.description,
    ]
      .join("\n")
      .slice(0, 16_000),
    acceptance: [
      ...culprit.acceptance.slice(0, 9).map((ac, i) => ({ id: `ac-${i + 1}`, text: ac.text, met: false })),
      { id: `ac-${Math.min(culprit.acceptance.length, 9) + 1}`, text: `A new test reproduces the ${incident.id} regression and passes; the verify command is green`, met: false },
    ],
    scope: [...new Set([...culprit.scope, ...files])].slice(0, 100),
    priority,
    risk: culprit.risk,
    estimate: culprit.estimate ?? 3,
    state: "triaged",
    reporter: sreSeat,
    deps: [],
    createdAt: now,
    updatedAt: now,
  };
  const author = (await dep.store.list("changeRequest")).rows.find((c) => c.id === record.crId)?.author ?? culprit.assignee;
  const assignee = await pickSeat(dep, "engineer", { prefer: author ? [author] : [] });
  let ticket = await dep.store.put("ticket", { ...draft, ...(assignee ? { assignee: assignee.seat.id } : {}) }, { actor: sreSeat, reason: `fix for ${incident.id}` });
  // The original team's manager readies it when the guards allow (an L3 fix still needs its own approved design).
  const em = seatsWithRole(dep.chart, "engineering-manager")[0];
  if (em && assignee) {
    const actor = { seat: em.seat.id, role: em.charter.role };
    if (checkTransition(await loadWorkflowFacts(dep.store, ticket, dep.env), { to: "ready", actor }).ok) {
      ticket = await transitionTicket(dep.store, dep.env, { ticketId: ticket.id, to: "ready", actor, reason: `fix for ${incident.id}`, now: dep.now() });
    }
  }
  return ticket;
}

async function sreNarrative(dep: Department, seatId: string, incident: Incident, culprit: RevertedLanding, report: RedTreeReport): Promise<string | undefined> {
  const cr = (await dep.store.list("changeRequest")).rows.find((c) => c.id === culprit.crId);
  const patch = cr ? readPatch(cr) : undefined;
  const session = await dep.runSeat({
    seatId,
    output: "incident",
    task: `Incident ${incident.id}: code bisected the red tree to ${culprit.ticketId} and reverted it. In two or three sentences, state the impact and the most likely mechanism of the regression, from the output and the diff. Do not assign blame to a person or seat.`,
    sections: [
      { title: "Red output", body: tail(report.output) || "(none)" },
      { title: `Diff of ${culprit.crId}`, body: (patch ?? "(patch unavailable)").slice(0, 12_000) },
      { title: "Timeline", body: incident.timeline.map((t) => `- ${t.summary}`).join("\n") },
    ],
    maxSteps: 4,
  });
  return session.ok ? `${session.output.summary}${session.output.rootCause ? ` Root cause: ${session.output.rootCause}` : ""}`.slice(0, 900) : undefined;
}
