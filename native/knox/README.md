# Knox

The agent of KnoxCoder: this folder and `crates/app/src/workbench/knox`. It is a part of the editor and not an extension. Read this before a change.

Knox was written in TypeScript up to KnoxCoder 2.3.6 and ported to Rust for version 3. Comments name 2.x where the reason for something is there: a format on disk, a name, a number. Its code is in git, at the tag `v2.3.6`: `git show v2.3.6:extensions/knox/src/core/<file>`.

## Crates

| Crate | Holds | May use |
| --- | --- | --- |
| `knox_types` | shared types, the `Ide`, `WorkspaceCheckpoints` and `Llm` traits, tool errors, the typed protocol | nothing of Knox |
| `knox_util` | paths, atomic writes, the lock between processes, redaction, logging, translations, JavaScript-compatible output | `knox_types` |
| `knox_config` | `config.yaml`, shared config, rules, skills, prompt files, hooks, sessions on disk, permission and command policy | the two above |
| `knox_llm` | models and providers, streaming, token counts, Jev, sign-in | the above |
| `knox_checkpoints` | the workspace checkpoint engine | `knox_types`, `knox_util` |
| `knox_brain` | Memory Brain, recipes, soul events | `knox_types`, `knox_util` |
| `knox_shell` | terminals, shell jobs, pty, build log parsing | `knox_types`, `knox_util` |
| `knox_tools` | the tool catalog, middleware, every built-in tool, subagents | all above |
| `knox_agent` | the agent loop, chat turns, compaction, context providers | all above |
| `knox_org` | the Department | all above |
| `knox_core` | the handlers of the core's requests, and a turn of the chat from its request to its end; knows no editor | all above |
| `knox_host` | the `Ide` on top of what a window answers, secrets, Knox's threads; connects a window with `knox_core` | all above |
| `knox_view` | state and logic of the chat and Knox's pages, and all their texts; draws nothing | `knox_types`, `knox_util` |
| `knox_gui` | draws what `knox_view` holds, with GPUI | `knox_view`, `knox_util` |
| `knox_gallery` | a window with the views of Knox and made-up content, to look at them without the editor (`publish = false`) | `knox_gui` |
| `knox_eval` | tasks for the whole agent with a scripted or a real model, its budgets; nothing uses it (`publish = false`) | `knox_core`, and `knox_host` in tests |
| `crates/app` | the window's side of the `Ide`, commands, settings, branding | all above |

Only `knox_gui` uses GPUI. `knox_brain` and `knox_checkpoints` do not know each other: the id they share goes through `knox_types` ([how the two belong together](../../docs/knox/memory-and-checkpoints.md#how-the-two-belong-together)).

## What must not change

- **Data of every version since 2.0.** Files, database schemas, JSON shapes, hashes and signatures under `~/.knoxcoder` and in workspaces are read and written in the same format. Users update from 2.x, go back to it, and share projects with others who did not update.
- **Names people and models see.** Tool names and schemas, prompts, setting ids, command ids, secret names, environment variables, `knoxcoder://` links.
- **Never embeddings, vector databases, or neural or LLM reranking** of memories, recipes or code hits. Retrieval is SQLite FTS, BM25, trigrams, synonym rules and graph walks.
- **The Department's invariants** in its [contract](../../docs/knox/department-contract.md).

## How to write it

- Enums for a choice of strings, `Result` for what can fail, borrowed arguments, no type that holds only functions.
- Errors: `anyhow::Result` between crates, `ToolCallError` where the model reads it. No `unwrap` or `expect` outside tests, except on constants. Never ignore an error silently: handle it, return it, or log it with `knox_util::log::Logger`.
- Async only for models, the network, processes, the editor and waiting; database and CPU work is plain functions. Callers on tokio use `spawn_blocking` for work over a millisecond or so. Never hold a lock over an `.await`.
- Cancellation is `CancellationToken`; a dropped future must leave files and processes clean.
- Comments say why, in one or two sentences. Ids such as `KN-210`, `MC-30` and `ORG-181` are tickets and stay with the reason they stand for. Leave out what the code shows.
- Texts for people go through `knox_util::i18n` in English and Chinese. Move the JSON of an area to `locales/`.
- No `unsafe`.
- New dependencies: the current version, a permissive license, few features, and a reason in the report. Prefer what `Cargo.lock` has.

The formats and limits come from JavaScript. Where it counts, sorts or prints in its own way, so does Knox, with the helpers of `knox_util::js`:

- `length`, `slice` and `substring` count UTF-16 units. Limits on prompts, titles and previews depend on it.
- Numbers in JSON and text: `1`, not `1.0`. Everything hashed, signed, stored or shown uses `js::stringify`.
- `Math.round`, `toFixed`, `toISOString`, `Date.now` (`clock::now_ms`, which tests can fix).
- `Object` and `Map` keep insertion order: `IndexMap`. `sort` is stable and compares UTF-16 units (`js::compare`), `localeCompare` does not (`js::locale_compare`).
- `\b`, `\w` and `\d` are ASCII in JavaScript: `(?-u:\b)` in `regex`. Patterns are compiled once, in a `LazyLock`. Prefer `regex`, which is linear; where look-around is needed, check it in code, or use `fancy-regex` with its `try_` functions, because it gives up on long input.
- `||` replaces an empty string and 0, `??` does not.

Windows, which nobody sees on a Linux machine; each has one helper:

- Paths: `paths::real`, never `fs::canonicalize`, which answers `\\?\C:\…`. `/` and `\` both divide a path, and case, trailing dots and `file:stream` do not make another file (`paths::windows_name`, `paths::fold_case`).
- A file has several URIs (`file:///c%3A/x` of the editor, `file:///C:/x` of Node): compare them with `uri::equal`, `uri::find_in_dirs` or `uri::like_dirs`, not as text. `uri::shown` is the path for people and models.
- Keys and folders made from a path are hashed in the form of 2.x: `c:\…` (Department, worktrees), all of it in lower case (checkpoints), or `uri::editor_uri` (Memory Brain).
- Commands run in `cmd`: `knox_shell::process::quoted` for an argument, `find_program` for `npm.cmd`.
- A file that somebody has open cannot be replaced or deleted at once: `atomic::rename`, `atomic::remove_folder`.

## Tests

- A fix comes with a test that fails without it. Cases that differ only in data are one table.
- Tests go in `#[cfg(test)] mod tests` beside the code, or in `tests/` when they are long. `knox_util::testing` has temporary folders and an empty `~/.knoxcoder` for one thread, so no test touches real data or the network.
- A test that waits in a loop uses `testing::Patience`, which fails after 20 seconds. `testing::like_fixture` gives paths of Windows the form of a fixture made on Linux. What needs a POSIX shell, modes or links is `#[cfg(unix)]`.
- Fixtures with the data and the results of 2.x (scores, hashes, diffs, databases, at least one per file format) show that what it wrote still opens and still gives the same. Nothing can write them again: do not change them to make a test pass. A new format gets a fixture of its own.
- A test that only repeats the code proves nothing.

## Commands

From `native/`, with your own target folder on disk (`/tmp` may be memory) and few jobs:

```bash
export CARGO_TARGET_DIR=~/.cache/knoxcoder-port/target-<area> CARGO_BUILD_JOBS=2
nice -n 10 cargo test -p <crate> [filter]
nice -n 10 cargo clippy -p <crate> --all-targets -- -D warnings
cargo fmt -p <crate>
```
