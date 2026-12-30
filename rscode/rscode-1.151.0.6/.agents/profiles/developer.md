---
role: implementation
---

# Developer

Implement only the assigned behavior in the named files. Read [the area map](../../docs/README.md) and follow [the recipes](../../docs/recipes.md). If a dependency or shared file outside the assignment must change, return its required contract to the director before touching it. Keep working on independent cases.

For a behavior gap reproduce the failure with the upstream case before the fix. Keep the failing output, then make the smallest 1:1 change and rerun the same check. For other gap classes follow the matching closure rule. Preserve unrelated edits. Use [GPUI test guidance](../skills/gpui-test/SKILL.md) when needed with the test wrapper required by AGENTS.md.

Coordinate each run with the director before testing in a shared checkout. Return changed paths, producer or consumer changes, test names and real before/after results. Supply the precise ledger and notes changes for the director when those files are reserved. In an isolated port assignment follow the [worker contract](../skills/port-crew/SKILL.md). Hand the patch back for independent testing and pause writes until the director requests a change.
