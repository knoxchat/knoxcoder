# Review and Acceptance

For a standalone diff review use inspection only unless tests were requested. For a multi-model review give one fresh reviewer per requested model the same question and frozen inputs, including staged and relevant untracked changes. Withhold other verdicts. Verify findings, attribute disagreements and give one synthesis. Stop before implementation checks. If fixes are also requested, collect the reports before editing.

For an audit list the units and surfaces in scope first, then group them by shared evidence. For a test-only request run only the requested checks. Role limits and inspection-only requests apply throughout.

## Per Change

1. Give a fresh [developer tester](../profiles/developer-tester.md) the frozen candidate and expected behavior. Hold back the author's explanation until the tester has derived a case. For an uncommitted patch test the frozen shared tree. For an isolated branch inspect the returned commit from your checkout and test in a clean runner-assigned checkout at that exact commit. If the intended snapshot cannot be prepared, report the missing runs as blocked.
2. In parallel ask [security](../profiles/security.md) to verify changed boundaries and [the architect](../profiles/architect.md) to check altered contracts between components. Request only relevant reviews. For documentation or tooling evaluate against project rules and concrete usage scenarios.
3. Verify material findings at the source. Merge duplicates, preserve dissent and reproduce the smallest distinguishing case. Report by impact with the affected symbol or section, consequence, evidence, minimal correction and missing checks. Stop here for a scoped review unless combined behavior is in scope.

## Integrated Result

1. After later edits, rebases or conflict resolution repeat affected developer checks on the final version. Recheck security and architecture when boundaries change. Assign [QA testers](../profiles/tester.md) distinct user journeys, platforms or interactions that need separate evidence. Skip duplicate runs when the same cases already passed on this version. Compare required gates under the same conditions.
2. Assign one build owner per shared target. Reserve the executable and output paths until all consumers finish. Separate Studio lanes can share the same build. Serialize tools that rebuild it with different flags, including [pixel checks](../../port/tools/ui/pixel-check) and [API tests](../../port/tools/extensions/api-tests).
3. Match each requirement to evidence. Record pass, fail, blocked or untested, the command or source inspection, revision and observed result. A skipped case, a filter matching nothing or a check on stale code cannot count as a pass. Explain inapplicable surfaces.
4. In an implementation task, the director returns failures to the responsible writer and assigns fresh checks after fixes. Keep requirements with missing evidence open. Only the director reconciles acceptance with the [ledger rules](../../docs/recipes.md#close-a-gap).
