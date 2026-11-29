import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { applyCeoAction } from "./board";
import { resetDecisionEffects } from "./decisionEffects";
import { workflowEnvFor } from "./department";
import { buildOrgChart } from "./orgChart";
import { OwnershipMap } from "./ownership";
import { loadBuiltinCharters, parseCharter } from "./roles/charter";
import { charterChangeOutsideText, charterWithRule, registerCharterChange } from "./rituals/retro";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import type { DecisionRequest } from "./types";

const builtin = loadBuiltinCharters();
const engineer = builtin.charters.get("engineer")!;
const engineerText = fs.readFileSync(engineer.source, "utf8");

describe("charter rules (ORG-086)", () => {
  it("adds a rule at the end of the Rules list, or adds the list", () => {
    const next = charterWithRule(engineerText, "Re-read moved files after a bounce.");
    expect(next).toContain("- Re-read moved files after a bounce.");
    const parsed = parseCharter(next, engineer.source, "builtin");
    expect(parsed.ok && charterChangeOutsideText(engineer, parsed.charter)).toBe(undefined);
    expect(charterWithRule("---\nname: x\nrole: scout\n---\nYou scout.", "Be brief.")).toBe("---\nname: x\nrole: scout\n---\nYou scout.\n\nRules:\n- Be brief.\n");
  });

  it("detects any change outside the text", () => {
    const widened = engineerText.replace(/^role: engineer$/m, "role: engineer\nreadonly: true");
    const parsed = parseCharter(widened, engineer.source, "builtin");
    expect(parsed.ok && charterChangeOutsideText(engineer, parsed.charter)).toBe("readonly");
  });
});

describe("charter.change effect (ORG-086)", () => {
  let tmp: string;
  let store: OrgStore;
  beforeEach(async () => {
    tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-retro-"));
    store = await openOrgStore({ workspaceDir: "/ws/retro", globalDir: tmp, now: () => 1 });
    resetDecisionEffects();
  });
  afterEach(async () => {
    resetDecisionEffects();
    await store.close();
    fs.rmSync(tmp, { recursive: true, force: true });
  });

  async function decide(content: string, before = engineerText) {
    const built = buildOrgChart(undefined, builtin, { preset: "standard" });
    if (!built.ok) {
      throw new Error("chart");
    }
    const ownership = OwnershipMap.fromChart(built.chart);
    const ctx = { store, chart: built.chart, ownership, env: workflowEnvFor(built.chart, ownership), now: () => 2 };
    const written: { name: string; text: string }[] = [];
    registerCharterChange({
      load: async (name) => (name === "engineer" ? { charter: engineer, text: engineerText } : undefined),
      write: async (name, text) => {
        written.push({ name, text });
        return `/ws/retro/.knoxcoder/org/roles/${name}.md`;
      },
    });
    const id = (await store.nextId("decision")) as string;
    const d: DecisionRequest = {
      schemaVersion: 1,
      id,
      from: "engineering-manager",
      question: "Add a rule?",
      options: [
        { id: "approve", label: "Add" },
        { id: "decline", label: "No" },
      ],
      blocking: [],
      effect: { kind: "charter.change", ref: "engineer", data: { content, before } },
      state: "open",
      createdAt: 1,
    };
    await store.put("decision", d, { actor: "engineering-manager" });
    return { result: await applyCeoAction(ctx, { action: "answerDecision", id, optionId: "approve" } as never), written };
  }

  it("writes the override for a text-only change", async () => {
    const { result, written } = await decide(charterWithRule(engineerText, "Keep diffs small."));
    expect(result).toMatchObject({ ok: true });
    expect(result.error).toBeUndefined();
    expect(written).toHaveLength(1);
    expect(written[0].text).toContain("- Keep diffs small.");
  });

  it("refuses a proposal that would change anything but the text, or that is stale", async () => {
    const tampered = await decide(engineerText.replace(/^role: engineer$/m, "role: engineer\nreadonly: true"));
    expect(tampered.result.error).toMatch(/would alter readonly/);
    expect(tampered.written).toEqual([]);
    const stale = await decide(charterWithRule(engineerText, "x rule"), "an older text");
    expect(stale.result.error).toMatch(/changed since the retro/);
    expect(stale.written).toEqual([]);
  });
});
