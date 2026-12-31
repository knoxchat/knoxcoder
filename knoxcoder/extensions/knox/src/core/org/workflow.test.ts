import { describe, expect, it } from "vitest";

import {
  CEO_SEAT_ID,
  TICKET_STATES,
  type ChangeRequest,
  type OrgRole,
  type Review,
  type Rfc,
  type TestReport,
  type Ticket,
  type TicketState,
} from "./types";
import {
  approvalValid,
  applyTransition,
  changeRequestOraclePassed,
  checkTransition,
  successors,
  TRANSITIONS,
  type ActorRole,
  type OrgActor,
  type WorkflowFacts,
} from "./workflow";

const H1 = "a".repeat(64);
const H2 = "b".repeat(64);

const ROLES: Record<string, OrgRole> = {
  "head-of-engineering": "head-of-engineering",
  "product-manager": "product-manager",
  architect: "architect",
  "engineering-manager": "engineering-manager",
  "tech-lead": "tech-lead",
  "tech-lead-2": "tech-lead",
  "engineer-1": "engineer",
  "engineer-2": "engineer",
  qa: "qa",
  security: "security",
  release: "release",
  sre: "sre",
  scout: "scout",
};
const roleOf = (seat: string) => ROLES[seat];
const actor = (seat: string): OrgActor =>
  seat === CEO_SEAT_ID ? { seat, role: CEO_SEAT_ID } : { seat, role: ROLES[seat] };

function ticket(state: TicketState, patch: Partial<Ticket> = {}): Ticket {
  return {
    schemaVersion: 1,
    id: "KX-1",
    type: "feature",
    title: "t",
    description: "",
    acceptance: [{ id: "ac-1", text: "works", met: false }],
    scope: ["src/**"],
    priority: "P2",
    risk: "L1",
    estimate: 2,
    state,
    reporter: "product-manager",
    assignee: "engineer-1",
    deps: [],
    createdAt: 1,
    updatedAt: 1,
    ...patch,
  } as Ticket;
}

function cr(patch: Partial<ChangeRequest> = {}): ChangeRequest {
  return {
    schemaVersion: 1,
    id: "CR-1",
    ticketId: "KX-1",
    author: "engineer-1",
    branch: "knox/kx-1-t",
    worktree: "/wt",
    baseCommit: "abcdef1",
    headDiffHash: H1,
    diffstat: { "src/a.ts": { added: 1, removed: 0 } },
    oracles: [{ kind: "test", passed: true }],
    state: "open",
    createdAt: 1,
    updatedAt: 1,
    ...patch,
  };
}

let seq = 0;
function review(reviewer: string, verdict: Review["verdict"], diffHash = H1): Review {
  seq++;
  return {
    schemaVersion: 1,
    id: `RV-${seq}`,
    changeRequestId: "CR-1",
    diffHash,
    reviewer,
    verdict,
    findings: verdict === "request_changes" ? [{ file: "src/a.ts", severity: "major", message: "m" }] : [],
    createdAt: seq,
  };
}

const LEGACY = "legacy";
function report(passed: boolean, diffHash: string = H1, newTests: string[] = []): TestReport {
  seq++;
  return {
    schemaVersion: 1,
    id: `TR-${seq}`,
    ticketId: "KX-1",
    changeRequestId: "CR-1",
    diffHash: diffHash === LEGACY ? undefined : diffHash,
    seat: "qa",
    runs: [{ command: "npm test", oracle: { kind: "test", passed } }],
    newTests,
    createdAt: seq,
  };
}

function facts(t: Ticket, patch: Partial<WorkflowFacts> = {}): WorkflowFacts {
  return {
    ticket: t,
    reviews: [],
    testReports: [],
    rfcs: [],
    deps: [],
    roleOf,
    ownerSeats: ["tech-lead"],
    securityRequired: false,
    ...patch,
  };
}

/** Facts that satisfy every guard for a ticket in `state`. */
function happyFacts(state: TicketState, ticketPatch: Partial<Ticket> = {}): WorkflowFacts {
  const t = ticket(state, ticketPatch);
  const rfc: Rfc = {
    schemaVersion: 1,
    id: "RFC-1",
    ticketId: "KX-1",
    title: "r",
    author: "tech-lead",
    risk: t.risk,
    problem: "p",
    options: [{ title: "o", summary: "s" }],
    decision: "d",
    state: "approved",
    approvals: [
      { seat: "architect", at: 1 },
      { seat: CEO_SEAT_ID, at: 1 },
    ],
    createdAt: 1,
    updatedAt: 1,
  };
  return facts(t, {
    changeRequest: cr({ state: state === "landing" || state === "landed" ? "landed" : "open" }),
    reviews: [
      review("tech-lead", state === "in_review" ? "request_changes" : "approve"),
      ...(state === "in_review" ? [] : [review("security", "approve")]),
    ],
    testReports: [report(state !== "qa", H1, ["t"])],
    rfcs: [rfc],
    securityRequired: state === "security_review",
  });
}

/** One seat per role, to try every role against every edge. */
const ONE_PER_ROLE: Record<ActorRole, string> = {
  "head-of-engineering": "head-of-engineering",
  "product-manager": "product-manager",
  architect: "architect",
  "engineering-manager": "engineering-manager",
  "tech-lead": "tech-lead",
  engineer: "engineer-1",
  qa: "qa",
  security: "security",
  release: "release",
  sre: "sre",
  writer: "writer",
  librarian: "librarian",
  scout: "scout",
  [CEO_SEAT_ID]: CEO_SEAT_ID,
};

describe("transition table (ORG-023)", () => {
  it("matches the ticket lifecycle", () => {
    const table = Object.fromEntries(TICKET_STATES.map((s) => [s, successors(s).sort()]));
    const wild = ["blocked", "cancelled", "escalated"];
    const plus = (...s: string[]) => [...new Set([...s, ...wild])].sort();
    expect(table).toEqual({
      intake: plus("triaged"),
      triaged: plus("needs_design", "ready"),
      needs_design: plus("design_review"),
      design_review: plus("ready", "needs_design"),
      ready: plus("in_progress"),
      in_progress: plus("in_review"),
      in_review: plus("approved", "changes_requested"),
      changes_requested: plus("in_progress"),
      approved: plus("qa"),
      qa: plus("in_review", "changes_requested", "security_review", "queued"),
      security_review: plus("queued", "changes_requested"),
      queued: plus("landing", "in_progress"),
      landing: ["in_progress", "landed"],
      // ORG-111: a reverted landing is cancelled by the SRE.
      landed: ["accepted", "cancelled"],
      accepted: ["cancelled", "done"],
      done: ["cancelled"],
      blocked: ["cancelled", "escalated", "in_progress", "ready"],
      cancelled: [],
      escalated: ["blocked", "cancelled", "ready"],
    });
  });

  it("cancels a landed ticket only when an incident reverted it (ORG-111)", () => {
    for (const from of ["landed", "accepted", "done"] as TicketState[]) {
      expect(checkTransition(happyFacts(from), { to: "cancelled", actor: actor("sre") }).ok).toBe(false);
      expect(checkTransition({ ...happyFacts(from), revertedBy: ["IN-1"] }, { to: "cancelled", actor: actor("sre") }).ok).toBe(true);
      expect(checkTransition({ ...happyFacts(from), revertedBy: ["IN-1"] }, { to: "cancelled", actor: actor("release") }).ok).toBe(false);
    }
  });

  it("refuses every pair with no edge, for every role", () => {
    for (const from of TICKET_STATES) {
      const allowed = new Set(successors(from));
      for (const to of TICKET_STATES) {
        if (allowed.has(to)) {
          continue;
        }
        for (const seat of Object.values(ONE_PER_ROLE)) {
          const verdict = checkTransition(happyFacts(from), { to, actor: actor(seat), blockedBy: ["KX-9"] });
          expect(verdict.ok, `${from} → ${to} by ${seat}`).toBe(false);
        }
      }
    }
  });

  it("allows each edge for its owners only", () => {
    for (const edge of TRANSITIONS) {
      const froms = edge.from === "*" ? ["ready", "in_review"] : [edge.from];
      for (const from of froms as TicketState[]) {
        for (const [role, seat] of Object.entries(ONE_PER_ROLE)) {
          if (!ROLES[seat] && seat !== CEO_SEAT_ID) {
            continue; // writer / librarian are not staffed in this fixture
          }
          const f = happyFacts(from, { risk: edge.to === "approved" ? "L1" : "L1" });
          const verdict = checkTransition(f, { to: edge.to, actor: actor(seat), blockedBy: ["KX-9"] });
          if (!edge.owners.includes(role as ActorRole)) {
            expect(verdict.ok, `${from} → ${edge.to} by non-owner ${role}`).toBe(false);
          }
        }
      }
    }
  });

  it("walks the happy path with the right seats", () => {
    const path: [TicketState, string][] = [
      ["triaged", "product-manager"],
      ["ready", "engineering-manager"],
      ["in_progress", "engineer-1"],
      ["in_review", "engineer-1"],
      ["approved", "tech-lead"],
      ["qa", "qa"],
      ["queued", "qa"],
      ["landing", "release"],
      ["landed", "release"],
    ];
    let t = ticket("intake");
    const base = cr();
    const f = (): WorkflowFacts =>
      facts(t, {
        changeRequest: t.state === "landing" ? { ...base, state: "landed" } : base,
        reviews: ["intake", "triaged", "ready", "in_progress"].includes(t.state) ? [] : [review("tech-lead", "approve")],
        testReports: [report(true)],
      });
    for (const [to, seat] of [["triaged", "head-of-engineering"] as [TicketState, string], ...path.slice(1)]) {
      const verdict = checkTransition(f(), { to, actor: actor(seat) });
      expect(verdict, `${t.state} → ${to}`).toEqual({ ok: true });
      t = applyTransition(t, { to, actor: actor(seat) }, 2);
    }
    expect(t.state).toBe("landed");
    // Acceptance needs evidence on every criterion.
    expect(checkTransition(f(), { to: "accepted", actor: actor("product-manager") }).ok).toBe(false);
    t = { ...t, acceptance: [{ id: "ac-1", text: "works", met: true, evidence: { kind: "test", name: "x", passed: true } }] };
    expect(checkTransition(f(), { to: "accepted", actor: actor("product-manager") }).ok).toBe(true);
    expect(checkTransition(f(), { to: "accepted", actor: actor(CEO_SEAT_ID) }).ok).toBe(true);
  });
});

describe("separation of duties in guards (I-5)", () => {
  const inReview = ticket("in_review");

  it("never lets the author approve", () => {
    const f = facts(inReview, {
      changeRequest: cr({ author: "engineer-1" }),
      reviews: [review("engineer-1", "approve")],
      ownerSeats: [],
    });
    expect(checkTransition(f, { to: "approved", actor: actor("engineer-1") }).ok).toBe(false);
    expect(approvalValid(f).ok).toBe(false);
  });

  it("binds approval to the current diff hash", () => {
    const f = facts(inReview, { changeRequest: cr({ headDiffHash: H2 }), reviews: [review("tech-lead", "approve", H1)] });
    const verdict = checkTransition(f, { to: "approved", actor: actor("tech-lead") });
    expect(verdict).toEqual({ ok: false, reason: "the approval is for an older diff" });
  });

  it("needs the owning tech lead for owned paths", () => {
    const other = facts(inReview, { changeRequest: cr(), reviews: [review("tech-lead-2", "approve")] });
    expect(checkTransition(other, { to: "approved", actor: actor("tech-lead-2") }).ok).toBe(false);
    const engineer = facts(inReview, { changeRequest: cr(), reviews: [review("engineer-2", "approve")] });
    expect(checkTransition(engineer, { to: "approved", actor: actor("engineer-2") }).ok).toBe(false);
    const unowned = { ...engineer, ownerSeats: [] };
    expect(checkTransition(unowned, { to: "approved", actor: actor("engineer-2") }).ok).toBe(true);
  });

  it("lets a scout approve only at L0", () => {
    const l1 = facts(inReview, { changeRequest: cr(), reviews: [review("scout", "approve")], ownerSeats: [] });
    expect(checkTransition(l1, { to: "approved", actor: actor("scout") }).ok).toBe(false);
    const l0 = { ...l1, ticket: { ...inReview, risk: "L0" as const } };
    expect(checkTransition(l0, { to: "approved", actor: actor("scout") }).ok).toBe(true);
  });

  it("refuses a seat claiming a role it does not hold", () => {
    const f = facts(inReview, { changeRequest: cr(), reviews: [review("tech-lead", "approve")] });
    expect(checkTransition(f, { to: "approved", actor: { seat: "engineer-2", role: "tech-lead" } }).ok).toBe(false);
  });

  it("needs a green oracle and a non-empty diff to enter review", () => {
    const t = ticket("in_progress");
    expect(checkTransition(facts(t), { to: "in_review", actor: actor("engineer-1") }).ok).toBe(false);
    const red = facts(t, { changeRequest: cr({ oracles: [{ kind: "test", passed: false }] }) });
    expect(checkTransition(red, { to: "in_review", actor: actor("engineer-1") })).toEqual({
      ok: false,
      reason: "the oracle on the worktree is red",
    });
    const none = facts(t, { changeRequest: cr({ oracles: [] }) });
    expect(checkTransition(none, { to: "in_review", actor: actor("engineer-1") })).toEqual({
      ok: false,
      reason: "the worktree is not verified",
    });
    const empty = facts(t, { changeRequest: cr({ diffstat: {} }) });
    expect(checkTransition(empty, { to: "in_review", actor: actor("engineer-1") }).ok).toBe(false);
    const other = facts(t, { changeRequest: cr() });
    expect(checkTransition(other, { to: "in_review", actor: actor("engineer-2") }).ok).toBe(false);
  });

  it("ignores test reports from an older head and needs a new test on bugs", () => {
    const base = { changeRequest: cr(), reviews: [review("tech-lead", "approve")] };
    const stale = facts(ticket("qa"), { ...base, testReports: [report(true, H2)] });
    expect(checkTransition(stale, { to: "queued", actor: actor("qa") }).ok).toBe(false);
    const legacy = facts(ticket("qa"), { ...base, testReports: [report(true, LEGACY)] });
    expect(checkTransition(legacy, { to: "queued", actor: actor("qa") }).ok).toBe(false);
    const bug = facts(ticket("qa", { type: "bug" }), { ...base, testReports: [report(true)] });
    expect(checkTransition(bug, { to: "queued", actor: actor("qa") })).toEqual({ ok: false, reason: "a bug fix needs a new test" });
    expect(checkTransition(bug, { to: "changes_requested", actor: actor("qa") }).ok).toBe(true);
  });

  it("routes L3 through design and security", () => {
    const l3 = ticket("triaged", { risk: "L3" });
    expect(checkTransition(facts(l3), { to: "ready", actor: actor("engineering-manager") }).ok).toBe(false);
    const base = { changeRequest: cr(), reviews: [review("tech-lead", "approve")], testReports: [report(true)], securityRequired: true };
    const qa = facts(ticket("qa", { risk: "L3" }), base);
    expect(checkTransition(qa, { to: "queued", actor: actor("qa") }).ok).toBe(false);
    expect(checkTransition(qa, { to: "security_review", actor: actor("qa") }).ok).toBe(true);
    const sec = facts(ticket("security_review", { risk: "L3" }), base);
    expect(checkTransition(sec, { to: "queued", actor: actor("security") }).ok).toBe(false);
    const signed = { ...sec, reviews: [...sec.reviews, review("security", "approve")] };
    expect(checkTransition(signed, { to: "queued", actor: actor("security") }).ok).toBe(true);
  });

  it("keeps a security block on the head from landing (ORG-100)", () => {
    const queued = happyFacts("queued");
    const blocked = { ...queued, securityRequired: true, reviews: [...queued.reviews, review("security", "request_changes")] };
    expect(checkTransition(blocked, { to: "landing", actor: actor("release") }).ok).toBe(false);
    expect(checkTransition({ ...queued, securityRequired: true }, { to: "landing", actor: actor("release") }).ok).toBe(true);
  });

  it("re-checks the approval at the last step", () => {
    const f = facts(ticket("landing"), {
      changeRequest: cr({ state: "landed", headDiffHash: H2 }),
      reviews: [review("tech-lead", "approve", H1)],
      testReports: [report(true, H2)],
    });
    expect(checkTransition(f, { to: "landed", actor: actor("release") }).ok).toBe(false);
  });
});

// ---------------------------------------------------------------------------
// Property: no sequence of actions reaches `landed` without an eligible
// approval on the current head and a passing oracle (ORG-023).

function prng(seed: number) {
  let s = seed >>> 0;
  return () => {
    s = (s + 0x6d2b79f5) >>> 0;
    let t = s;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

describe("property: landed implies approved head + green oracle", () => {
  it("holds over 3000 random action sequences", () => {
    const seats = [...Object.keys(ROLES), CEO_SEAT_ID];
    let landedCount = 0;
    for (let run = 0; run < 3000; run++) {
      const rand = prng(run + 1);
      const pick = <T,>(xs: readonly T[]): T => xs[Math.floor(rand() * xs.length)];
      let t = ticket("intake", { risk: pick(["L0", "L1", "L2"] as const), type: pick(["feature", "bug"] as const) });
      let change: ChangeRequest | undefined;
      const reviews: Review[] = [];
      const reports: TestReport[] = [];
      const owners = rand() < 0.5 ? ["tech-lead"] : [];
      // Biased but unrestricted generator: plausible actions are likelier,
      // every action is still possible, and only the guards decide.
      const hashes: string[] = [H1];
      const freshHash = () => {
        const h = (hashes.length + 1).toString(16).padStart(64, "0");
        hashes.push(h);
        return h;
      };
      const headOrAny = () => (change && rand() < 0.7 ? change.headDiffHash : pick(hashes));
      // The cooperative move for the current state (what a correct pipeline does).
      const cooperate = () => {
        const head = change?.headDiffHash;
        switch (t.state) {
          case "in_progress":
            if (!change || change.author !== "engineer-1" || !changeRequestOraclePassed(change)) {
              change = cr({ author: "engineer-1", headDiffHash: freshHash(), oracles: [{ kind: "test", passed: true }] });
            }
            return;
          case "in_review":
            reviews.push(review(owners.length ? "tech-lead" : "engineer-2", "approve", head));
            return;
          case "qa":
            reports.push(report(true, head, ["t"]));
            return;
          case "landing":
            if (change) {
              change = { ...change, state: "landed" };
            }
            return;
        }
      };
      for (let step = 0; step < 400; step++) {
        const roll = rand();
        if (roll < 0.35) {
          cooperate();
        } else if (roll < 0.39) {
          // Any seat pushes a new head with any oracle.
          change = cr({
            author: rand() < 0.8 ? "engineer-1" : pick(seats.filter((s) => s !== CEO_SEAT_ID)),
            headDiffHash: rand() < 0.7 ? freshHash() : pick(hashes),
            oracles: rand() < 0.2 ? [] : [{ kind: "test", passed: rand() < 0.7 }],
            state: change?.state ?? "open",
          });
        } else if (roll < 0.4) {
          const reviewer = rand() < 0.6 ? pick(["tech-lead", "engineer-2", "scout", "security"]) : pick(seats);
          const verdict = rand() < 0.7 ? "approve" : pick(["request_changes", "comment"] as const);
          reviews.push(review(reviewer, verdict, headOrAny()));
        } else if (roll < 0.48) {
          reports.push(report(rand() < 0.7, rand() < 0.1 ? LEGACY : headOrAny(), rand() < 0.5 ? ["t"] : []));
        } else if (roll < 0.52 && change) {
          // Simulates a buggy or malicious caller marking the CR landed.
          change = { ...change, state: rand() < 0.7 ? "landed" : pick(["open", "approved"] as const) };
        } else {
          // Mostly legal next states and owner seats, so the walk gets deep.
          const next = successors(t.state).filter((s) => rand() < 0.3 || !["cancelled", "escalated", "blocked"].includes(s));
          const forward = next.filter((s) => TICKET_STATES.indexOf(s) > TICKET_STATES.indexOf(t.state) && s !== "blocked" && s !== "cancelled" && s !== "escalated");
          const to = forward.length && rand() < 0.6 ? pick(forward) : next.length && rand() < 0.85 ? pick(next) : pick(TICKET_STATES);
          const edge = TRANSITIONS.find((e) => e.to === to && (e.from === t.state || e.from === "*"));
          const ownerSeats = edge ? seats.filter((s) => edge.owners.includes(actor(s).role)) : [];
          const who = ownerSeats.length && rand() < 0.85 ? pick(ownerSeats) : pick(seats);
          const f = facts(t, { changeRequest: change, reviews, testReports: reports, ownerSeats: owners });
          const req = { to, actor: actor(who), blockedBy: rand() < 0.5 ? ["KX-2"] : undefined };
          if (checkTransition(f, req).ok) {
            t = applyTransition(t, req, step);
            if (t.state === "landed") {
              landedCount++;
              expect(changeRequestOraclePassed(change)).toBe(true);
              const valid = approvalValid(f);
              expect(valid.ok).toBe(true);
              const head = change!.headDiffHash;
              const approver = reviews.find(
                (r) =>
                  r.verdict === "approve" &&
                  r.diffHash === head &&
                  r.reviewer !== change!.author &&
                  r.reviewer !== t.assignee,
              );
              expect(approver).toBeDefined();
            }
          }
        }
      }
    }
    // The walk is not vacuous: many runs do land legitimately.
    expect(landedCount).toBeGreaterThan(50);
  });
});
