import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, describe, expect, it } from "vitest";

import { orgReferencedCheckpointIds } from "./checkpointPins";

const temps: string[] = [];
afterEach(() => temps.splice(0).forEach((d) => fs.rmSync(d, { recursive: true, force: true })));

describe("checkpoints the Department references (ORG-181)", () => {
  it("names landing records and open journals of every project and repo, and fails on an unreadable one", () => {
    const global = fs.mkdtempSync(path.join(os.tmpdir(), "org-pins-"));
    temps.push(global);
    expect([...orgReferencedCheckpointIds(global)]).toEqual([]);
    const put = (rel: string, body: string) => {
      const abs = path.join(global, "org", rel);
      fs.mkdirSync(path.dirname(abs), { recursive: true });
      fs.writeFileSync(abs, body);
      return abs;
    };
    put("p1/landings/1-CR-1.json", '{"checkpointId":"cp_a"}');
    const second = put("p1/landings-web/2-CR-4.json", '{"checkpointId":"cp_b"}');
    put("p2/landing-journal.json", '{"checkpointId":"cp_c"}');
    put("p2/revert-journal-web.json", '{"checkpointId":"cp_d"}');
    put("p2/landings/notes.json", "not json");
    put("p2/org.sqlite", "db");
    expect([...orgReferencedCheckpointIds(global)].sort()).toEqual(["cp_a", "cp_b", "cp_c", "cp_d"]);
    fs.rmSync(second);
    expect([...orgReferencedCheckpointIds(global)].sort()).toEqual(["cp_a", "cp_c", "cp_d"]);
    put("p1/landings/3-CR-5.json", "{ torn");
    expect(() => orgReferencedCheckpointIds(global)).toThrow();
  });
});
