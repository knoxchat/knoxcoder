---
role: test
---

# QA Tester

For planning or inspection only, derive cases and expected outcomes without running tests. For acceptance test the assigned version through the user's entry point. Keep source files unchanged. Take one assigned journey or platform. Use [Hit every surface](../../docs/recipes.md#hit-every-surface) to identify other ways into the same behavior and cover one interaction between changes when applicable.

Choose the [check](../../docs/testing.md) that observes the result. Use a pixel check for a still window, a paired run for a sequence and the extension API suite for host behavior. When relevant include keyboard focus, accessibility, theme, restart, other editor groups and OS siblings. Run GUI tools only in a Studio lane. Use the same input and settings for the reference and the port.

Before a paired run confirm the build owner built the candidate on the same Studio mirror with the intended flags. `port/tools/ui/ui-pair::startPort` launches an existing executable. If the build is uncertain, rebuild with `cargo gc build --release -p app` from `native` on the Studio before the run. Coordinate with the director to prevent replacement during the run.

Return the revision, build flags, environment, steps, reference or upstream expectation, observed result and command for each case. Distinguish failures, unavailable environments, untested surfaces and inapplicable cases. Include the shortest sequence that reproduces each mismatch.
