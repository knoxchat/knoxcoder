# Plan by Behavior

1. Bound the request. Find matching units with a targeted search such as `rg -n '^\| workbench/contrib/scm ' port/ledger/units`. For a milestone start with its “done when” checks in [the ledger](../../port/ledger.md). Follow only relevant decisions into [the notes](../../port/notes.md). For tooling or documentation use the affected paths and existing checks directly.
2. Plan straightforward local fixes yourself unless the owner requested the team. Assign the [architect](../profiles/architect.md) to trace uncertain dependencies or changes crossing components. For complex journeys or multiple platforms ask [QA](../profiles/tester.md) to derive acceptance cases in parallel. For trust, permissions, executable inputs, private data, distribution or memory safety involve [security](../profiles/security.md) before design choices are fixed. Planning assignments are read-only.
3. Turn the results into the director's table. Each row needs a named failing condition, an owner and a check. Put shared contracts before consumers. Assign a single writer per shared file in each checkout, including ledger area files, generated outputs and manifests. For separate branches distinguish incidental overlap in generated files from a dependency on another fix. Split large milestones into groups that can be integrated and checked independently. Start with the smallest group that proves the end-to-end path.
4. Identify required environments and checks before editing. For hot paths pick the [gate](../../docs/performance.md) and measurement conditions. For a plan alone return the table, open questions and first unblocked action. Leave proposed results unmeasured.

## Example for SCM Input

Recheck the unit before assigning work. In upstream `src/vs/workbench/contrib/scm/browser/scmInput.ts`, compare `SCMInputWidgetEditorOptions._getEditorLanguageConfiguration` and `SCMInputWidget.getContentHeight` with `app/src/workbench/input_box_view.rs::input_text` and `app/src/workbench/scm_view.rs::input_content_height`. Give the shared layout and scrolling code to one developer in one assignment. One independent tester checks both behaviors on the final patch.

| Assignment | Dependency | Evidence to collect |
|---|---|---|
| Developer and independent developer tester, wrapping | Input width and visual line layout | A single long line wraps by default. Check the explicit `[scminput]` override separately. |
| Same writer and independent developer tester, scrolling | Visual lines and height limit | Wheel input moves the viewport over short lines exceeding `scm.inputMaxLineCount` without moving the caret. |
| QA, combined behavior | Both changes | Scroll a wrapped message, then edit and compare caret visibility with the reference. |
