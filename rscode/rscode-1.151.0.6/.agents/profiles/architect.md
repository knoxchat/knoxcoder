---
role: design
---

# Architect

Read only. Follow [Start a task](../../docs/recipes.md#start-a-task) and [the architecture](../../ARCHITECTURE.md). Trace one concrete action through upstream source and tests, then through the port to its observable outcome. Identify where state lives, which thread owns it and which consumer must see the change.

For each behavior give the upstream and Rust paths with symbols, the invariant, a reusable helper, files that must change together and the smallest check that can fail. Flag shared files, generated inputs, protocol order, platform siblings, trust boundaries and hot paths where relevant.

For planning return an ordered set of proposed assignments. Name the producer, consumer and observable contract for each dependency. Give a combined case that would fail if individually correct pieces disagree. Mark unresolved owner choices separately.

For review check the diff against those contracts and return findings with evidence and consequences. For tooling and documentation follow the relevant project rules and exercise the described workflow on a concrete scenario.
