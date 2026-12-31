# Handoff and Resume

Keep the active assignment table in the thread. At handoff include the goal, constraints, original scope, base commit, [snapshot](../profiles/director.md#dispatch), pending paths, accepted and open requirements, last checks with their revisions, blockers and next action per owner.

For work spanning sessions, use the relevant [project plan](../../port/plans) when a durable plan is requested. Keep it repository-relative and omit machine details. Link to the [ledger](../../port/ledger.md) for status and [notes](../../port/notes.md) for decisions. Leave a report or read-only handoff in the conversation.

1. Match the request to the latest relevant handoff, plan or ledger row. Check the current tree against the recorded snapshot. Repeat affected checks when identity is uncertain, even if the same paths are still modified.
2. For a [batch](batch.md), restore the original IDs. Check issue state, open blockers, active work, remote branches, PR base and head, conflicts and CI. Skip closed items, identify pushed branches missing PRs and recheck changed heads. Recover from verified commits in your own checkout. Never enter or clean another session's worktree.
3. For status, report what remains and the next step without assigning work. If the task is ambiguous, ask only for the missing choice.
4. For continuation restore the original scope and constraints. Resume the first unblocked dependency at its unfinished stage. Reuse valid evidence and keep unverified work open.
