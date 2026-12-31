import { afterEach, describe, expect, it } from "vitest";

import {
  resetSkillsReloadFingerprintForTests,
  skillsReloadFingerprint,
} from "../core/startup";

describe("skillsReloadFingerprint", () => {
  afterEach(() => resetSkillsReloadFingerprintForTests());

  it("is stable under workspace dir order", () => {
    expect(
      skillsReloadFingerprint(["/b", "/a"], { paths: ["skills"] }),
    ).toBe(skillsReloadFingerprint(["/a", "/b"], { paths: ["skills"] }));
  });

  it("changes when skill paths or pins change", () => {
    const base = skillsReloadFingerprint(["/ws"], {
      paths: ["skills"],
      pins: { rust: "1" },
    });
    expect(
      skillsReloadFingerprint(["/ws"], { paths: ["other"], pins: { rust: "1" } }),
    ).not.toBe(base);
    expect(
      skillsReloadFingerprint(["/ws"], { paths: ["skills"], pins: { rust: "2" } }),
    ).not.toBe(base);
  });
});
