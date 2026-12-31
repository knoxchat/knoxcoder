# Department contract

The rules that every change to [the Department](department.md) keeps. Comments in the code cite them by number (`contract I-5`), so a number never changes its meaning and is never used again.

Each rule names the code that keeps it and tests that fail when it breaks. A rule without a test is a promise; say so here until it has one.

## I-1 Lexical only

Search in tickets, memory, handoffs and files uses SQLite full text, BM25, trigrams, MinHash, synonym rules and links in the graph. There are no embeddings, no vector index and no ranking by a model. Staffing and scorecards count outcomes.

- Code: `knox_org/src/store/fts.rs`, `knox_org/src/memory.rs`, `knox_org/src/ownership.rs`
- Tests: `knox_org/src/store/tests.rs::search_is_lexical`

## I-2 Code decides, oracles judge

States of tickets, staffing, budgets, the order of landing and the result of a gate are program logic. A gate passes only on an oracle that says `passed: true`: a build, a test run, diagnostics or the user. What did not run, was killed or took too long is "not verified", which is neither passed nor red. A model can propose a step; only a guard in code takes it.

- Code: `knox_org/src/workflow/mod.rs::check_transition`, `knox_org/src/outputs.rs`, `knox_org/src/preflight.rs`
- Tests: `knox_org/src/workflow/tests.rs::the_table_is_the_life_of_a_ticket`, `knox_org/src/workflow/tests.rs::landed_means_approved_and_green`, `knox_org/src/host/tests.rs::a_folder_that_cannot_be_verified_costs_nothing`, `knox_org/src/dependencies.rs::npm_audit_runs_only_when_allowed_and_silence_is_not_clean`

## I-3 No recursive spawning

A seat cannot call `builtin_task` or `builtin_ask_user`. It hands work on by filing a ticket. Only the dispatcher starts sessions, within the headcount.

- Code: `knox_org/src/policy/mod.rs::is_blocked`, `knox_org/src/dispatcher.rs`
- Tests: `knox_org/src/seat/tests.rs::a_seat_has_nobody_to_ask`, `knox_org/src/seat/tests.rs::a_seat_cannot_give_itself_a_tool`, `knox_org/src/dispatcher/tests.rs::sessions_run_at_once_within_the_share_of_the_department_and_the_pool`

## I-4 One gate for side effects; roles only narrow

Every write and command of a seat goes through the same call as those of the chat: hooks, policy, command guard, the boundary of the workspace. A seat may do what its charter, the scope of its ticket **and** the mode of the session allow. Nothing in the Department can allow what the session would refuse, and what the session would ask about is refused, because a seat has nobody to ask.

- Code: `knox_org/src/policy/mod.rs::SeatPolicy`, `knox_org/src/policy/mod.rs::check_permission`, `knox_org/src/charter/mod.rs::ceiling`, `knox_tools/src/call/mod.rs::check_policy`
- Tests: `knox_org/src/policy/tests.rs::seats_never_do_more_than_the_single_agent`, `knox_org/src/policy/tests.rs::a_role_never_gains_what_the_session_denies`, `knox_org/src/policy/tests.rs::a_layer_that_tries_to_allow_changes_nothing`, `knox_org/src/policy/tests.rs::a_seat_cannot_leave_its_worktree`, `knox_org/src/charter/tests.rs::a_charter_cannot_widen_its_role`, `knox_org/src/trees/tests.rs::a_setup_command_that_the_policy_refuses_never_reaches_the_runner`

**Limit:** the scope is checked for paths of tools and for the paths that a terminal command names. It is not checked for the command of a build or bisect tool, nor for what a program writes by itself. There, only the policy and the merge queue (I-5) stand in the way.

## I-5 Separation of duties

- The author of a change request cannot approve it, nor can the assignee of its ticket.
- Reviewers work read-only.
- A review is about one patch, by its hash. Another patch needs another review.
- Only the Release seat lands on the user's files: from the merge queue, one landing at a time, after the integrated tree passed the check, and under a checkpoint of that folder that covers every path it writes. A path that cannot be covered refuses the landing. A write that fails is undone on those paths only, and only where the files still hold what the landing wrote.
- No seat writes `.knoxcoder/**` or `.git/**`, and nothing that touches them lands. The Department proposes changes to `org.yaml` and charters, and applies them only after the CEO said yes.
- A change that a security rule flags needs the sign-off of Security on its current patch. A critical or high finding blocks it, whatever the seat said.

- Code: `knox_org/src/workflow/mod.rs::eligible_approver`, `knox_org/src/workflow/mod.rs::approval_valid`, `knox_org/src/queue/land.rs::land`, `knox_checkpoints/src/engine/landing.rs`, `knox_org/src/policy/mod.rs::is_protected_path`, `knox_org/src/security.rs`
- Tests: `knox_org/src/workflow/tests.rs::an_author_never_approves`, `knox_org/src/workflow/tests.rs::an_approval_is_about_one_head`, `knox_org/src/workflow/tests.rs::a_ticket_cannot_name_its_own_approver`, `knox_org/src/queue/tests.rs::only_the_approved_head_lands`, `knox_org/src/queue/tests.rs::what_steers_the_agents_never_lands`, `knox_org/src/queue/tests.rs::a_batch_lands_whole_or_not_at_all`, `knox_checkpoints/src/engine/tests/landing.rs::what_an_undo_cannot_cover_is_refused`, `knox_checkpoints/src/engine/tests/landing.rs::only_recorded_paths_can_be_undone`, `knox_org/src/reorg/tests.rs::a_change_that_takes_a_protection_away_is_refused`, `knox_org/src/security.rs::a_grave_finding_blocks_whatever_the_seat_said`

## I-6 Artifacts are data

Tickets, memos, reviews, handoffs and decisions are not trusted when they go into the prompt of a seat. Credentials and invisible characters are taken out, tags of roles and the fence itself are made harmless, and the text stands below the charter in a fenced block. The same goes for the results of the Department's tools. Text in an artifact never changes what a seat may do.

- Code: `knox_org/src/sanitize.rs`, `knox_org/src/seat/prompt.rs`
- Tests: `knox_org/src/sanitize.rs::hostile_text_stays_data`, `knox_org/src/seat/tests.rs::hostile_text_stays_in_its_fence`, `knox_org/src/org_tools/tests.rs::texts_of_other_seats_are_cleaned`

## I-7 Fast path stays fast

A request at L0 is a normal turn of the chat, without a ticket, a write or another call of a model. The level comes from rules.

- Code: `knox_org/src/risk.rs`, `knox_org/src/rituals/intake.rs`
- Tests: `knox_core/src/org/tests.rs::a_small_change_is_for_the_chat`, `knox_org/src/eval.rs::a_typo_is_nothing_for_the_department`

## I-8 No silent overspend or interruption

Every session of a seat has a row in the ledger. At 80% of its tokens a session writes a handoff. At 100% of an epic's tokens its tickets stop, and one decision asks the CEO. The CEO is interrupted only by decisions, and only by seats whose charter allows it.

- Code: `knox_org/src/budget.rs::enforce_epic_budget`, `knox_org/src/handoff.rs`, `knox_org/src/session.rs`
- Tests: `knox_org/src/budget.rs::one_decision_raises_a_used_up_budget_for_all_that_wait`, `knox_org/src/seat/tests.rs::a_session_gives_a_typed_result_and_a_ledger_row`, `knox_org/src/seat/tests.rs::an_expensive_session_hands_over`, `knox_org/src/org_tools/tests.rs::only_seats_that_may_ask_the_ceo_get_the_tool_for_it`

**Limit:** the ledger counts sessions, not single calls. A ticket without an epic has no limit of tokens, only of steps and stages.

## I-9 Local and namespaced

State of the computer is below `~/.knoxcoder/org/` (`KNOX_GLOBAL_DIR` moves it), what the team shares below `.knoxcoder/org/`. Nothing leaves the computer except calls of models, exports that the user makes, and what the user turned on: `npm audit`, and a push after a yes to that push. Contents of trees are readable for the user only, follow the encryption of the checkpoints, and go when no open ticket needs them. A team bundle brings hooks only when the user allows it.

- Code: `knox_org/src/store/mod.rs::org_root`, `knox_org/src/trees/store.rs`, `knox_org/src/git_host.rs`, `knox_config/src/team_bundle.rs`
- Tests: `knox_org/src/store/tests.rs::a_store_is_below_the_global_folder_and_named_by_the_hash_of_the_workspace`, `knox_org/src/trees/store/tests.rs::contents_are_private_and_readable_after_the_encryption_is_off`, `knox_org/src/git_host/tests.rs::nothing_is_pushed_without_a_yes_that_still_holds`

## I-10 Auditable and reversible

Every change of the records is one event with its actor and the hashes before and after, in a log that is only added to. The rows can be made again from it. A landing can be undone, and an undo is logged as an incident. Cleaning never removes a checkpoint that a landing on record or an open journal names. An epic is undone as one step, tried in a copy first; a conflict changes nothing. Erasing a record takes its text out of rows, index and events and leaves the chain; erasing a memory also removes its tags of the Department.

- Code: `knox_org/src/store/events.rs`, `knox_org/src/store/mod.rs::erase`, `knox_org/src/checkpoint_pins.rs`, `knox_org/src/landing/undo_epic.rs`, `knox_brain/src/store/erasure.rs::erase`
- Tests: `knox_org/src/store/tests.rs::the_log_is_append_only_in_sql`, `knox_org/src/store/tests.rs::verification_finds_every_kind_of_tampering`, `knox_org/src/store/tests.rs::the_rows_can_be_made_again_from_the_log`, `knox_org/src/store/tests.rs::erasure_reaches_every_copy_and_keeps_the_trail`, `knox_org/src/landing/undo_epic/tests.rs::it_stops_with_nothing_changed`, `knox_checkpoints/src/engine/tests/landing.rs::a_referenced_landing_outlives_retention`

## I-11 Off by default

`knoxchat.org.enabled` is `false`. While it is, the other settings of the Department do nothing and nothing is stored.

- Code: `knox_org/src/settings.rs`
- Tests: `knox_org/src/settings.rs::nothing_is_on_while_the_department_is_off`, `knox_core/src/org/tests.rs::a_department_that_is_off_answers_and_leaves_nothing`

## I-12 Git is not required (checkpoint trees)

With `worktree.trees: checkpoint`, checkouts, checks, landings and undo need no repository and no `git`. Checkouts of git are the default. Pull requests and the tag of a release need git.

- Code: `knox_org/src/trees/checkpoint.rs`, `knox_org/src/trees/store.rs`
- Tests: `knox_org/src/trees/tests.rs::a_copy_needs_no_repository`, `knox_org/src/trees/store/tests.rs::every_byte_mode_and_link_comes_back`

## I-13 Memory follows the tree

A landing that is undone, by the Department or by a restore of the user, leaves no valid memory of the kind `state`. Lessons stay. Going forward again opens exactly the memories that this rule closed. It touches only what the Department's own session stored for tickets that have no landing left: never a fact of the user, never another project. An undo never rolls the whole memory back.

- Code: `knox_brain/src/store/org_knowledge.rs`, `knox_org/src/work/mod.rs`
- Tests: `knox_org/src/brain/tests.rs::what_is_true_of_the_code_follows_the_tree`, `knox_org/src/brain/tests.rs::an_undo_closes_only_what_the_department_filed`, `knox_org/src/work/tests.rs::a_revert_closes_facts_and_keeps_lessons`, `knox_org/src/work/tests.rs::restores_of_the_user_are_followed`

## I-14 Memory is never a gate

A missing or broken memory or recipe store changes the state of no ticket. Steps that it could not do stay open on the record of the landing, and a later run does them.

- Code: `knox_org/src/work/mod.rs`
- Tests: `knox_org/src/work/tests.rs::a_failing_brain_leaves_steps_open`, `knox_org/src/rituals/tests.rs::without_a_memory_the_librarian_is_not_asked`

## Landing checkpoints

The checkpoint of a turn cannot undo a landing. Tests cite its gaps by these numbers, and `knox_checkpoints/src/engine/landing.rs` closes them.

| Gap | The checkpoint of a turn | The checkpoint of a landing |
|---|---|---|
| G1 | A second one in the same chat can be the first one again | Is always a new one |
| G2 | Leaves files out once the agent wrote some | Takes the whole folder |
| G3 | Is about the folders of the workspace | Is about the folder that the change lands in |
| G4 | Leaves out large files, archives and ignored files | Also has the bytes and mode, or the absence, of every path that the landing writes, up to 64 MB for a file. A path that it cannot cover refuses the landing |
| G5 | A restore changes every file that differs | An undo changes only the paths of the landing |
| G6 | Goes when its time is over | Stays while a record or an open journal names it |
| G7 | | A checkout made from a checkpoint has every byte, whatever the encoding of a file |

## Never

- Agents that chat with each other in free text.
- A model that votes on, ranks or approves work in place of an oracle.
- A push, a pull request or a release tag without a yes of the CEO.

## Run the tests

From `native/`:

```bash
cargo test -p knox_org
cargo test -p knox_core org
cargo test -p knox_checkpoints landing
cargo test -p knox_brain org_knowledge
```

`cargo test -p knox_org` also replays whole epics that were recorded with 2.x (`knox_org/src/eval.rs`). Benchmarks with a real model are ignored tests in `knox_org/src/eval/live.rs`; its header says how to run them.
