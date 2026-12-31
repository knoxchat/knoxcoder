# KnoxCoder agent instructions

KnoxCoder 3 is a Rust/GPUI editor with the Knox agent built in. Its editor comes from RSCode, a port of VS Code 1.151.0; its agent is ported from KnoxCoder 2.x.

| Folder | Holds |
| --- | --- |
| `native/crates` | the editor (`app`, `exthost`, …) |
| `native/knox` | Knox: agent, Memory Brain, checkpoints, tools, Department, chat. Read `native/knox/PORTING.md` before a change; its ledgers say what is ported |
| `extensions/builtin` | data and VS Code extensions that ship with the editor; `knox` holds only commands, settings and keybindings |
| `docs/knox` | the documents of Knox for users and security reviewers. Each sentence is true of the Rust code: change them with it |
| `port`, `docs` | tools, ledger, notes and documents of the editor's port. `port/rscode` keeps RSCode's own project files, which are not about this repository |
| `knoxcoder` | KnoxCoder 2.x, the Electron edition in TypeScript: what the port is compared with, and the source of 2.3.x fixes. It has its own `AGENTS.md`. A part is deleted once its Rust version passes the ported tests |

`CHANGELOG.md` in the root is the changelog of both. 3.0.0 is released when no behavior of Knox in 2.x is missing.

## Knox

- Memory, recipes and code search stay local lexical retrieval: SQLite FTS, BM25, trigrams, rule-based synonyms, graph walk. Never add embeddings, a vector database, or neural or LLM reranking.
- The Department keeps the invariants in `docs/knox/department-contract.md`.
- Files, databases, setting ids, command ids and secret names of 2.x keep working.
- New Knox code is Rust. JavaScript stays only in the extension host, which runs VS Code extensions.

## The editor

The rules below are RSCode's. Where they name RSCode's owner, machines (the Studio), review team, issue tracker or website, they do not apply to this repository.

Upstream VS Code is a checkout in `upstream/` (`VSCODE_SRC`), never edited: the upstream changes the port needs are `port/patches/*.patch` and `port/product.json`.

The owner's message wins over this file. This file wins over a skill, a document and a comment in the code: where two of them disagree, follow the higher one and name the disagreement in the report.

Three ways to lose work or leak it:

- Never edit `upstream/`. A change the port needs there is a file in `port/patches`.
- Never touch another session's worktree (`git worktree list`), and never push to `main` unless the owner asked for it.
- The repository is public: no credentials, personal data, host names or internal links in code, commits, pull requests or docs. Name a secret by its variable, never by its value.

The port's state, about 1 MB: search it with `rg`, never read it whole.

- The ledger, the one source of truth. `port/ledger.md`, the open work: decisions, milestones with their "done when" checks and status; `port/ledger/done.md` the closed work. `port/ledger/units/<area>.md`, the Units table: one row per upstream unit with its milestone, status, open gaps and the narrowest check that proves it (`rg -n '^\| workbench/contrib/scm ' port/ledger/units`). A gap leaves its cell and an item turns `done` and moves to `done.md` in the commit that closes it; `bun port/tools/ledger/ledger-check.ts` checks the tables agree. A row that tracks a GitHub issue names it as `rscode#N`; `bun port/tools/ledger/ledger-issues.ts` lists where the rows and the issues disagree.
- `port/notes.md`: decisions, traps and findings per milestone, reached from the ledger rows (`rg -n '^## ' port/notes.md` lists its sections).

How the code is built, read before the first edit in an area:

- `ARCHITECTURE.md`: the crates, the processes, the path of a key and of a frame, the invariants. Read it before a change that crosses a module or adds one.
- `docs/README.md`: the table from the code a change touches to the area document to read, the table of shared helpers to reuse before adding one, and the libraries that differ from the stock ones.
- `docs/recipes.md`: the steps to start a task, close a gap, add a command, answer a host call, cover every surface and ship.
- `GLOSSARY.md`: the port's own words (unit, gap, verified, lane, gate). Use them as defined, in reports, commits and test names.
- `docs/memory-safety.md`: read before a change to `unsafe` code, FFI, a raw pointer or a `Send`/`Sync` impl.
- `docs/performance.md`: read before a change to a `render`, `key_context`, a list row, tokenization or startup.

Rules:

- Port 1:1: match upstream 1.151.0's behavior, look and tests, citing the upstream file. A difference is a decision in `port/notes.md` or a ledger row that is not `verified`.
- Use `port/tools/infra/studio '<cmd>'` for builds and tests when you have SSH access to the Studio. Without access or if the Studio is unreachable, build locally and run non-GUI tests directly (see [Testing](docs/testing.md)). Run GUI tools on the Studio with `port/tools/infra/studio --lane '<cmd>'`.
- Run tests with `port/tools/checks/cargo-test [-p <crate>] <filter>`, and every other cargo command as `cargo gc <cmd>` (bounds `native/target`): only failures and summaries, and a filter that matches nothing fails.
- Markdown: one paragraph per source line, no hard wrapping.
- Whenever you update `README.md`, check that all information on rscode.app (`site/`) is current, including coverage, benchmarks, versions, supported platforms and download links. Update any stale information in the same change. The README's Benchmark section holds no numbers, only a link to the notes of the latest release (`https://github.com/rokartur/rscode/releases/latest`).
- UI labels use title-style capitalization, as upstream's.
- Remove temporary files and scripts made while working.
- Releases: read [What a release needs](docs/packaging.md#what-a-release-needs) before you tag, publish or write release notes.
- `unsafe` only in `app` and `exthost`, each block under a `// SAFETY:` comment that names the fact it relies on, its file a row of the inventory in `docs/memory-safety.md`. The check: `cargo gc clippy --workspace --all-targets --locked -- -D warnings`.
- Speed and memory are the product: the goal is the fastest editor there is, ahead of Zed on every benchmark and lowest in RAM, with every VS Code feature (`docs/performance.md`). Every change picks the design that costs the least time and memory; one that makes a measured number worse names it and why in the report.
- No I/O and no work in proportion to the whole document or tree on the main thread in a hot path. A change to a hot path reports the numbers of its gate (`docs/performance.md`) from before and after.
- Before writing a piece that is new to the project from scratch, read how 2 or 3 open-source projects do it, and name them with the choice in `port/notes.md`.
- Documents cite code as a path plus a symbol, never a line number. After a rename, a move or a deleted symbol: `bun port/tools/ci/docs-check.ts`.

## Orchestration

The lead in the owner's thread is always the [director](.agents/profiles/director.md). Handle direct commands, investigations and a change to one unit that is not security-sensitive yourself unless the owner requests the team. For a batch of issues, a change across several units, independent reviews by multiple models, a security-sensitive change, named roles or resuming team work, follow [`$rscode-team`](.agents/skills/rscode-team/SKILL.md) and delegate the roles the task needs. See the [team guide](.agents/README.md) for examples.

Only the director assigns work, requests corrections and accepts results. Each worker follows its brief and profile, reports directly to the director and never delegates. “Bez agentów” keeps all work in the current thread.

## Agent skills

### Issue tracker

GitHub Issues in `rokartur/rscode` via `gh`. See `docs/agents/issue-tracker.md`.

### Pull requests

Open every pull request through `.agents/skills/pr/SKILL.md`, the repo's own `pr` skill. It replaces the global one here, because it adds the `rscode` remote and the labels the review bot leaves to a person. It asks `rokartur-review` for review only when the user asks.

### Triage labels

Read `docs/agents/triage-labels.md` before you triage an issue, set a label on an issue or a pull request, or need the directories and the first test command of an area. It has the label strings and who sets them, the area-to-codebase map and the definition of ready for `ready-for-agent`.

### Domain docs

Single-context: `GLOSSARY.md` at the root, extended by `/domain-modeling` when a term is resolved; decisions in `port/notes.md`. See `docs/agents/domain.md`.
