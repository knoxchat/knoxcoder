# Fixtures

The TypeScript of KnoxCoder 2.x wrote everything here (`extensions/knox/src/core/context/memory` at the tag `v2.3.6`). The tests compare with it, so do not write these files with Rust.

- `math/`, `text/`, `config-defaults.json`, `encrypted-export.json`: the results of the functions with the same names, over a list of inputs that is in the file. The password of the export is in `export_crypto.rs`.
- `db/<date>.sqlite`: a brain that the code of that day made, with a few rows in every table it had. The days are those on which the schema changed.
- `db/<date>.migrated.json`: the same brain after the TypeScript of 2026-12-29 opened it: `sqlite_master`, and the rows of every table. Of a full-text index it has the words.
- `db/replay.ops.json`: calls of the store. `replay.json` has what each returned and the tables after them, `replay.sqlite` the database, `replay.export.json` its export and `replay.snapshot.json.gz` a checkpoint of it.
- `consolidation/<name>.json.gz`: the graph, the summary trees, the questions to a model and sleep, for `src/parity.rs`. `base` is the brain it starts from, if any, `ops` the calls, `results` what each returned, with the questions that the model was asked (`prompts`) and, after a sleep, the tables; `tables` are those at the end. The op `model` gives the script of the model: the first rule whose `has` the question holds answers. The op `sql` sets a time or a row, so that a brain of a fixed day is some days old. In `sleep*` and `old-*` the rows of the tree start above 5000, because 2.x mistook a leaf for another memory when the numbers of both met.
- `retrieval/`: what retrieval answers for a list of questions. A file has the settings, the questions, what the search found with every score, and the prompt text.
  - `town.sqlite.gz`: a made-up brain with two projects, and the files of one of them as `rg` returned them in `workspace`. The files without a prefix ask it in different settings. `turns*` search like the pipeline before the prompt is built, `searches*` only search, and `parts` has trees, beams and graph walks.
  - `db-<date>`: the questions for the databases in `db/`.
  - `scale-<n>`: the answers for n generated facts. The test generates the same facts, from the same seed.
  - `bench.json`: the memories, questions and baselines of `memory/bench`.
  - `accuracy.json`: small files in the forms of LongMemEval, LoCoMo and own sessions, the questions read from them, and the contexts and scores of 2.x (`run`). `baseline` is the accuracy that the last release published.
- `db/project-memory.sqlite`: the database of project memory from before the brain.
- `recipes/texts.json`: fingerprints, slots, merges, diffs and commands, each with its result. `recipes/workspaces.json`: small workspaces in memory with their turns and requests: what was captured, found, previewed, written and restored, and the rows of the recipes at the end. The clock starts at 2026-06-01 and goes on a minute with every step, also from one workspace to the next. `recipes/shared.json`: entries of bundles, most of them hostile, and events of the audit log with their numbers.
- `turn/`: what goes round a search. Checkpoints that 2.x makes by itself are off, and `explore_rate` is 0.
  - `rules.json`: what the rules find in a list of texts, said by the user and by the assistant.
  - `dispatch.json`: calls of the memory tool one after the other, also with wrong arguments, each with its answer and its events.
  - `turns.json`: conversations with a follow-up, a new task, a correction, a citation, a failed tool, memory switched off and a small window. A step has the prompt, what was stored and credited (the tables of `queries` that changed) and the audit log. A second lies between two turns, because 2.x does not order the messages of one second. Times are `<time>` and `<day>`, the folder of the run is `<dir>`.
- `upkeep/healing.json`: a damaged brain (`setup`, SQL) and the queries that look at it (`probes`), then what each healing and `autoHeal` said and changed, which healing was chosen after which results, and the five tiers before and after. `upkeep/metrics.json`: calls with their summaries, health scores, trends, a stored row, and the statistics of a series of sleeps. `upkeep/checkpoints.json`: the memory checkpoints after each event of a series, for several strategies.
- `soul.json`: the texts of events, checkpoints and verdicts. `self-improve.json`: issue drafts and reports. The relevance gate of 2.x answered for the samples in them.

Times of the run are written as `now` and random ids as `uuid`.
