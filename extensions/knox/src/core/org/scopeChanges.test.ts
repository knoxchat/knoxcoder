import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { workflowEnvFor, type Department, type SeatRunRequest } from "./department";
import { buildOrgChart } from "./orgChart";
import type { SeatOutputName } from "./outputs";
import { OwnershipMap } from "./ownership";
import { loadBuiltinCharters } from "./roles/charter";
import { fileScopeChange, resolveScopeChanges, scopeDecider, type ScopeDepartment } from "./scopeChanges";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import type { Ticket } from "./types";

const T = 1_764_000_000_000;
let tmp: string;
let store: OrgStore;
let base: Omit<ScopeDepartment, "runSeat">;
let asked: SeatRunRequest<SeatOutputName>[];

function ticket(n: number, over: Partial<Ticket> = {}): Ticket {
  return {
    schemaVersion: 1,
    id: `KX-${n}`,
    type: "feature",
    title: `Ticket ${n}`,
    description: "d",
    acceptance: [{ id: "ac-1", text: "works", met: false }],
    scope: ["src/cli/**"],
    priority: "P2",
    risk: "L1",
    estimate: 2,
    state: "in_progress",
    reporter: "product-manager",
    assignee: "engineer-1",
    deps: [],
    createdAt: T + n,
    updatedAt: T + n,
    ...over,
  };
}

/** A deciding seat that answers with `decisions`. */
function deciding(decisions: { id: string; decision: "approve" | "split" | "deny"; note?: string }[] | Error): ScopeDepartment {
  return {
    ...base,
    runSeat: (async (req: SeatRunRequest<SeatOutputName>) => {
      asked.push(req);
      if (decisions instanceof Error) {
        return { ok: false, error: decisions.message };
      }
      return { ok: true, output: { decisions } };
    }) as Department["runSeat"],
  };
}

beforeEach(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-scope-"));
  let clock = T;
  store = await openOrgStore({ workspaceDir: "/ws/scope", globalDir: tmp, now: () => ++clock });
  const built = buildOrgChart(
    {
      version: 1,
      teams: [{ id: "core", name: "Core", lead: "tl-core", owns: ["src/cli/**", "src/server/**"] }],
      riskyPaths: ["src/auth/**"],
      seats: [
        { charter: "head-of-engineering" },
        { charter: "product-manager" },
        { charter: "engineering-manager" },
        { id: "tl-core", charter: "tech-lead", team: "core" },
        { id: "engineer", charter: "engineer", count: 2, team: "core" },
        { charter: "qa" },
        { charter: "release" },
      ],
    } as never,
    loadBuiltinCharters(),
    { preset: "standard" },
  );
  if (!built.ok) {
    throw new Error(JSON.stringify(built.errors));
  }
  const ownership = OwnershipMap.fromChart(built.chart);
  base = { store, chart: built.chart, env: workflowEnvFor(built.chart, ownership), now: () => ++clock, log: () => {} };
  asked = [];
  await store.put("ticket", ticket(1), { actor: "product-manager" });
});

afterEach(async () => {
  await store.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

describe("filing (ORG-065)", () => {
  it("drops paths already in scope and paths already requested", async () => {
    const t = ticket(1);
    expect(await fileScopeChange(base, { ticket: t, from: "engineer-1", paths: ["src/cli/a.ts"], reason: "x" })).toBeUndefined();
    const r = await fileScopeChange(base, { ticket: t, from: "engineer-1", paths: ["src/cli/a.ts", "src/server/flags.ts"], reason: "flag parsing" });
    expect(r).toMatchObject({ id: "SC-1", paths: ["src/server/flags.ts"], state: "open" });
    expect(await fileScopeChange(base, { ticket: t, from: "engineer-1", paths: ["src/server/flags.ts"], reason: "again" })).toBeUndefined();
  });

  it("routes to the owning tech lead, else the EM, never the requester", () => {
    expect(scopeDecider(base, { paths: ["src/server/x.ts"], from: "engineer-1" })).toBe("tl-core");
    expect(scopeDecider(base, { paths: ["docs/x.md"], from: "engineer-1" })).toBe("engineering-manager");
    expect(scopeDecider(base, { paths: ["src/server/x.ts"], from: "tl-core" })).toBe("engineering-manager");
  });
});

describe("resolving (ORG-065)", () => {
  it("approve extends the ticket scope and tells the author", async () => {
    await fileScopeChange(base, { ticket: ticket(1), from: "engineer-1", paths: ["src/server/flags.ts"], reason: "flag parsing" });
    const r = await resolveScopeChanges(deciding([{ id: "SC-1", decision: "approve" }]), "KX-1");
    expect(asked.map((a) => [a.seatId, a.output])).toEqual([["tl-core", "scope_decision"]]);
    expect(r.approved.map((x) => x.id)).toEqual(["SC-1"]);
    expect(r.ticket.scope).toEqual(["src/cli/**", "src/server/flags.ts"]);
    expect((await store.get("ticket", "KX-1"))!.scope).toContain("src/server/flags.ts");
    expect(r.section?.body).toMatch(/SC-1 approved by tl-core: you may now edit src\/server\/flags.ts/);
    expect((await store.get("scopeChange", "SC-1"))).toMatchObject({ state: "approved", decidedBy: "tl-core" });
  });

  it("turns an approval that would make the ticket L3 into a split", async () => {
    await fileScopeChange(base, { ticket: ticket(1), from: "engineer-1", paths: ["src/auth/session.ts"], reason: "need the session" });
    const r = await resolveScopeChanges(deciding([{ id: "SC-1", decision: "approve" }]), "KX-1");
    expect(r.approved).toEqual([]);
    expect(r.split.map((x) => [x.id, x.splitTicketId])).toEqual([["SC-1", "KX-2"]]);
    expect(r.split[0].note).toMatch(/would make KX-1 L3/);
    const split = (await store.get("ticket", "KX-2"))!;
    expect(split).toMatchObject({ scope: ["src/auth/session.ts"], risk: "L3", state: "needs_design", reporter: "engineering-manager" });
    expect(split.assignee).not.toBe("engineer-1");
    expect((await store.get("ticket", "KX-1"))!.scope).toEqual(["src/cli/**"]);
  });

  it("splits instead of approving paths another ticket in flight holds", async () => {
    await store.put("ticket", ticket(9, { scope: ["src/server/**"], assignee: "engineer-2" }), { actor: "product-manager" });
    await fileScopeChange(base, { ticket: ticket(1), from: "engineer-1", paths: ["src/server/flags.ts"], reason: "x" });
    const r = await resolveScopeChanges(deciding([{ id: "SC-1", decision: "approve" }]), "KX-1");
    expect(r.split[0].note).toMatch(/KX-9 is working on overlapping paths/);
    expect((await store.get("ticket", r.split[0].splitTicketId!))!.state).toBe("ready");
  });

  it("fails closed: deny, no answer, a failed session, or no deciding seat all keep the scope", async () => {
    await fileScopeChange(base, { ticket: ticket(1), from: "engineer-1", paths: ["src/server/a.ts"], reason: "a" });
    await fileScopeChange(base, { ticket: ticket(1), from: "engineer-1", paths: ["src/server/b.ts"], reason: "b" });
    const r = await resolveScopeChanges(deciding([{ id: "SC-1", decision: "deny", note: "not this ticket" }]), "KX-1");
    expect(r.denied.map((x) => [x.id, x.note])).toEqual([
      ["SC-1", "not this ticket"],
      ["SC-2", "no decision was given; the scope stays as it is"],
    ]);
    await fileScopeChange(base, { ticket: ticket(1), from: "engineer-1", paths: ["src/server/c.ts"], reason: "c" });
    const failed = await resolveScopeChanges(deciding(new Error("model down")), "KX-1");
    expect(failed.denied.map((x) => x.id)).toEqual(["SC-3"]);
    await fileScopeChange(base, { ticket: ticket(1), from: "engineer-1", paths: ["src/server/d.ts"], reason: "d" });
    const none = await resolveScopeChanges(base, "KX-1");
    expect(none.denied.map((x) => x.id)).toEqual(["SC-4"]);
    expect((await store.get("ticket", "KX-1"))!.scope).toEqual(["src/cli/**"]);
  });

  it("ignores an answer for a request the seat was not asked about", async () => {
    await fileScopeChange(base, { ticket: ticket(1), from: "engineer-1", paths: ["src/server/a.ts"], reason: "a" });
    const r = await resolveScopeChanges(deciding([{ id: "SC-7", decision: "approve" }]), "KX-1");
    expect(r.denied.map((x) => x.id)).toEqual(["SC-1"]);
  });
});
