import { defineConfig } from "vitest/config";

import base from "./vitest.config";

// Opt-in Department runs: the live bench (ORG-122, Knox OAuth; eval/org/liveBench.eval.ts)
// and the candidate bench (ORG-142/144; eval/org/candidateBench.eval.ts). Pick one by file filter.
export default defineConfig({
  root: base.root,
  resolve: base.resolve,
  test: {
    include: ["eval/org/*.eval.ts"],
    testTimeout: 120 * 60_000,
  },
});
