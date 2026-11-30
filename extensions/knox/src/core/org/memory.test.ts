import { describe, expect, it } from "vitest";

import { literalScopeFiles, seatMemoryBlock, seatMemoryScopes, ticketMemoryQuery, type OrgMemoryPort } from "./memory";
import type { Charter } from "./roles/charter";
import type { Seat, Ticket } from "./types";

const seat: Seat = {
  schemaVersion: 1,
  id: "eng-web-1",
  role: "engineer",
  team: "web",
  tier: "mid",
  holder: "agent",
  memoryScope: ["project", "role:engineer", "team:web"],
  status: "idle",
};
const charter = { role: "engineer" } as Charter;
const ticket = {
  id: "KX-4",
  title: "Fix flag parsing",
  description: "The --verbose flag is ignored after --",
  acceptance: [{ id: "ac-1", text: "flags after -- are positional", met: false }],
  scope: ["src/cli/parse.ts", "src/cli/**", "test/cli/parse.test.ts"],
} as Ticket;

describe("seat memory (ORG-080)", () => {
  it("names the ticket, its literal files, team, charter scopes, role, then project", () => {
    expect(literalScopeFiles(ticket.scope)).toEqual(["src/cli/parse.ts", "test/cli/parse.test.ts"]);
    expect(seatMemoryScopes({ seat, charter }, ticket)).toEqual([
      "ticket:KX-4",
      "file:src/cli/parse.ts",
      "file:test/cli/parse.test.ts",
      "team:web",
      "project",
      "role:engineer",
    ]);
    expect(ticketMemoryQuery(ticket)).toContain("flags after -- are positional");
  });

  it("formats hits, and fails open on a broken port", async () => {
    const asked: unknown[] = [];
    const port: OrgMemoryPort = {
      recall: async (input) => {
        asked.push(input);
        return [
          { id: "41", title: "Parser gotcha", text: "argv after --\nis passed through", scopeMatch: true },
          { id: "7", title: "General", text: "prefer small diffs", scopeMatch: false },
        ];
      },
    };
    const block = await seatMemoryBlock(port, { seat, charter }, ticket);
    expect(block).toEqual({
      text: "- [mem:semantic:41] [scoped] Parser gotcha: argv after -- is passed through\n- [mem:semantic:7] General: prefer small diffs",
      ids: ["41", "7"],
    });
    expect(asked).toHaveLength(1);
    expect(await seatMemoryBlock({ recall: async () => Promise.reject(new Error("db locked")) }, { seat, charter }, ticket)).toBeUndefined();
    expect(await seatMemoryBlock(undefined, { seat, charter }, ticket)).toBeUndefined();
    expect(await seatMemoryBlock(port, { seat, charter }, undefined)).toBeUndefined();
  });
});
