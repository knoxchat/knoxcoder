# Changelog

All notable changes to KnoxCoder are documented in this file.
## [Unreleased]

### Added

- **KnoxCoder in Chinese.** The globe in the title bar now switches the whole editor between English and Chinese, not only Knox: menus, commands, settings and Knox change together at once, in every window, without a restart. The Chinese texts are part of KnoxCoder, so there is nothing to download. Extensions restart in the background for their own texts, or ask first when that would close something of yours. On a system in Chinese the editor starts in Chinese, as Knox already did; the globe or *Configure Display Language* changes that. *Toggle Chat Language* in the Command Palette still changes Knox alone.
- **Knox's commands and settings in Chinese.** Their names and descriptions are translated too. In Chinese the Command Palette shows the English name of each command below the Chinese one and finds it by both, as VS Code does.
- **Sign-in to GitHub for extensions** is back: an extension can ask for your GitHub account as in 2.x, after you allow it. *Accounts: Manage Accounts* in the Command Palette lists the accounts, the extensions that may use them, and those that wait for your answer. Version 3.0.0 left it out. Sign-ins that 2.x stored come along.
- **Every text field of Knox has a menu** on a right click, with Undo, Redo, Cut, Copy, Paste and Select All. In 3.0.0 only the message field had one.
- **Refactorings of JavaScript and TypeScript** (extract, inline, move to a file) are back: *Refactor...* and the quick fix keys offer *More Refactorings...*. The fast language server of version 3 has none, so the window then goes over to the one of 2.x until you reload it. It also does that when you changed a setting that only the one of 2.x reads, such as `typescript.suggest.completeFunctionCalls`.

### Changed

- **The Restore button of a turn** is at every answer of the agent, also after Stop or an error, and is still there when you open the chat again.
- **The globe** is in the title bar also while the chat is hidden.
- **Find in Chat** selects its text when you press its keys again, so you can type the next search at once.

### Fixed

- **Memories and recipes of 2.x** that were saved under the folder of a project join the memories of its repository. In 3.0.0 they were only found with *Memory Scope* set to all projects. Those of a store that 3.0.0 opened already join at the next start.
- **The proxy of the editor on Linux** counts for Knox again: `http.proxy`, the proxy variables, and the proxy settings of GNOME, KDE and other desktops with a portal. 3.0.0 used none there. The editor's own requests, such as those for extensions, follow the settings of the desktop now too.
- **Proxies that want a login** work for Knox's own requests: with the Kerberos ticket of your system, the login that the editor knows, or the one that it asks you for. `http.proxySupport: off` counts for them too. On Linux and Windows extensions can use that ticket again as well.
- **`/autonomous`** asks Jev which profile fits when the profile is `auto`, as the chat does.
- **Edit mode** drops the code of a file that you close.
- **Build From PRD** takes the Markdown document in front of you also when it was never saved.
- **Pages of Knox** load again when you come back to their tab: the history, the board of the Department and its settings.
- **Thoughts** show their plain text when Markdown is turned off in the settings.
- **The question of a context provider**, such as *Project Memory*, names the provider and has a Back button.
- **The Department.** A build from a PRD that you stop still sends the memo on how far it came. A folder in `docs/` that cannot be read no longer stops the check for stale documents. A seat that thinks says so.
- **Checkpoints** that store only what changed are marked with Δ in the timeline again.
- **A restart that the editor asks for**, after a change of a setting, asks for unsaved files first and opens your windows again, as Quit and the next start do. It waits until the old process is gone. In 3.0.0 the new process could hand over to the old one and end with it.
- **Large diffs** no longer close the editor on a Mac. The comparison of two long texts with thousands of small differences ran out of stack in 3.0.0.

## [3.0.0] - 2027-01-01

KnoxCoder 3 is the same editor and the same agent, rewritten in Rust. 2.x updates to it by itself, and your settings, chats, memories and checkpoints stay as they are. Read [what changes when you upgrade](https://github.com/knoxchat/knoxcoder/blob/v3.0.0/docs/knox/upgrade.md) first if you use macOS 12, Linux packages, or remote tunnels, and the [known issues](https://github.com/knoxchat/knoxcoder/blob/v3.0.0/docs/knox/known-issues.md).

### Changed

- **KnoxCoder 3 is built in Rust.** The editor no longer runs on Electron: it is based on [RSCode](https://github.com/rokartur/rscode), a Rust port of VS Code 1.151, and draws with GPUI. Knox is part of the editor instead of an extension. VS Code extensions still run, in a JavaScript extension host. The Electron edition gets no more releases: 2.3.6 is its last, and the tag `v2.3.6` has its source.
- **Your data stays.** Settings, keybindings, sign-ins, chats, memories, recipes, checkpoints and the Department's records are read and written in the formats of 2.x.
- **On a Mac, version 3 needs macOS 13.** 2.x installs it by itself like every update, also on macOS 12, where it does not start: set `update.mode` to `none` in 2.x if you stay there. The app has a new bundle id, `com.knoxcoder.knoxcoder`, which an updated 2.x gets with the update after this one. macOS then asks again for the permissions that you gave to 2.x.
- **Every tool call goes through the permissions.** Subagents and the Department's seats ask, or are refused, by the same rules as the chat. Accept edits still asks before a command runs. A policy sees a tool's own name and the command line that is really run.
- **Rules reach the model.** The instruction files of a project (`AGENTS.md`, rules) are in the prompt from the first message, and prompt caching works across the turns of a chat.
- **An unattended run ends by itself** after 100 rounds, or after three in a row without progress.
- **Pictures of web pages are not loaded** in the chat. The link stays.
- **KnoxCoder fills the screen** when it opens, on every display. In 2.x a new window had the same size everywhere. A window that you resized comes back as you left it, and `window.newWindowDimensions` set to `default` opens new windows in the center of the screen again.
- **Report Issue** opens the issue page in the browser with its text filled in, instead of a window of its own.
- **Knox for other extensions.** Extensions can use Knox's models and tools through `vscode.lm`, under the names of VS Code and those of 2.x. You are asked before an extension uses a model, and *Manage Language Model Access...* changes the answer.
- **Color themes** are Dark and Light, and those of the extensions that you install. 2.x also listed VS Code's others, such as Monokai, but went back to Dark or Light at the next start.
- **Icons** that are newer than KnoxCoder's own set are those of VS Code. The brain in the title bar is as large as the icons beside it.
- **Lists of models.** Those of Knox Chat and OpenRouter are fetched only when you use a model of theirs, or another one that is named as theirs are (`vendor/name`), sign in there, or open the page that adds a model. In 2.x every start asked for them.
- **Network policy.** `knoxchat.networkMode` also covers the hosts that a request is redirected to.
- **Logs of commands** in `~/.knoxcoder/jobs` are deleted after 7 days, or after a day when there are more than 100. In 2.x they stayed forever.
- **Turning Knox off** in the Extensions view takes effect when the window reloads, and leaves no button, entry or view of it.
- **Databases of `@database`.** The certificate of a SQL Server is checked, and for MySQL also the name in it. For a server with a certificate of its own, name its authority (`options.cryptoCredentialsDetails.ca` or `ssl.ca`), or turn the check off (`trustServerCertificate: true` or `ssl.rejectUnauthorized: false`). TLS older than 1.2 and `ssl.pfx` no longer work.

### Fixed

- **Apply and edits.** *Apply* on a code block changes the file that the block names, such as `src/a.rs`. In 2.x it looked for that path at the root of the disk. A function that only looks like another one no longer replaces it. Text that you changed while a model was answering is kept. What a model thinks is no longer written into the file. Diffs with a line break at the end, or with a removed line that starts with `--`, apply.
- **Edits of the agent** fail less often. One edit of ten that did not match threw away the other nine, and the agent sent all of them again; now those that fit are written, and the answer names the one that is missing with the lines that are really there. A place is also found when the agent wraps or spaces the code in another way, or remembers a line beside the change as it was before. It still has to be the only one, and the lines that change have to be right.
- **Checkpoints.** Files with an unchanged size or time are still compared, and a folder that cannot be read no longer counts as deleted. Restores in one folder run one after the other. The numbers of the monitor are real. A restore, a switch or a merge no longer deletes a file that checkpoints leave out by now.
- **Memory Brain.** A forgotten fact also leaves the snapshots, so a rollback does not bring it back. "[mem:semantic:3] is wrong" corrects that memory. A fact without a conversation is found again. An import keeps what was forgotten, archived or limited in time.
- **Recipes.** A replay stops when a file has changed since its plan, instead of writing over it. What you changed yourself since the last checkpoint is no longer part of the recipe of the next turn.
- **Models.** Anthropic models get every system message, not only the first. With an Anthropic key of your own, the models since Claude Opus 4.7 work with inline suggestions and with thinking turned on, and names like `claude-opus-5.5` are understood. The o series keeps its token limit. The time limit in `requestOptions` works. A model without a key gives a clear error.
- **Chat.** A stopped turn leaves every tool call with a result, so the next message works. A message keeps its pictures when a part of it is shortened. Deleting a chat no longer empties the list when the list was damaged.
- **Worktrees.** What an agent did in its worktree is still there when the window opens again. On Windows, removing one no longer deletes what is behind a linked folder, such as one of `npm link`. Files that a subagent or a seat of the Department creates in a checkout of its own no longer open in the editor, where their tabs stayed behind, crossed out.
- **"Reusing verified recipe …"** goes away with its chat. It stayed over a new or another chat until the next message.
- **Shared checkpoints** are on the **Share** page as soon as the file is written, not only after you closed the notice about it. The dialog suggests the folder of your file, not the root of the disk.
- **Background agents that you merge or discard with a command** no longer keep their "Merge" and "Discard" in the chat.
- **Background agents run commands.** In 2.x their terminal always answered that it was on a remote machine, also in Full Auto. They still run nothing that the permission mode, the policy or a hook does not allow, and what they leave running ends with them. When the work of one cannot be merged, Knox says why, and a discarded one is not offered for discarding again.
- **Test results.** The place of a failed test is also read from Node 18 to 22. A test command that failed and then passes no longer holds up the end of a turn when its output says nothing that Knox knows.
- **Builds.** An error that a build reports twice is counted once. A build after an edit that did not start, that failed without naming an error, or that was still running no longer counts as passed.
- **Databases of `@database`.** The `options` of a SQL Server count. Tables of the same name in several schemas keep their own columns. A MySQL table may have a dot in its name.
- **`@web`** finds something: the search of the model's provider answers, for models that have one. In 2.x it always failed.
- **Failed checkpoints.** When Knox cannot make the checkpoint of a turn, it tells you. In 2.x this stood only in the log.
- **Answers to the Department.** When an answer in the inbox had no effect, such as a release whose tag exists already, the Department view says why. In 2.x the question just went away. Notices about a specification, a weekly report or an incident no longer send you to the inbox, where nothing was.
- **Terminals.** `^d` ends the input of a command instead of being typed into it, and the end of a long output is kept, not its start.

### Security

- **Folders that you have not trusted.** With Workspace Trust on (`security.workspace.trust.enabled`, off by default as in 2.x), Knox does not run in them. It starts when you trust the folder, without a reload.
- **Rules of a project need your yes.** A line `- always: …` in the `AGENTS.md`, `CLAUDE.md` or `.knoxrules` of a cloned project allowed commands in Edits without a question, and lifted the denial of `git push --force` and the like in both modes. Now the question about a call shows the rule that would allow it, and it counts only after **Allow Rule**. It never lifts a denial. `ask` and `never` count at once, and the rules in `~/.knoxcoder` as before. *Knox: Review Allow Rules of This Project* changes an answer.
- **Rules see through links.** A `never` or `ask` rule, and the protection of `~/.aws` and of files with secrets, also count for a link that leads there. An `always` rule for `docs/**` no longer covers `docs/../src`. On macOS `~/.SSH` is `~/.ssh`, and a command that writes to `$HOME/x` writes outside of the workspace.
- **Hooks in Edits.** The agent asks before it writes a file with hooks, of Knox or of git, because hooks run without a question.
- **Windows.** A rule holds for every spelling of a path or a command: another case, `x.`, `x::$DATA`, `\\?\C:\x`, `rd/s/q`, `git.exe`. Quotes in an argument can no longer start a second command.
- **Builds ask in Edits.** The build and bisect tools ask before they run a command that the model names, or a script of the project such as `make` or `npm run build`. `cargo check`, `go vet` and your own `knoxchat.verifyCommand` run as before. Background agents and the Department, which cannot ask, are refused such builds in Edits.
- **`/cmd` follows the policy.** It runs the command that it writes, but no longer one that your policy denies, nor `mkfs`, `dd if=` and the like. 2.x looked only for `rm -rf`, `sudo` and `cd /`.
- **Tools without a shell.** Git, cscope and the build tools get their arguments directly, so text of a model cannot become a command. A tool cannot read or write outside the workspace through a link.
- **Tools for extensions.** A tool that another extension calls through Knox follows your tool settings, the command policy and the hooks, and asks before it changes something. In 2.x it ran without a question.
- **Messages from extensions.** Through Knox's API an extension can no longer change the config, read chats or memories, or run tools. It also no longer receives the config with its API keys, neither as a message nor as a context provider.
- **Web access.** The address that was checked is the one that is called, also after a redirect. Behind a proxy that looks up names itself, Knox only refuses what is private on this computer's own lookup.
- **Your data is for you alone.** On macOS and Linux other users of the computer can no longer open `~/.knoxcoder` and the logs of Knox. A folder that `KNOX_GLOBAL_DIR` names keeps its rights.
- **Secrets in logs.** The prompt log no longer holds API keys or the values of headers, and the logs of commands and hooks no longer hold known secrets. Old logs are not cleaned: delete them if they may hold a key.
- **`/share`** no longer writes the system prompt into the transcript, with your rules and the memories that fitted. In 2.x it stood there as words of the assistant.
- **Secrets in judgments.** Known secrets are blanked in all that is sent for harness judgments. The text of `knoxchat.jev.enabled` now says what that is, parts of files among it.
- **Secret files.** Checkpoints also leave out `.netrc`, `.git-credentials`, `.pgpass`, `*.ppk`, `id_dsa` and `id_ecdsa`.
- **GitHub Enterprise.** The menu of `@issue` sends the token to your own server only.
- **Databases.** With `encrypt: true` no password goes to a SQL Server that offers no encryption.

### Removed

- **`knoxcoder-tunnel`.** Remote tunnels are not part of KnoxCoder 3.

## [2.3.6] - 2026-12-29

### Added

- **Memory Brain: standing preferences.** A long-term preference you or the assistant stated ("write prose in British English") enters every prompt, whatever the question is about, capped at six memories. A preference about one project stands only in that project, and a memory a tool wrote never stands.
- **Memory Brain: "where did we leave off?".** A question about what happened before, in English or Chinese, brings the project's two most recent other conversations into the prompt, with their summary or the last three messages you sent.
- **Memory Brain: read and recent.** The memory tool can read one memory in full by id or cite, and list the project's latest conversations. A memory of another project, an erased one, and a missing one all answer "not found".
- **Memory Brain: code-aware memories.** A memory that names a workspace file is tied to the definition it names. When that code changed, the memory is shown with a note naming what changed; when the file is gone, the memory is closed. The names code defines become graph entities, and an edge is deleted when the last memory that showed it is forgotten.
- **Memory Brain: found by words it does not contain.** During idle consolidation a model writes the questions each long-term memory answers, and those words are indexed at half weight. The words of questions whose answer cited a memory and was accepted are also linked to it. Retrieval stays local and lexical (no embeddings).
- **Memory Brain: single-valued facts.** A fact about one attribute of one thing (the package manager, the test command) is replaced when a new value is stated, however it is worded. A tool or web page cannot replace a value you stated.
- **Memory Brain: derived memories forget with their source.** An extracted memory records the turn and memories it was derived from and takes the lowest trust among them. Forgetting a source forgets what was derived only from it.
- **Memory Brain: end-to-end eval.** `bench/evalCoding` asks a model each question with and without the memory block and grades the answers by rule. The live run reads a provider, model, and key from the environment and is skipped without them.

### Changed

- **Memory Brain: extraction once a conversation is idle.** Long-term memory is extracted from a whole conversation when it goes quiet, not from the first characters of each turn. What you stated is stored in your words. A fact that names a past start ("since March") is valid from that time. `extract_on_idle = false` restores the per-turn call.
- **Memory Brain: what reaches the prompt.** A memory that holds every term of the question survives the retrieval cut. A recalled turn brings the turn before and after it. A memory over 1,500 characters contributes the passage that answers the question (pins, workflows, and verified recipes stay whole). An entry says when you stated it, since when it holds, and what it is about. Exact-match and association channels are weighed by whether the question names a symbol or asks how or why.
- **Memory Brain: what counts as a helpful memory.** A citation counts only when the answer uses something the memory says. A turn whose checkpoint you restored, or whose message you sent again, gives its cited memories no credit. Before consolidation closes the older of two facts, a model is asked whether they really conflict; an unclear pair waits for review with nothing closed.
- **Memory Brain: project identity.** A project is also known by its repository origin URL, so its memories survive a moved, renamed, or re-cloned folder. Two clones of one repository share one project memory. A folder without an origin is identified by its path as before.

- **Upgrade editor host to VS Code 1.151.1**
  Merged upstream `microsoft/vscode` 1.150.1-1.151.1 editor, workbench, terminal, Git, and Markdown changes while keeping Knox branding, Open VSX gallery, the native TypeScript 7 toolchain, npm, and Knox Agent isolated from upstream AI. Electron stays 43.8.13 (`ms_build_id` 16373930). Built-in js-debug is 1.151.0.

  Editor-side additions from 1.151: a comment glyph context menu, Ctrl+arrow repeat after the Focus and Move Editor Group shortcuts, a Layout target for settings that a named layout may override, an Edit Tab... editor for terminal tab name, icon and color, an outline for custom editors (used by PDF preview), tree views that keep showing the children that loaded when one item fails, a quick fix after `npm audit` in the terminal, middle-click on a Markdown editor link opening in a modal editor (`workbench.editor.openLinksInModalOnMiddleClick`), experimental interactive Mermaid flowchart editing (`markdown-mermaid.interactiveEditing.enabled`), the proposed `extensionLock` and `customEditorOutline` extension APIs, and the 1.151 editor, terminal, Git, and Markdown fixes.

  Not adopted from upstream: Copilot, Chat, Agents window, Agent Host, MCP, sessions and automations, the management modal they use, level-up walkthroughs, experiment and telemetry additions, agent-managed workspace sync in the TypeScript extension, GitHub environment tunnel sharing, and the pnpm changes. The Markdown editor package stays at 0.0.2-130, so its gutter insert actions and toggle commands are not included.

- **knoxos.com.** knox.chat and knoxstudio.ai join knoxos.com on January 1, 2027. The Knox provider, model list, and harness judgments call `https://api.knoxos.com` (same paths, same `sk-` keys), sign-in opens `https://knoxos.com/oauth2/authorize`, and key, transcript, config, and docs links point at knoxos.com. A saved `apiBase` or Jev `baseUrl` that still names `api.knoxstudio.ai` or `api.knox.chat` is sent to `api.knoxos.com` without rewriting `config.yaml`.

### Fixed

- **Linux RPM packaging.** The 1.150 spec always wrote `Recommends:` even when Knox has no recommended RPM packages, so GitHub Actions `rpmbuild` failed (`Empty tag: Recommends:`). The tag is omitted when the list is empty.
- **Terminal pieces the 1.150 merge left behind.** The terminal appearance service that the 1.150 terminal view and tab list ask for was never registered. The tab list was laid out 4px taller than its box, Shift+F10 and the ContextMenu key did not open the tab menu with the appearance rows, a side-bar terminal ignored `modernSideBar.background` under Modern UI, and on Linux a middle press on an inactive split's background went to the active terminal. The matching Windows terminal unit tests pass again.
- **Memory Brain repairs.** Fenced memory text can no longer reach the system prompt, and earlier turns' memory blocks stay where they were shown. A changed fact supersedes the old one, an assistant write never rewrites your statement, reconcile stays inside one project, and deleting a chat erases its turns. Creating a session no longer deletes the turns it already had. Earlier conversations of the project are searchable, and the Frozen tier no longer hides a memory (only an archive does). A credited use restarts the forgetting clock, and consolidation survives restarts and expires TTLs. The Memory Brain switch is honoured on every path.
- **Memory recall on general questions.** One word common in software work ("commit", "changes") no longer recalls a memory on a question with five or more specific terms.

## [2.3.5] - 2026-12-14

### Changed

- **Upgrade editor host to VS Code 1.150.0**
  Merged upstream `microsoft/vscode` 1.149-1.150.0 editor, workbench, terminal, Git, Markdown editor, and Electron 43.8.13 (`ms_build_id` 16141353) changes while keeping Knox branding, Open VSX gallery, the native TypeScript 7 toolchain, npm (not the upstream pnpm switch), and Knox Agent isolated from upstream AI. The npm `electron` package and Knox native rebuild (`KNOX_ELECTRON_VERSION`) now pin 43.8.13 (ABI 148, same as 43.8.10). Built-in js-debug stays 1.140.1.

  Editor-side additions from 1.149-1.150: PDF preview, multi-diff cards (`multiDiffEditor.experimental.variant`), experimental GPU renderer including Windows ClearType (`editor.experimentalGpuAcceleration`), WebAssembly TextMate highlighting (`editor.textMateWebAssembly`), SHA-256 Git object IDs, Wayland keyboard layouts (`keyboard.waylandKeymap`), Modern Color file icons, semantic icon-picker search, duplicate integrated browser tabs, named workbench layouts, and the 1.149-1.150 editor, terminal, Git, and Markdown fixes.

  Not adopted from upstream: Copilot harness, Chat, Agents window, Agent Host, MCP, canvases, sessions window, prompt/skill packs, inline chat, dictation, on-device models, Copilot CLI installer, sandbox/agent telemetry, experiment assignment, the pnpm migration, empty-editor Generate Code / New Chat actions, and related SDKs. KnoxCoder stays on npm and uses its own Knox Agent.

### Fixed

- **Editor tab close button.** Connected editor tabs painted `close-small`, which Knox's icon font does not include, so the control next to the git letter read as a colon. Tabs now use the close (X) glyph at Label 1 (12px) on the filename row, with a 16px hit target, and leave the dirty dot until hover.

- **Auto mode write-then-run.** Auto still prompted Deny / Always / Approve for a terminal command after a file write (`node --check` after creating a file). Write-then-run is no longer a strictAsk in Auto. Edits still denies those commands.

- **Knox chat chrome after 1.150.** The host upgrade put VS Code's trailing Manage gear, Customize Layout, and a chat-icon tab around Knox. The title bar keeps Knox Settings and the sidebar / panel / secondary-side-bar toggles. Knox fills the secondary side bar again without a composite title.

- **In-app update check.** The VS Code 1.148 merge pointed Help > Check for Updates at `github.com/knoxchat/knoxcoder/api/update/...`, which GitHub does not serve, so Squirrel.Mac reported "The server sent an invalid response." Checks read `latest-*.json` from the GitHub Release again.

- **Knox update modal.** Check for Updates uses the centered KnoxCoder dialog (checking, GitHub release notes, error, up to date) instead of the VS Code title-bar tooltip. View Release opens the GitHub Release page.

- **Desktop tunnel compile.** The 1.148 host declared agent-host CLI modules and a tunnel supervisor without those sources. Dangling wiring and unused ahp crates are gone so the tunnel binary builds.

- **Linux desktop CI tree-sitter wasm.** gulp `vscode-linux-*-min` rebuilt elisp, elm, ql, and systemrdl with `tree-sitter-cli@0.27.2`, which downloads a GitHub release binary. Ubuntu 22.04 runners cannot run that binary (`GLIBC_2.39`), and the x64 fetch hit Fastly HTTP 618. Those four `dylink.0` wasm files are now vendored so packaging does not need the CLI.

## [2.3.4] - 2026-12-01

### Added

- **Knox Department (experimental, off by default).** Turns Knox into a small software organisation inside the editor. You are the CEO. Chat in Department mode is the Head of Engineering (it files work and reports back; it does not write code). Standing roles do the work: product manager, architect, engineering manager, tech lead, engineers, QA, security, release, SRE, tech writer, librarian, and scouts. Work moves through tickets. Seats pass typed records (tickets, design records, change requests, reviews, test reports, memos, handoffs, decision requests), not free-text chat. Ticket states, staffing, budgets, merge order, and gate results are code. A step passes only on a build, a test run, LSP diagnostics, or you, never a model's opinion. Off until `knoxchat.org.enabled`. How to use it: [Knox Department](knoxcoder/extensions/knox/docs/org/README.md). Rules: [contract](knoxcoder/extensions/knox/docs/org/contract.md). Bench: [bench.md](knoxcoder/extensions/knox/docs/org/bench.md).
  - **Risk levels.** Rules (not a model) pick L0-L3 from the paths a request touches, its size, new dependencies, public API changes, and security-sensitive code. L0 is today's single-agent turn (no tickets). L1 is ticket, engineer, tech-lead review, QA, land. L2 adds a design note and product-manager acceptance. L3 adds an RFC you approve and a security sign-off.
  - **Department view.** **Knox: Open Department** opens Board (tickets by state, team, owner, risk, budget, checks), Org chart (each seat and whether it is working, waiting, or parked), Inbox (decisions only you can answer), and Ledger (tokens, cost, and time per epic, seat, and model). Ticket detail shows acceptance criteria, timeline, diff, reviews, test report, and spend. Pause / Resume / Continue work from the header, **Knox: Pause Department**, or **Knox: Continue Department Work**. **Knox: Stand Down Department** discards in-flight work.
  - **Composer Department mode.** When the Department is on, the composer popover offers Department mode. Replies from the Head of Engineering link to tickets.
  - **Merge queue and checkpoints.** Changes reach your working tree only through the Release seat, from the merge queue, under a merge mutex. Each landing takes a non-auto workspace checkpoint (which pins Memory Brain) and re-verifies the integrated tree; a red re-verify restores the checkpoint. The author of a change cannot approve it. A review is bound to that change's diff hash; a new diff voids it. High-risk (L3) changes land alone and run the full test command first.
  - **Permissions only narrow.** Seats cannot start other agents or ask you questions (`builtin_task` / `builtin_ask_user` are blocked). A seat's tools are the intersection of its charter, ticket scope, worktree, and your Edits / Auto bar. Command guard, path boundary, `.knoxignore`, hooks, and review mode still apply. No seat writes `.knoxcoder/**` or `.git/**`. The department never edits `org.yaml`; it proposes a diff and you apply it.
  - **Settings > Department.** The tab sits below Rules. It turns the Department on, edits `org.yaml` (limits, checkouts, risk and dependency rules, models, teams, seats), lists role charters, and runs Department commands. It works before the Department is turned on. Presets: `solo`, `standard`, `systems`, `rust` (`knoxchat.org.preset`, default `auto`: systems on kernel or QEMU trees, rust with a root `Cargo.toml`, else standard). Workspace file: `.knoxcoder/org/org.yaml`. State stays on this machine (`~/.knoxcoder/org/` plus shareable `.knoxcoder/org/` in the repo). Custom agents in `.knoxcoder/agents/*.md` can fill engineer seats.
  - **Design, QA, and security.** An L3 ticket gets an RFC before any code (a tech lead writes it, a different architect approves it, you sign off in the inbox). QA runs your test command on the exact diff the tech lead approved; a QA "pass" never turns a red run green. Security review is rule-triggered (L3, security paths, secrets, new dependencies, process execution, `eval`, raw sockets, or your `riskyPaths`). Critical or high findings, a denied license, or a critical or high advisory block the merge whatever verdict the seat gave.
  - **On-call and docs.** If the tree goes red after a landing (or your own build fails and the Department's check reproduces it), SRE bisects recent landings on throwaway copies, reverts only the culprit under a new checkpoint, files a fix ticket, and writes a blameless postmortem. A landing that changes exported API, settings, or commands, or breaks a doc link, files a docs ticket for the Tech Writer.
  - **Roadmap, PRD, GitHub, and several repos.** **Knox: Set Department Goal** drafts a roadmap you adopt in the inbox; while the editor is open and the Department is idle, a 15-minute tick works it. **Knox: Build from PRD** takes a Markdown PRD with numbered requirements (`R1`, `R2`, ...) and ends with a Spec memo that traces each one. `knoxchat.org.gitHosted` (also off by default) mirrors reviewed heads to GitHub pull requests with `gh`; every push is an inbox decision, and the local merge queue still decides what lands. In a multi-root workspace the first folder holds the board; every other folder has its own worktrees, verify command, and queue.
  - **Reorg, hiring, human seats, and audit.** After an epic closes, code may propose an `org.yaml` reorg or a specialist charter; both wait in your inbox. A seat can be held by a person (`holder: human`) for reviews only. **Export Team Bundle** can sign `org.yaml`, roles, and ADRs (imported Department charters land as candidates). The event log can be exported HMAC-signed with secrets redacted; nothing is imported back into the log. Ticket, role, team, and file memory reuse Memory Brain's local lexical channels (sqlite FTS, BM25, trigrams, graph). No embeddings, vector index, or neural rerank.

### Changed

- **npm 11 project config.** Native node-gyp pins (`runtime`, `target`, `disturl`, `ms_build_id`, `build_from_source`) moved from `.npmrc` into `package.json#nativeBuild`. `.npmrc` keeps supported npm keys (`legacy-peer-deps`, `fetch-timeout` instead of `timeout`) and a `node-options --import` hook so install scripts still get `npm_config_*`. Electron and server Node.js version readers follow the same field.

- **Settings > Models Connect on the hovered catalog row.** Connect is no longer a toolbar button. Hover a model and Connect appears on the right of the capability chips (`tools`, `reasoning`, and so on), under the context badges. Leave the row and it hides. Clicking Connect on that row adds that model.

- **Upgrade editor host to VS Code 1.148.0**
  Merged upstream `microsoft/vscode` 1.148.0 editor, workbench, terminal, Git, Markdown editor, and Electron 43.8.10 (`ms_build_id` 16052126) changes while keeping Knox branding, Open VSX gallery, the native TypeScript 7 toolchain, npm (not the upstream pnpm switch), and Knox Agent isolated from upstream AI. The npm `electron` package and Knox native rebuild (`KNOX_ELECTRON_VERSION`) now pin 43.8.10 (ABI 148, same as 43.8.3). Built-in js-debug is 1.140.1.

  Editor-side additions from 1.146-1.148: workspace folder locations, unattended update restart while the screen is locked, hidden-window startup, integrated browser and remote-file handling, empty-editor hint actions (language and Markdown editor, without inline chat), and the 1.148 editor, terminal, Git, and Markdown fixes.

  Not adopted from upstream: Copilot harness, Chat, Agents window, Agent Host, MCP, canvases, sessions window, prompt/skill packs, inline chat, dictation, on-device models, Copilot CLI installer, sandbox/agent telemetry, experiment assignment, the pnpm migration, and related SDKs. KnoxCoder stays on npm and uses its own Knox Agent.

### Fixed

- **Darwin ARM64 minify packaging.** Skip npm `.bin` shims when gulp copies production `node_modules`. Gulp 5 / vinyl-fs 4 `lstat`s those relative links (`../uuid/dist-node/bin/uuid` from `@vscode/deviceid`) from the repo root and failed `package-darwin-arm64` with ENOENT.

- **macOS production signing.** `build/darwin/sign.ts` called undefined `getKeychainPath` after the Electron-version helper merge. Local `build_dmg.sh` uses the login keychain; Azure `buildagent.keychain` is used only when `AGENT_TEMPDIRECTORY` is set.

- **Windows CI `npm ci`.** `build/npm/preinstall.ts` overlays Electron header patches from `build/npm/headers` (moved in 1.148) instead of the removed `gyp/custom-headers` folder.

- **Ubuntu tree-sitter wasm tests.** Grammar rebuilds `npm install --ignore-scripts` `tree-sitter-cli@0.27.2`, then run `install.js` with Node so the native `tree-sitter` binary is downloaded. `npx` under `ignore-scripts` left `cli.js` spawning a missing file.

- **Windows tree-sitter wasm tests.** Grammar fetch runs `node npm-cli.js` (or `npm.cmd` with `shell: true`). Node cannot `spawnSync npm.cmd` without a shell (`EINVAL`). Core tests only fetch html and javascript wasm, which ship prebuilt.

## [2.3.3] - 2026-11-12

### Removed

- **Chat, Edit, Apply, View/Read, and RealTime Search pickers.** Settings > Models no longer assigns a different model per action. The composer model is used for every action.

- **Chat session mode and Ask permission mode.** Knox Agent is Agent-only (plus Cmd+I edit). The permission bar is Edits / Auto. Leftover Chat sessions become Agent; leftover Ask (`default`) becomes Auto. Models without tools still stream a tool-free turn. Checkpoints are the rollback path. `knoxchat.trustedGitRemotes` and the fresh-clone Ask heuristic are gone; `knoxchat.permissionDefault` is `auto` / `edits`.

### Added

- **Harness judgments (Decisions models).** Knox Settings lists Decisions models when the toggle is on: TypeSafe Jev (Knox Chat or OpenRouter) and Google Gemini Decision 1 (`google/gemini-decision-1`, OpenRouter-only). Gemini reads images from the top-level System One `state` array (any `image/*` data URL or public https URL). Settings copy, the status bar chip (Jev or Gemini), and "Show Judgments Log" describe harness judgments rather than Jev alone. Pick the model in Settings or with `knoxchat.jev.model` / YAML `jev.model`.

### Changed

- **One model for every Knox Agent action.** Chat, edit, apply, View/Read, and RealTime Search no longer have separate pickers. The model you choose in the composer is used for the whole turn (including tools and web search). Settings > Models is Add Model only. Connect stamps that model for every action.

- **Add Model in Settings > Models.** The KnoxStudio / OpenRouter catalog (sign-in, search, Connect) no longer overlays chat. Empty model picker, first-run Add Model, and quota "Add API key" open Settings on the Models tab. Connect also selects that model in the composer. The configs hint and Open Config File control under Connect are gone.

- **Compact Settings > Models catalog.** The Models tab drops the page heading, hint, and Add Model title. Provider tabs are compact logo pills, account actions sit on the same toolbar as Connect, and the catalog fills the remaining height so only the model list scrolls.

- **tsrs 0.25.0 with Windows ARM64.** Native TypeScript 7 CLI, gulp compile, and the layers checker use [tsrs](https://github.com/oxc-project/tsrs) `0.25.0-ts7.1.0-beta`, which ships `@tsrs/win32-arm64`. gulp `vscode-win32-arm64-min` typecheck uses tsrs instead of Go `tsc`.

### Fixed

- **Chinese IME in the Knox composer.** Candidate-confirm Enter, empty-box placeholder layout, and stray compositionend no longer cut or submit half-typed CJK input.

- **Reasoning effort None and user-message parts.** An explicit None stays None (JEV no longer bumps it to high). Consecutive user parts are no longer flattened to `[object Object]`.

- **Darwin ARM64 minify packaging.** Pin `@electron/asar` 3.2.1 so gulp `vscode-darwin-arm64-min` can construct `Filesystem` after a 3.4.x hoist.

- **Knox GUI tests after Ask removal.** Local auto-approve in Edits no longer treats file edits as a deny, checkpoint switch/checkout still prompt, and unused `devdata/log` is off the GUI outbound catalog.

- **Settings > Models Connect stays a one-shot per catalog model.** After a model is connected and selected, Connect is inactive so extra clicks cannot add duplicate picker entries.

- **Windows Core tests: project-scoped recall (IMP-25).** FTS5 porter does not support prefix MATCH (`orphan*`), which windows-2022 sqlite3 treats as zero hits. Latin FTS terms are exact tokens, and the orphan-scope regression queries a unique hyphenated token like the other IMP-25 tests.

## [2.3.2] - 2026-11-08

### Added

- **Memory Brain Rev 2 (revised Knox-MS notes 16-25).** Write path, forgetting, calibration, erasure, and a release gate on top of the 2.3.0 rewrite. Retrieval stays local lexical (sqlite FTS, BM25, trigrams, MinHash, graph, tree). No embeddings, vector index, or neural rerank. How to use it: [Memory](knoxcoder/extensions/knox/docs/README.md#memory). Pairing: [knox-memory-checkpoint.md](knoxcoder/extensions/knox/docs/knox-memory-checkpoint.md). Math: [KMS Unlimited Context Theorem](https://docs.knoxstudio.ai/knox-ms-unlimited-formula/). Plan: [memory-impl.md](knoxcoder/extensions/knox/docs/memory-impl.md) (MEM-45 through MEM-80).
  - **Write path.** Every row has provenance `src` (`user` / `assistant` / `tool` / `external`). Tool and external facts are quoted data and cannot supersede a user fact. φ₄ reconcile returns `ADD / UPDATE / SUPERSEDE / MERGE / NOOP` under a per-scope lock. Facts are bitemporal (`valid_*` plus `recorded_at`). Repeat writes are idempotent by content hash. Summary-tree ancestors store Bloom + top-term sketches on insert and split so depth stays `⌈log_b N⌉`.
  - **Forgetting and Value.** `S₀` scales with `I₀`. FSRS is capped (`ρ_max`, `S_max`, `S_min`) and difficulty reverts. Uncited injection adds fractional `ω` to `u`. Near-duplicate MERGE uses 128-permutation MinHash of 3-shingles stored at encode time.
  - **Calibration.** Opt-in ablation probes (2%, lexical judge) and Thompson exploration (5%) log propensity. θ is an isotonic, inverse-propensity `P(helpful)` fit (pool-adjacent-violators), per-scope after 200 injections, else global, else top 20. Sleep refits the ✓ parameter block with holdout rollback. Injected memory is a quoted `[mem:]` user-role block, never the system prompt.
  - **Scope and channels.** Access is this sqlite (fail-closed). Relevance is the project plus user-global `preference` / `workflow`. As-of intent keeps superseded facts for past queries. Candidates are top 50 plus reserved tree-routed leaves (`≤ B·b`). Each channel has a hard cost cap (FTS MATCH 2048, ripgrep 200 ms, PPR `O(1/(αε))`, tree `O(B b log_b N)`). `|G_W| > B` triggers an H→P second hop. `W_mem` has a floor; an impossible window reroutes or errors, never truncates silently.
  - **Archive vs forget.** Archive freezes (reversible, out of default retrieve). Forget / TTL / privacy erases: content-free tombstone, FTS/n-gram/rg postings, graph evidence, ancestor summaries, and snapshot JSON. Health checks five invariants: Budget, Reachability, Losslessness, Freshness (read-your-writes), Erasure. Sleep runs on the 24h timer and when a scope is idle. Frozen postings sit in a slower FTS segment and stay tree-routable. Active is the last 30 minutes of session activity.
  - **Proof gate.** Scale bench publishes `Rec_W` against budgeted gold `G_W(q)`, `ε_Ω` (scope miss), per-tier `ε_S` (4K / 32K / 200K), per-level `ε_B`, and a flat top-k Dilution Lemma baseline. Nightly `N_q = 1e6` requires p95 < 300 ms. LongMemEval / LoCoMo / held-out adapters (env paths, never vendored) plus a synthetic fixture; grader is lexical. Erasure bench plants, forgets, and searches (zero hits). `gateRelease` aggregates recall, accuracy, `H_0.85`, latency, and erasure. Overview shows `ε_Ω` and the five invariant chips.

### Changed

- **Typecheck and emit with tsrs.** Native TypeScript 7 CLI, gulp compile, and the layers checker now run [tsrs](https://github.com/oxc-project/tsrs) (Rust port of TypeScript 7.1) instead of `@typescript/native` (Go `tsc`). `--fast` is on. TypeScript 6 stays for eslint, tsec, and the compiler API.

- **Upgrade editor host to VS Code 1.145.2**
  Merged upstream `microsoft/vscode` 1.145.2 editor, workbench, terminal, Git, Markdown editor, and Electron 43.8.3 (`ms_build_id` 15784459) changes while keeping Knox branding, Open VSX gallery, the native TypeScript 7 toolchain, and Knox Agent isolated from upstream AI. The npm `electron` package and Knox native rebuild (`KNOX_ELECTRON_VERSION`) now pin 43.8.3 as well (ABI 148, same as 43.7.7).

  Editor-side additions from 1.144–1.145.2: `files.exclude` / `search.exclude` `!` exception patterns, Timeline API finalized (`registerWorkspaceTimelineProvider`, `TimelineItem.resourceUri`), Mermaid subgraph titles, media preview moved into the workbench, Windows terminal dialog reparenting, Markdown preview refresh before a hidden panel rebuild, task-system readiness and terminal auto-reply leak fixes, Electron 43.8.3, and the 1.145.2 restricted-event drop.

  Not adopted from upstream: Copilot harness, Chat, Agents window, Agent Host, MCP, canvases, prompt/skill packs, inline chat, dictation, on-device models, Copilot CLI installer, sandbox/agent telemetry, experiment assignment, and related SDKs — KnoxCoder stays slim and uses its own Knox Agent.

- **New-version popup.** When an update is available, KnoxCoder now shows a centered "Update Available" dialog with the new version, the size, the GitHub release notes, and Skip Version / Later / Download & Install. It shows download progress and then installs and restarts without further clicks. Turn it off with `update.showModal`; reopen it from the command palette with "Show Available Update".

### Fixed

- **Retrieve-path table count.** Graph, trigram, semantic, episodic, and ripgrep no longer `COUNT(*)` the store to decide a LIKE scan. Empty FTS is a miss. LIKE is FTS-less only. Search stays `O(log N_q)`.
- **Rec-vs-N scan detector.** With ~13 gold queries, p95 is the max. Growth is gated on p50 so one Windows cold sample is not a table scan. Absolute ceilings stay a leftover-scan tripwire, not a laptop SLO.
- **Memory GUI contracts.** Fusion uses the public tree channel (`searchTreeChannel`). The bulk-forget banner matches Forget copy (`could not be forgotten`).

## [2.3.1] - 2026-11-02

### Changed

- **Conversation History in the title bar.** The History control now sits in the top title bar after Memory and Checkpoint (same 22×22 icon box). Clicking it opens a dedicated History editor with the same search, select, pin, rename, export, delete, and keyboard behavior. Opening a conversation still loads it in Knox chat. The composer toolbar no longer has a History button.
- **History title-bar icon size.** History uses the same contributed icon font as Memory and Checkpoint, sized to sit with those two instead of the smaller built-in history icon.
- **Settings in the title bar.** Settings sits with History, Memory, and Checkpoint. The editor is a General / Tools / Prompts / Rules / Models sidebar. Tools, Prompts, Rules, and Models leave the composer toolbar; permission edits, slash bookmarks, workspace rules, and the model picker still apply to chat. Role titles show in full. Session tabs stay on real chats in one row — New Chat reuses an empty tab so leftover “Chat N” labels no longer wrap over the sidebar.
- **Composer send row.** Hide-panel and transcript scroll buttons sit between New chat and Auto. Gathering context moves onto the agent meter instead of under the input. Model and Send icons match the Memory brain size so the input toolbar stays on one line.
- **README as a product brief.** The repo README states why KnoxCoder exists, how it differs from upstream VS Code, and describes native Knox, Memory Brain, checkpoints, and recipes.

### Fixed

- **History list while the editor stays open.** A new chat turn, rename, delete, or pin now updates the already-open History editor (and the leftover `/history` overlay) the way the original same-store overlay did — including the current-conversation badge and auto-title. Deleting the conversation that is open in chat starts a fresh chat without writing that session back.
- **Send and Cancel during a live turn.** The composer keeps Send and Cancel while a turn is streaming so generation does not look finished mid-stream.
- **Send during Ask User.** A generated question is no longer counted as in-flight, which had blocked submit. Send stays available so answering does not look like a live turn.

## [2.3.0] - 2026-10-31

### Added

- **Memory Brain rewrite (revised Knox-MS theorem).** Stored memory is unbounded (`C_addr` = sessions + facts + recipes, counted once). Each model call is a bounded context (`C_use ≤ W` of the routed model). Success is measured recall of relevant facts, not a bigger inject number. Retrieval stays local lexical (sqlite FTS, BM25, trigrams, rule synonyms, graph, tree) — no embeddings, vector index, or neural rerank. How to use it: [Memory](knoxcoder/extensions/knox/docs/README.md#memory). Pairing: [knox-memory-checkpoint.md](knoxcoder/extensions/knox/docs/knox-memory-checkpoint.md). Math: [KMS Unlimited Context Theorem](https://docs.knoxstudio.ai/knox-ms-unlimited-formula/).
  - **Lossless store.** Age, sleep, and five-tier archive + tombstone instead of DELETE. `builtin_memory` delete / forget / TTL is reversible via audit; command-palette wipe still hard-deletes after tombstones. Summaries are pointer nodes; original `content` stays.
  - **Forgetting, Value, and tiers.** Power-law `R = (1 + F t/S)^(-c)` with category `S₀` (episodic 1d; fact / error_fix / code_pattern 14d; preference / workflow 30d; decision / project_context 60d). Utility `U = (h + κ I₀)/(h + u + κ)`; `Value = R · U`. Default retrieve skips `Value < 0.05` (archive, not delete). Tiers are Active / Hot (`R ≥ 0.9`) / Warm / Cold / Frozen / Deleted from `R` and Value, not clock knobs. FSRS strengthens only on cited+helpful or harmful use; retrieve and inject record `inject_count` and do not raise stability.
  - **Attribution.** Injected semantic, episodic, and recipe hints render `[mem:type:id]` cites. Cited + successful turn increments `h`; a user correction or recipe revert increments `u`. `builtin_memory` `attribute` `{ id, helpful }` writes the same log. Recipe replay and cited hints share `brain_attribution`. Sleep refits channel weights `w_s` and copies calibrated `θ` into the live retrieval threshold.
  - **Four-channel RRF.** Fusion is reciprocal rank fusion (`k₀=60`) over lexical (BM25-then-trigram + synonyms), ripgrep (memory corpus + `.knoxignore`-allowed project files), hub-damped Personalized PageRank (`α=0.15`, no entity cap), and summary-tree beam (`b=8`, `B=4`; silent until ≥ 8 leaves). Score is `rel · (1+η_U U) · (1+η_R R)`; importance and recency cannot resurrect `rel=0`. Top 50 fused candidates, then `θ=0.35`. Graph aliases merge (`TS` / `TypeScript`); superseded and expired facts stay out of the default call.
  - **Inject against the routed window.** `W` and `W_out` follow the routed model (never the leftover 10M storage ceiling). `W_mem` is the remainder after system, goal, recent turns, and output, capped locally at 4096. Sources compete with budgeted submodular selection (`λ=0.5`) and a start/end sandwich. Overflow injects a session/tree node and drops raw old turns from that call only; originals stay retrievable. Sensory buffer (M₁) flushes at the turn boundary; working memory (M₂) lasts the call/session — 250ms / 30s / 30K are no longer Knox-MS spec.
  - **Recipes as M₅, checkpoints as pointers.** Live recipes (or their linked workflow row, once) count in `C_addr`. Recall is FTS + fingerprint + `memory_id`, not a cap-1000 list. Eviction uses theorem `Value` (workflow `S₀=30d`); the 256MB blob pin stays a disk budget. Knowledge rewind snapshots are v3 (recipes, steps, outcomes, supersessions, attribution, summary tree) and relink a dangling `memory_id`. Workspace capture/pin upserts an episodic `checkpoint_id=…` leaf; restore does not dump snapshot JSON into the prompt. Leftover `brain_procedures` yield when a live recipe shares the fingerprint. Recipes stay **off by default**.
  - **Measured recall.** Scale bench publishes Rec, `|C(q)|`, and latency at `N ∈ {1e3, 1e4, 1e5}` with project scope so `N_q = σ N`. Horizon bench publishes `H_0.85`. Each run records `σ`, `ε_B`, `ε_S` (`ε_B = n/a — flat FTS` when the tree is silent; that is not a proof). `npm run mc:self-improve` reports Rec vs N, `ε_S`, false-inject, attribution coverage, and recipe `wrongApplyRate`; `proposeThresholds` fits `θ` and `w_s`; git history is `commitChurn`. Overview shows `C_addr`, `C_use ≤ W`, rolling Rec, and `H_0.85` / `σ` / `ε_*` when published.

### Changed

- **Memory Overview Addressable Memory.** The card is a stored-vs-window hero (`C_addr` vs `C_use / W`) with Rec / `H_0.85` / `σ` / `ε_*` chips, stored vs buffer layer bars, and an age-mix stack — not three equal tiles and a flat M₁–M₅ dump.
- **Memory Settings.** Collapsed **Revised theorem** group exposes the live parameter table (power-law F/c, FSRS, RRF, channel weights, `W_mem`, tree beam). Opening a pre-rewrite `brain.sqlite` adds theorem columns plus `brain_summary_tree` and `brain_attribution`; older readers still open. Ebbinghaus access-boost keys stay as unused leftover.
- **Memory Brain disk default 1 GiB.** `knoxchat.memoryBrain.maxBytes` (and `KNOX_BRAIN_MAX_BYTES`) default to 1 GiB, was 256 MB. Overview health, capacity score, and growth forecast (`days_until_cap`) use that valve. Tiers stay R/Value (`R >= 0.9` is hot); leftover `max_hot_memories=500` is unused, like the old clock knobs. Settings marks Max Hot Memories leftover.
- **Chat recipe chrome.** Chat no longer shows a capture toast (Saved as candidate / Don't save / Memory → Recipes) or a “No verified recipe reused this turn” banner. Save and refuse stay on **Memory → Recipes**; chat still shows a card when a verified recipe is actually reused, previewed, or hinted.

### Fixed

- **Pre-turn ripgrep corpus scan.** The memory ripgrep channel dumped up to 12k recent Ω(q) rows to a temp file on every turn (an O(N_q) leftover, against Search(q) = O(log N_q)). Rec-vs-N pre-turn p95 on GitHub Actions was ~1.5 s (budget 750 ms). Corpus search now MATCH-then-JOIN Ω(q) for exact / regex / identifier needles and runs bundled rg on that hit list; conversational BM25 terms stay on the lexical channel.
- **Rec-vs-N leftover latency gate.** The 750 ms p95 ceiling was a laptop `searchSemantic` SLO and failed GHA windows-2022 (~1.1 s p95) while Rec and the theorem floor held. The gate now catches an O(N) scan (p95/max ceilings plus growth vs N), not a machine-specific turn time.
- **Jev status bar.** The editor status bar Jev chip is hidden while Jev harness judgments are off (Knox Settings toggle, YAML `jev.enabled`, or `knoxchat.jev.enabled`). It used to stay visible because it only read the VS Code setting, which stays on by default after the GUI toggle writes shared config.
- **False Critical on large brains.** Overview treated every sqlite `tier='hot'` row as a 500-cap overflow and any file over 100 MB as a problem, so a ~150 MB brain with tens of thousands of never-reclassified turns looked Critical with grade A. Inserts classify from R/Value; Refresh/Consolidate recompute stale labels; heal no longer force-demotes by recency. The 0-1 health score is shown as 0-100.
- **Dangling summary-tree leaves after disk reclaim.** When `max_bytes` dropped original rows, tree pointers stayed (Losslessness). Health, consolidate, and heal prune them. Under the cap, forgotten tombstones stay reversible; reclaim is oldest-first.
- **Project-scope lexical recall.** FTS JOIN-filters to this project's sessions and retries MATCH when tombstones filled the first window, so live in-scope rows are not dropped.
- **Mismatch scar after the 7-day demote.** The leftover 0.15 penalty no longer applies once `mismatch_until` has passed (it was about 10x one RRF channel).
- **Sleep and inject leftovers.** Distill skips tombstones. LIKE fallback skips `Value < θ_arch`. φ₅ still links the summary tree when a turn extracted no new facts. Recipe capture uses project session ids for scope.
- **Pinning an editor.** Transcript resize waits a frame so pinning a message does not trip ResizeObserver.

### Removed

- **`C_effective` as the capacity headline.** Overview no longer publishes `Σ |Mᵢ|/rᵢ` as unlimited context. Sensory buffer, working memory, graph entity count, and checkpoint blob bytes are not `C_addr`. Retrieve-time importance (`I`), Ebbinghaus access boosts, and the leftover 0.6 additive admission floor no longer score or admit rows — inject stays on calibrated `θ` and W-derived `W_mem`.

## [2.2.4] - 2026-10-30

### Added

- **Recipes as reusable procedures (experimental, still off by default).** Verified work can now be a family of variants with slots (component name, path, package), not only a byte-identical snapshot. The Recipes tab is an inspector: search, filter, family grouping, inline preview, rename/pin/notes, and promote to all projects with consent. Chat can `@recipe` attach a procedure. `builtin_recipe` lists, previews, and applies (apply still uses the ask card and the same replayer). Sleep can draft family-slot merges for you to approve; it never auto-merges variants. Health reports (`npm run mc:self-improve`) include recipe counts, capture skips, quarantines, and wrong-reuse. How to use it: [recipes.md](knoxcoder/extensions/knox/docs/recipes.md).
- **`builtin_delete_file`.** Delete one workspace file through the normal tool path (permissions, review mode, turn checkpoint). Directories, parent traversal, and secret files (`.env`, keys, certs) are refused. Recipes can capture and replay deletes this way.
- **Checkpoint SCM.** Knox Checkpoint can now do the local-SCM jobs that used to stop at labeled snapshots. Still git-independent (no remotes, push/pull, or LFS). Graph, palette, and `builtin_workspace_checkpoint` cover each action; restore-class actions still ask. How to use it: [Checkpoints](knoxcoder/extensions/knox/docs/README.md#checkpoints).
  - **Stash.** Park dirty files on a sidecar stack and restore the current line’s head. Pop three-way-applies; overlap leaves the tree unchanged. Graph shows an “N stashed” chip.
  - **Checkout.** Switching a branch writes that line’s head. Dirty files auto-stash (`knox.checkpoints.autoStashOnCheckout`, default on) or the switch is refused. Checking out a non-head node is detached (`detachedFrom`).
  - **Rename and copy.** `mv a.ts b.ts` is one renamed file, not delete+add. Diff shows `renamed` / `copied`; file history follows the old path.
  - **Cherry-pick.** Apply one turn’s delta onto the current line. Already-present changes are a no-op; conflicts wait for continue/abort.
  - **Revert.** Undo one turn and keep later work. Restore still rewinds. Merge checkpoints need an explicit `mainline`.
  - **Merge continue / abort.** Overlapping hashes try a line-level three-way; leftovers get `<<<<<<<` markers. Continue writes the merge (or cherry-pick / revert) node; abort restores the pre-merge tree.
  - **Blame.** Editor gutter and hover attribute each line to the newest introducing checkpoint (rename-follow). `knox.checkpoints.blame` (default on) annotates when the graph is open. Binary files unsupported.
  - **Worktrees.** Reconstruct a snapshot under `~/.knoxcoder/worktrees/…` (cap 4). Destinations inside the project are refused.
  - **Bisect.** Binary-search a known-good / known-bad range in an isolated worktree. `bisect_run` uses exit 0 = good, 1–127 = bad, 125 = skip.
  - **Portable patches.** Export a turn as a unified diff (`X-Knox-Checkpoint` trailer). Apply uses the cherry-pick three-way and tags the result `patch`. Bundles still clone a full tree.

### Changed

- **Recipe capture and replay.** Capture records safe terminal commands, language/framework checks, and deletes; it ignores lockfiles/`dist/` noise and still diffs against the turn-start checkpoint when soul history overflows. Replay fills slots from the new message, open editors, and @-mentions, asks when a slot is empty, and can compose two disjoint verified recipes in sequence. Adapt remains previewed; extra files in an adapt patch stay off until you check them.
- **Recipe matching.** Jaccard plus file/buffer overlap and linked workflow memories. Zero shared tokens still cannot match (no embeddings). A reverted recipe is quarantined. Default reuse stays **off**; Automatic still auto-applies only a byte-identical clean replay.
- **Recipes tab and chat preview.** Replay listings render as markdown (file list, highlighted commands, unified diffs) instead of a raw dump. Recipe cards have a chevron to expand or collapse the inspector.
- **Checkpoint branch switch checks out files.** Graph / palette / agent `switch_branch` default to a hard checkout of that line’s head (pointer-only stays available for internal bookkeeping).

### Fixed

- **Recipes preview overflow.** Long paths, commands, and diffs wrap inside the ask card instead of crossing the rounded edge.
- **Recipe precondition labels.** `clean_paths` shows as “No uncommitted changes” instead of a raw i18n key.
- **Older brain recipe tables.** Opening a pre-family `brain.sqlite` adds `family_id` / `slot_values` / `pinned` / `notes` before indexes that name those columns, so migrate can finish.
- **Floating sent prompt edit.** Clicking the top floating or pinned prompt opens the history editor immediately so you can type without a second click.
- **Scroll to top.** The button stays enabled while older messages are still lazy-loaded, walks earlier windows, and only disables at the first message.
- **Windows worktree reconstruct keys.** Checkpoint reconstruct keys stay posix so Windows worktrees and KN-375/382 contracts pass.

### Security

- Recipe deletes, slot substitution, adapt patches, and command steps stay on `callTool` with path, secret, and command guards. Imported skills and bundles start as `candidate` and are never auto-replayed. Recipes remain off until you turn on `knoxchat.recipes.enabled`.

## [2.2.3] - 2026-10-26

### Fixed

- **Windows terminal error 193.** `.cmd`/`.bat` shells are launched through `cmd.exe` instead of `CreateProcess`. The failure message now explains architecture mismatch. Windows packaging always ships the target-arch `conpty.dll` / `OpenConsole.exe`. GitHub Actions inspect PE machine types and spawn a live ConPTY under Electron-as-Node; `start()` waits for the deferred pid.
- **Windows terminal size-to-content scrollbar.** Toggling horizontal scroll no longer throws on xterm 6 wrap flags after resize.
- **Auto-update stays on KnoxCoder GitHub releases.** Clients refuse `update.code.visualstudio.com` and `microsoft/vscode` package URLs. The Update feeds workflow probes live `latest-*.json` on [knoxchat/knoxcoder](https://github.com/knoxchat/knoxcoder).

### Changed

- **Upgrade editor host to VS Code 1.143.1**
  Merged upstream `microsoft/vscode` 1.143.1 editor, workbench, terminal, Git, Markdown editor, and Electron 43.7.7 (`ms_build_id` 15743441) changes while keeping Knox branding, Open VSX gallery, the native TypeScript 7 toolchain, and Knox Agent isolated from upstream AI.

  Editor-side additions from 1.142–1.143: diagnostic highlight limit 500→5,000, `editor.occurrencesHighlightFromAllProviders`, Markdown editor paste-image / rename-links / outline / copy-code-block, experimental multi-diff file list, custom text editor navigation, ZIP progress, and js-debug 1.140.0.

  Not adopted from upstream: Copilot harness, Chat, Agents window, Agent Host, MCP, canvases, prompt/skill packs, inline chat, dictation, on-device models, Copilot CLI installer, sandbox/agent telemetry, experiment assignment, and related SDKs — KnoxCoder stays slim and uses its own Knox Agent.

## [2.2.2] - 2026-10-24

### Added

- **Memory write and correction (T1, T2).** A chat that states a preference or decision now lands on the Memories tab without the user saying “we decided”. Short prefs (`always use bun`) and `remember …` skip the filler gates; filler still stores nothing. Memories tab **Create** / **Edit** / **Not relevant**, plus composer **Remember**, store a fact, preference, or decision with no model or tool call.
- **Paraphrase recall without embeddings (T6, T12).** Rule-based enhanced semantic is on by default. Synonym groups cover invoice/tax → money/cents, icon-only → a11y, and settings-card → design-system; the longest matching phrase wins. Memories rows and Overview show why a row was injected last turn (`injected last turn · lexical: jwt`). No vector DB, embedding index, or neural rerank.
- **Recipes on-ramp (T5, T13).** After a green mutating turn, chat shows a dismissible toast (saved as candidate, or the skip reason) with a Memory → Recipes link. Recipes tab **Preview** / **Replay** reuse the ask card + Undo; **Verify**, **Restore**, and **Save as project|global skill** work from the tab; source checkpoint chips open that node on the Checkpoint Graph. Obvious path/identifier slots fill from the user message. Recipes stay off by default (`knoxchat.recipes.enabled`); product replay stays exact + ask.
- **Sessions as context (T9).** The Sessions tab can delete a session or **Use as context**, which pins that session’s summary and top semantic rows into the next inject (no new store).
- **Checkpoint branches on the agent tool (T10).** `builtin_workspace_checkpoint` `list` shows `label=` and `branch=`; `create_branch` forks an engine line (not git). Restore and delete still prompt.

### Changed

- **Memory Settings (T9).** Product Settings keep on/off, scope, auto-extract, recipes, enhanced semantic, and inject cap. λ / fusion / budget / compression / mode multipliers sit behind collapsed **Expert retrieval** with reset-to-defaults.
- **Smart checkpoints match the engine (T10).** Create no longer silently stops at 50; retention is the engine’s (`knox.checkpoints.maxCheckpoints`, default 1000) plus pins. File cap is 5 MB (was 100 KB); oversized files log `too_large`. The unused `knox.checkpoints.smart.maxCheckpoints` key is deprecated.
- **One labeled restore point per agent turn (T4).** A pre-risky snapshot is adopted as that turn’s checkpoint. File-threshold auto is skipped while the turn is active. Auto undo snapshots the dirty workspace as the redo target.
- **Plan tool.** `create` can draft concrete steps from the user request when `steps` is omitted; `complete` / `skip` default to the current step. Repeating `{action:complete}` is not treated as a doom loop.
- **Streaming chat chrome.** Thinking and Loading stay on the agent meter, not the composer toolbar. Streaming thinking collapses to a compact chip so tool cards stay in view. Terminal cards cap at five lines so long output scrolls instead of eating the chat.

### Fixed

- **Journaled Restore All (T3, T7).** GUI Restore All, skip-confirm, and the agent `restore` tool go through journaled `restoreCheckpoint` (backup + journal + rollback). Extra files are unchecked checkboxes plus an explicit “also remove files not in this checkpoint” control (default off). Restore Selected only writes checked paths. A failed restore sets an error and keeps the dialog open.
- **Auto undo (T4).** Undo restores the checkpoint before the last edit (`[A,B]` + dirty workspace → undo A, redo the pre-undo snapshot).
- **Checkpoint skipUnchanged (T11).** Content-only snapshots hash with SHA-256 (`hashBlobBytes`), so unchanged files match the live index instead of looking dirty.
- **Streaming chat.** Auto-scroll pauses on the first upward wheel so a live reply cannot yank the view. Streaming replies can be selected and copied. Click-to-edit on the floating sent prompt works during streaming.
- **Git tools without a repo.** Fail immediately when `vscode.git` finds no repo instead of a 20s HEAD poll and subprocess stack dumps that looked like a crash.

### Removed

- `knox.checkpoints.auto.checkpointAfterAI` and the unused `onAIOperationComplete` path (the setting did nothing).
- Empty checkpoint “contextual assistance” stubs and their messenger handlers.

### Security

- **`builtin_memory` product actions only (T8).** The agent tool can only `store` / `recall` / `search` / `delete` / `build_context` / `pin` / `unpin`. Admin actions (`heal`, `export`, `run_pipeline`, …) return an error and do not run. Child/soul `readonlyMemory` stays a second write gate.

## [2.2.1] - 2026-10-20

### Added

- **Agent accessibility (K-102).** Skip-to-composer control, landmarks, a live transcript region, and named permission cards, jobs, checkpoints, and recipe preview. Built-in One Dark, Light+, and high-contrast palettes are contrast-checked in CI. A dedicated VoiceOver/NVDA session is still a human check.
- **Host soak (K-101).** `eval/hostSoak.test.ts` runs 1000 `runChatTurn`s through `callTool`, checkpoints, and event fold. The native GUI folds 40 shared-loop turns without unbounded DOM growth. Neither is a real VS Code window soak.

### Changed

- **Tool ports (K-084 stretch).** File, shell, search, git, terminal, and composite tools use `ToolExtras` ports (`fs` / `proc` / `search` / `git` / `term` / `editor`) instead of calling the full IDE. Core still takes a concrete IDE for diagnostics, DAP, checkpoints, secrets, LSP, and repo map. A messenger-only Core is not done.
- Recipe preview (MC-90) now shows on an empty transcript, with Apply / Skip and the latency line.

### Fixed

- **Auto-update (version detect + download).** Packaged builds read `latest-<platform>-<arch>.json` from GitHub Releases (`/releases/latest/download/…`) and compare that `productVersion` with the running app, so 2.2.0 detects 2.2.1 without the GitHub API rate limit. “Download Update” opens the installer/archive, not the generic releases page. Feed URLs use `v<version>` even when CI was started with **Run workflow** (they previously pointed at `v{run}-build.{attempt}` and 404’d). Windows verifies `sha256hash` from the same JSON. A missing feed still falls back to `/releases/latest`.
- Hover-only chrome (terminal copy command, tool-args toggle, unnamed switches) now has accessible names.
- Checkpoint list search and the jobs “clear finished” control are labelled for screen readers.

## [2.2.0] - 2026-10-18

### Added

- **Knox Agent 2.2 product path.** Sidebar Agent now uses the same loop safeguards as eval: oracle-hold after a red `make` / `cargo test` / `npm test`, auto-context on submit, a workspace card for Node/Python/Go/CMake (not only kernel/Cargo), and a Turn Context block (open files, git porcelain, diagnostics). Plan mode is a composer toggle (read-only explore until **Execute plan**). Composer **Run in background** and **Knox: Background Agents: Start** run `runChatTurn` in a seeded worktree (cap 2). Child subagent steps stream into the jobs panel.
- **Live eval (manual).** After Knox OAuth sign-in, `cd extensions/knox && npm run test:live` compares the loop vs GUI path on Node tasks plus mini-c and mini-rust. No `KNOX_API_KEY`. Nightly CI stays scripted.

### Changed

- Default core tools with deferral include git status/diff. `builtin_lsp` is promoted on classified workspaces (node/python/go/cargo/editor/cmake) and systems, not on unknown trees. Composite tools stay off unless `knoxchat.enableCompositeTools`. Custom agents load from `.knoxcoder/agents` and `~/.knoxcoder/agents` only. Recipes still off by default; sleep now runs the 200-recipe budget and purges old retired rows. Memory Brain FTS indexes overlapping CJK bigrams so Chinese queries match sqlite, not embeddings.

### Fixed

- **Agent file-edit tool calls recover more often.** `builtin_edit_file` accepts `search`/`replace`, `oldString`/`newString`, `old_str`/`new_str`, and line-array values in `edits[]`, and skips a truncated trailing entry instead of failing the whole call (`edits[12] needs string old_string…`). Omitting `new_string` deletes `old_string` instead of reporting a missing `old_string`. Matching now ignores markdown line wrapping, so a unique paragraph still applies when the model broke lines differently than the file. JSON arguments with raw newlines or unescaped quotes inside markdown still parse. `builtin_apply_patch` now matches hunks with indent drift, wrap drift, partial first/last lines, stale context (git-style fuzz), unique deleted-line fallbacks, and unified-diff `---`/`+++` wrappers, and lists closest lines when a hunk still misses.

### Removed

- Empty-chat **Try** sample prompt chips in Knox Agent (truncated, unused starter tips).

## [2.1.3] - 2026-10-18

### Added

- **CheckPoint +N/−N on chat file-edit cards.** Streaming file-modification cards show green `+N` and red `−N` counted with Knox CheckPoint line delta on the tool edit, not git unified diffs.

### Changed

- **Reuse verified work** moved from Knox Agent Settings to **Memory → Settings**, next to the Recipes tab. Agent Settings stays for global agent knobs.
- **Write tools retry less.** Fuzzy matching, no-op skips, and overwrite-on-create cut retry loops on file edits. The task plan is the work order: the current step auto-advances and the turn holds until remaining is 0.
- Jev harness judgments go through OpenRouter System One when the selected model is OpenRouter (KnoxStudio-only `/v1/systemone` left OpenRouter sessions without Jev).
- Linux native modules are built with Clang 15 instead of the flaky GCC 13 PPA.
- Smaller desktop app: one shared mermaid webview, leftover Knox GUI and Electron-only `dist/browser` copies omitted.

### Fixed

- Recipe capture no longer races turn end: soul events and turn marks are awaited so a verified edit is visible to capture. The Memory Recipes tab shows why an empty list was skipped; repeating a chat is not enough.
- Electron unit tests load under Mocha 12 and glob 13 (the Knox GUI job never reached the tests).

### Removed

- The post-turn files-changed card that appeared after every finished Knox conversation.
- The inaccurate tokens-per-second rate from the Knox agent meter.
- Unused Microsoft authentication and Azure wiring. KnoxCoder uses GitHub OAuth; Electron stays on 43.7.7.

## [2.1.2] - 2026-10-13

### Added

- **Recipes (experimental, off by default).** Knox can save verified work and reuse it: exact replay with no model call, a preview card with Apply / Skip when `knoxchat.recipes.autoReplay` is `ask`, automatic rollback when the re-run check fails, quarantine when you undo a replay, and "Save as skill" for recipes replayed cleanly 3 times. With `knoxchat.selfImprove.enabled`, the memory sleep cycle also stores `error_fix` memories and merges duplicate recipes. See `extensions/knox/docs/recipes.md`.
- **Recipes UI.** A Recipes tab on the Memory page (status, uses, reverts, source checkpoints, quarantine and retire), a "Reuse verified work" card on the Settings page for the three recipe switches, and tokens saved, model calls avoided and wrong-reuse rate on the Checkpoint Dashboard.

- **Recipe adapt mode.** When a saved recipe needs small changes, one model call returns only a patch. You see the preview first, and Knox can fork a `what-if/*` checkpoint branch before applying so you can compare it with a model-written result.
- **Share recipes with checkpoint bundles.** Sharing a bundle asks whether to include your verified recipes (command-free ones only). Importing a bundle stores its recipes as candidates; they are never replayed until verified on your machine.
- **Self-improvement reports (off by default).** `npm run mc:self-improve` analyses repeated failures, reverts and project health and writes a report; issue drafts are scrubbed of secrets and home paths, and `gh` is only called after you confirm. `npm run mc:gate` blocks changes that regress the memory bench, and CI runs it.
- **Better checkpoint labels.** Each turn's checkpoint gets a short label and its original request, shown in the Checkpoint Graph and searchable.

### Changed

- Memory recall injects fewer unrelated memories (false-inject rate 0.333 to 0) and weighs memories by whether they preceded verified or reverted turns; a newer decision or preference now supersedes a contradicting older one.
- Recipes: listing recipes at turn start now uses two database queries instead of one per recipe, and the precondition check reads each root file once and asks git once for all touched paths. Measured by a 1000-turn soak and a 500,000-file tree test; numbers are in `docs/known-issues.md`.

### Fixed

- Settings, History and other Knox Agent overlays no longer jump back to the top a few seconds after you scroll; Config, Memory and checkpoint pages, and attached panels such as git diff and jobs, keep their scroll across GUI rebuilds.

### Security

- Recipe replay review: replay, preview and "Save as skill" now refuse a recipe from another project, and the check command that runs after a replay goes through the same network and secret filter as replayed commands.

## [2.1.1] - 2026-10-08

### Changed

- **Upgrade editor host to VS Code 1.141.0**
  Merged upstream `microsoft/vscode` 1.141.0 editor, workbench, terminal, Git, and Electron 43.7.7 changes while keeping Knox branding, Open VSX gallery, the native TypeScript 7 toolchain, and Knox Agent isolated from upstream AI.

  Editor-side additions from 1.139–1.141: word wrap indicators, smarter bracket auto-closing, spreading block paste, `editor.selectedTextMatchMode`, sharper macOS terminal font rendering, frosted-glass overlays and connected/pill editor tabs in Modern UI, compact layout density, GitHub Enterprise `github-enterprise.uris` (multiple instances), plus memory-leak and Electron 43 fixes.

  Not adopted from upstream: Copilot, Chat, Agents window, Agent Host, MCP, prompt/skill packs, inline chat, dictation, sandbox/agent telemetry, experiment assignment, and related SDKs — KnoxCoder stays slim and uses its own Knox Agent.

### Fixed

- Turn summary no longer shows duplicate token and duration chips; the meter prefers provider-reported usage when it is present.
- History rename mounts from widget state (a store-only patch was treated as input-only, so the rename field never appeared).
- Pending GUI requests are disposed with the messenger so unmounting the rename field no longer leaks.
- Background job logs keep following the latest output unless the user scrolls away.
- Composer mention chips stay on the same line as surrounding text.
- Linux packaging retries `dpkg-shlibdeps` downloads so a GitHub 429 HTML page is not executed as Perl.

### Removed

- Azure Pipelines product builds. Linux and Windows apps are built with GitHub Actions; macOS is built and signed with `./build_dmg.sh`.

## [2.1.0] - 2026-10-07

### Added

- **Knox: Open Knox Settings** shows a grouped picker (editor assist, agent, verification, memory, network, checkpoints) before opening the filtered Settings UI. Removed keys `knoxchat.sandbox` and `knoxchat.sharedLoop` stay as deprecated no-ops so old `settings.json` still loads.
- **Knox: Copy Session Share Link** copies a local `knoxcoder://vscode.knox/session/import?path=` URI; `/share` prints the same link. Opening it imports that Markdown transcript. Nothing is uploaded.
- Local config registry: `uses: owner/package` in `config.yaml` loads `~/.knoxcoder/registry/owner/package.yaml` (or `package@version.yaml`). Remote fetch is refused.
- Compaction quality eval: a long scripted session is compacted and the original `src/add.ts` edit still lands (`eval/compactionQuality.test.ts`).

- In-editor assist (no completion model): CodeLens on empty files, stub functions, TODO/FIXME comments and error diagnostics runs a reviewable edit; `Cmd/Ctrl+I` with no selection scopes to the stub/TODO under the cursor; after Accept, Knox can offer one related edit (once, never while typing). Settings `knoxchat.editAssist.codeLens` and `knoxchat.editAssist.nextEdit`.
- Custom agents from the command palette (list and create `.knoxcoder/agents/*.md`).
- **Knox: Import Session Transcript** restores a `/share` or Markdown-export transcript as a new session (text only, redacted).
- Multi-root workspaces: the workspace folder that owns the active editor file is now the primary root (`getWorkspaceDirs()[0]`) used for shell cwd, git, builds, relative paths, shadow workspace and checkpoint commands; other folders stay reachable via search and absolute paths. The system prompt names the roots when there is more than one. Each root's `AGENTS.md` / `.knoxrules`, `.knoxcoder/hooks.json` (hooks run with that root as `cwd`), and `.knoxcoder/agents` are loaded; glob with no path walks every root.
- Nested `.knoxignore` is honored by `exact_search`, glob and directory walks (patterns apply under that directory, not the workspace root).
- Post-edit oracle also detects Maven, Gradle, Zig and .NET projects, and looks at every workspace root (not only the primary folder).

### Large repo, 500k files (partial)

- **Test:** the opt-in test is `tools/largeRepo.test.ts`, run with `KNOX_LARGE_REPO_FILES=500000` (synthetic monorepo, no git; writes a few GB of tiny files, about 1 minute on a laptop).
- **Results:** it passes on 500k files. `exact_search` took about 11 s, a narrow `glob` 15 ms, and a whole-workspace `glob` stopped at its 100k walk cap in 0.7 s. At that cap it reports only 98.5k of the 500k files, by design.
- **Repo map:** a cold paths-only map takes about 1.5 s, a cold map with signatures about 1.2 s, a cached one about 1.1 s (the walk and stat pass still run), and zooming into one package with `path` about 25 ms. The map is built from the first 100k files the walk returns, so on a repo this size use `path` to reach the rest.
- **Bug fixed:** `exact_search` did not skip `node_modules` when no `.gitignore` listed it, so the 500k run returned only vendored hits. It now skips `node_modules` like `glob` does, unless the path or `fileGlob` points into it.
- **Bug fixed:** `pruneLinesFromTop` / `pruneLinesFromBottom` drifted over budget on long inputs (a 100k-line list pruned to 50k tokens came back at 88k) because each removed line's rounded-up count was subtracted while its newline was ignored. The repo map overshot its token budget by about 13% on the 500k run; it now stays within it. The same helpers trim the prefix and suffix of inline edit prompts.

### Changed

- Retired model names are gone from the product. The OpenAI and Anthropic "Add model" lists now offer GPT-6.1 Sol, GPT-6 Luna, Claude Sonnet 5.5, Claude Opus 5.5 and Claude Haiku 4.5 (they offered GPT-4o, GPT-4 Turbo, GPT-3.5 and Claude 3 / 3.5); the KnoxStudio and OpenRouter defaults and the OpenRouter offline fallback list use current KnoxStudio catalog models. Defaults for new models, the static context-length and token-limit table, the vision-name list, and the pricing fallback table (`modelPricing.json`, seeded from the live `/v1/models` prices) were updated to match. `KnoxChat` no longer defaults to `qwen/qwen3-coder`, which is not in the catalog. Models you already added keep working; live catalog metadata still wins over these static fallbacks.

### Fixed

- Reasoning effort now follows the OpenRouter / KnoxStudio parameter docs. The default effort list is the documented `reasoning_effort` enum (`none`, `minimal`, `low`, `medium`, `high`, `xhigh`); `max` was in it but is not a `reasoning_effort` value. Requests send only documented values: a selected `max` (offered by models that advertise it) goes out as `reasoning_effort: "xhigh"` plus `verbosity: "max"`, and an unknown value is dropped instead of being forwarded and rejected. The chat API is used, not the Responses API, so its four-level table (`minimal`, `low`, `medium`, `high`) does not apply.
- Anthropic image attachments: images were always sent as `image/jpeg`, so PNG screenshots and pasted PNGs were rejected. The media type now follows the image (JPEG, PNG, GIF, WebP) and http(s) image URLs are sent as URL sources.
- `exact_search` no longer returns `node_modules` hits in folders whose `.gitignore` does not list it (non-git folders, unpacked archives). Pass a path or `fileGlob` inside `node_modules` to search it on purpose.
- Light themes: text in the brand teal and the red/green/orange status colours was 2.3-3.5:1 on white; it now meets 4.5:1.
- Keyboard: activity steps, input code-block headers, job titles, search-result lines and checkpoint analysis cards can be focused and activated with Enter or Space.
- Nested `AGENTS.md` in a multi-root window is resolved from the open file's folder, not by joining the same relative path onto every root.
- Workspace hooks, agents and prompts read `.knoxcoder/` only. Missing `config.yaml` / `hooks.json` are skipped without logging ENOENT.
- `/share` redacts API keys and other secrets in the exported transcript (same rules as GUI Markdown export).
- Checkpoint compare uses Myers line-diff so large files no longer render as a full add/delete.
- Windows packages now ship node-pty ConPTY binaries (`conpty.dll` / `OpenConsole.exe`) so the integrated terminal can launch.
- Unlabeled streaming fences get a language from a prefix sniff so they color while the block is still open.

### Removed

- Unused host `toolCallValidation` helpers. Missing tool arguments are still rejected in core tool middleware.
- The Custom Agents tree that split the Knox chat container below the composer. List and create stay in the command palette.
- Solid fill on the composer Send button and the model/effort row; they now sit on the same transparent input surface.

## [2.0.1] - 2026-10-06

### Fixed

- VS Code Marketplace extensions could not install on KnoxCoder 2.x: the extension `engines` check and gallery queries now use `vscodeVersion` instead of the product version.
- Stop during streaming: a provider that rejects with `AbortError` made the turn end as an **error** instead of "stopped", and a provider that ignored the abort signal (hung connection) left Stop waiting forever. The agent loop now races every stream read against the signal, keeps the partial reply, and ends as `aborted`.
- Stop/cancel left orphans: the non-background shell path and hook commands now run in their own process group and are killed as a tree (pipelines and grandchildren included; `taskkill /T` on Windows). Closing the window (`deactivate`) now SIGKILLs every running shell job and child agent instead of leaving detached jobs running.
- Memory/Jev status bar: the log and activity subscriptions were pushed as bare functions, so VS Code could not dispose them on deactivate. They are now disposables.
- i18next 26 ignored the old `initImmediate` option; host and core catalogs now set `initAsync: false` so strings are ready synchronously.

### Added

- Reliability tests (run in `test:core`, no hardware): `agent/loop.soak.test.ts` runs 1000 agent turns in one session (history stays bounded by compaction; retained heap grew 0.3 MB over turns 200-1000), and `context/memory/bench/brainScale.test.ts` measures Memory Brain retrieval with 100k items (pre-turn p95 about 140 ms, `searchSemantic` p95 about 75 ms on a dev laptop; budgets 750 ms p95 / 1.5 s max). `KNOX_SOAK_TURNS` and `KNOX_SCALE_ITEMS` override the sizes.

### Changed

- Memory Brain retrieval at scale: `searchSemantic` and the fusion trigram candidate pool now take candidates from FTS5 in BM25 order instead of LIKE matches ordered by importance. With thousands of memories, common words in unrelated rows used to crowd out the relevant one and every turn scanned the whole table; at 100k items pre-turn p50 went 271 ms to 68 ms and `searchSemantic` p95 441 ms to 75 ms. Brains of 5000 rows or fewer keep the substring LIKE fallback. Episodic FTS now matches first (CTE) so a session filter does not walk every row; at 100k items episodic p95 is about 14 ms. Graph expansion and `searchEpisodic` use FTS above 5000 rows.
- `exact_search` honors `.gitignore` outside git repos and the workspace-root `.knoxignore`, and is bounded: 60 s timeout (`KNOX_SEARCH_TIMEOUT_MS`) and a 16 MB output cap, returning partial results with a notice instead of hanging or exhausting memory on huge repos.

### Build and CI

- `npm run test:host-tsc` is clean (zero errors) and runs in Knox CI: host tsconfig now maps `knoxdev-package/*`, uses the DOM lib, and declares untyped deps (`jsdom`, `win-ca`, `follow-redirects`). Unused-local / override / implicit-return style checks are off for the host project only.
- Desktop packaging (`Build desktop apps`) is **manual only** (`workflow_dispatch`). Tag and branch pushes do not start it.

## [2.0.0] - 2026-10-05

First stable **2.0.0**. Everything since **1.138.2**, including **2.0.0-beta**, plus the items below since the beta.

### Removed

- **`ReasoningEngine`** and its commands `knox.analyzeTask`, `knoxchat.analyzeTask`, `knox.structuredSolve`, `knox.performTaskAnalysis`. None were contributed in the manifest or reachable from the GUI; the product planner is `builtin_plan`. The context-gathering operation no longer returns a random `contextSize`.
- Unreferenced modules: prompt-file v1 helpers and v2 parse/render, the unused `CustomContextProvider` and `edit/claude` template, `protocol/messenger` IDE adapters, `verificationLoop`, tool templates/examples, the unused LRU/LCS/text/JSON-stream utils, `terminalEmulator`, `languageClient`, `battery`, `cleanSlate`, `expandSnippet`, and the four legacy memory tool definitions (calls to the old `builtin_memory_*` names still route to `builtin_memory`).
- OS command sandbox (`knoxchat.sandbox`, macOS `sandbox-exec` / Linux `bwrap` wrappers, composer chip). Shell stays under command guard, path policy, and permission prompts.
- Headless CLI (`@knoxchat/cli`, `knox run`, `knox doctor`, `knox login`, packaged-cli-smoke). Background-agent **Start** (it only copied a CLI command) is gone; list/merge/discard remain.

### Added

- Stream errors classify HTTP 402 quota; copyable diagnostic on the error dialog.
- Rate-limit / quota dialogs use provider-specific hints and show session cost so far.
- Empty chat sample prompts; first-run copy covers KnoxStudio sign-in vs bring-your-own key.
- Update feeds include `sha256hash` and `SHA256SUMS`. Knox production licenses: `docs/third-party-notices.md`. Host migration tests run in Knox CI.
- Cross-window locking: checkpoint store, `sessions.json` and Memory Brain open/migrate.
- Checkpoint quota enforcement reclaims orphan blobs before evicting and reports when only pinned checkpoints remain.
- Memory Brain schema version, pre-migration backup and corruption recovery; atomic session writes.
- Release readiness check (`scripts/ci/release-check.mjs`) for version bump and tag verification.

## [2.0.0-beta] - 2026-10-04

Everything since **1.138.2**. Agent chat, tools, permissions, CLI, and GUI chrome.

### Added

- **Shared agent loop for GUI chat**
  Agent mode with tools now runs on the same `runAgentLoop` as eval, subagents, and `/autonomous`. Transient stream failures retry with backoff, honor `Retry-After`, switch to `knoxchat.fallbackModel` after repeated failures, and show “Connection problem, retrying (n/4)”. The old GUI tool loop and `knoxchat.sharedLoop` flag are gone; chat-only / no-tools / leftover slash commands still stream without tools.

- **Deferred tools and `builtin_tool_search`**
  Each turn sends a small core catalog (read/edit/write/patch/shell/search/glob/plan/ask_user/task/skill); the rest load on demand. Memory graph/sessions/manage/learn merge into `builtin_memory`. Tool-search has its own card. `knoxchat.deferTools` defaults **on**.

- **`builtin_fetch_url`**
  Fetch a URL as Markdown (Readability) with SSRF, redirect, size, and time guards: http(s) only, no credentials, private/localhost/link-local blocked unless `KNOX_FETCH_URL_ALLOW_PRIVATE=1`. Deferred; found via tool search.

- **Lifecycle hooks**
  `PreToolUse`, `PostToolUse`, `UserPromptSubmit`, `Stop`, `SessionStart` from `.knox/hooks.json` and `hooks:` in global/workspace YAML (merged, json last). Exit 2 denies; JSON can rewrite args or inject context; timeouts never block. Audit ring, `/hooks`, `Knox: Show Hooks Log`, and a Hooks panel above the composer.

- **Isolated subagents and custom agents**
  Writing children run in git worktrees (default 3, cap 8, `KNOX_SUBAGENT_CONCURRENCY`). `.knox/agents/*.md` sets name, description, tool allowlist, readonly, and model. Uncommitted parent files seed the worktree; patches merge under a mutex; conflicts stay on disk, never half-applied. Per-child progress streams; jobs panel can cancel one child.

- **Review before edit**
  Mode popover “Review edits” holds writes in memory. Panel lists new/edit/delete with +/-; Diff, Open in editor, Apply, Discard, Apply all (checkpoint first). Disable is refused while edits are pending. Shell/tests still see the real disk and get a staged-edits notice.

- **Project instructions polish**
  `/instructions` lists rules, `AGENTS.md`, and skills in load order with token cost. Skills accept `globs` / `paths` / `applyTo` and hide until a matching file is open. `/init` writes a starter `AGENTS.md` (no overwrite unless `--force`). Files over 2000 tokens, or always-on text over 6000, warn. User skills already live in `~/.knoxcoder/skills`.

- **Headless CLI**
  From `extensions/knox/src/core`: `npm run knox -- login|whoami|logout` (OAuth to `~/.knoxcoder/auth.json`) and `run "<task>"` (`--dir`, `--permission`, `--max-steps`, `--model`, `--json`, `--stream-json`, `--profile default|systems`). Default permission is Edits (shell denied unless `fullAuto`). Exit codes: 0 completed, 1 error, 2 step/doom-loop, 130 abort, 64 usage. Project rules/AGENTS.md load into the prompt; hooks apply.

- **Background agent runs**
  `knox bg start|list|show|merge|discard`: detached worktree `~/.knoxcoder/bg/<id>/tree` on `knox/bg-<id>` from HEAD, desktop notification, `git merge` that aborts clean on conflict. Uncommitted main-repo changes are not copied; no GUI yet.

- **Safer permission defaults and shell command guard**
  New sessions default to **Edits** (reads/edits auto, shell asks). Empty chat shows a first-run banner (Switch to Auto / Keep Edits); saved modes are untouched. Destructive patterns (`git push --force`, `reset --hard`, `clean -fd`, `chmod -R`, raw-device writes, `curl | sh`, `find -delete`, wrappers/`sh -c`/`$()`/xargs) are hard-denied in every mode including Auto unless allowlisted. Writes outside the workspace ask.

- **Secret hygiene**
  API keys, `.env` values, private keys, and bearer tokens are redacted before transcript, Memory Brain, checkpoints, session logs, and prompt logs. Reading `.env*`, `*.pem`, and `id_*` always asks, including in Auto.

- **Jev latency budget and status**
  Hard timeouts (800 ms gates / 2 s others), circuit breaker (3 failures → 5 min skip), local activity log, status-bar indicator, and `Knox: Show Jev Log`. File contents are not sent (user message and tool names only).

- **Context budget and composer meter**
  Compaction uses the real model window (LLM → KnoxChat/OpenRouter catalog → 128k), provider `usage.prompt_tokens` when present, triggers at ~75%, and last-resort prune never drops plan / loop-state / memory messages. A 16px teal donut next to the composer icons shows used/limit (amber 75%, red 90%).

- **Model pricing from data**
  Prices live in `modelPricing.json` (custom → KnoxChat → OpenRouter → table). Cache read/write tokens count; unknown models report “unknown” instead of a wrong number; `:free` OpenRouter ids cost 0.

- **Prompt cache breakpoints**
  Stable prefix (system, codebase card, Rust policy) then volatile plan/serial tail. OpenRouter-routed `anthropic/*` and `google/gemini*` get cache markers (first system + last two user messages). Usage includes cache read/write tokens.

- **Post-edit oracle from the project**
  Auto-detect Cargo, `go vet`, Node typecheck/`tsc`/lint, pytest/ruff/compileall when no verify command and no LSP verifier. Parse those diagnostics; scope to the edited package/file when safe; report `oracle: <command> -> pass|fail (N errors)`.

- **Memory Brain benchmark**
  Fixture recall@k / precision / false-inject / injected tokens / latency with a checked-in baseline; hard inject cap 8000 tokens (`KNOX_MEMORY_INJECT_CAP`). Manual `test-*.ts` scripts under brain are gone.

- **Live-model evals and Knox CI**
  Golden tasks run on both `runAgentLoop` and `runChatTurn`. `npm run test:live` (OAuth, `KNOX_LIVE_MODEL`, `KNOX_LIVE_DEFER`, `KNOX_LIVE_RUNS`) writes `eval/results/history.jsonl` and fails on pass-rate/token regressions. Nightly workflow runs scripted evals + memory bench. **Knox CI** runs core/pkg vitest, `tsc`, and inventory-gate and blocks packaging.

- **Team bundles**
  `knox team export|import` (`knox-team-bundle` v1): `.knoxrules`, `AGENTS.md`, hooks, `.knox/agents/*.md`, `skills/**`. Skips secrets, binaries, files over 256 KB, and path traversal. Import keeps existing files unless `--force`; hooks need `--allow-hooks`; `--dry-run` writes nothing. No GUI or remote registry.

- **Inline completion stats**
  Requests / shown / accepted / empty / failed / cancelled and latency p50/p95 (`Knox: Show Inline Completion Stats`). `knoxchat.inlineCompletionModel` routes to a small model by title. Stays **off** by default (no FIM model; not a 2.1 product surface). Copilot-style next-edit is not planned.

- **User docs**
  `extensions/knox/docs/README.md`: setup, headless use, permission modes, rules/skills, hooks, subagents, memory, checkpoints, Jev, troubleshooting.

- **Turn summary**
  After each agent turn: files with +/-, commands, tests, tokens, elapsed time, plus review-all and undo-turn (checkpoint restore). Later restyled as a card with chips and a separate action row.

- **Tool-card controls**
  Long read/grep results collapse; headers are keyboard operable; running commands have Stop and copy-command.

- **Message queue**
  Type while the agent runs: a chip (send now / remove) persists across reload and drains when the turn ends by itself — not after Stop, error, or a pending approval.

- **Session pin, search, fork, size cap**
  Pin (own “Pinned” group), content search across sessions (skips tool output and files over 8 MB), fork from a message (user-message fork restores the composer), rename/export Markdown already existed. Stored sessions cap at 20 MB (shrink oldest big strings; never drop messages).

- **Onboarding, errors, and accessibility**
  Empty chat with no model shows “Open settings”. Stream errors get a per-kind hint plus Retry, Open settings, and Switch model (hidden on auth errors or a single model). Safer-defaults banner on first run. en/zh GUI string parity test; `prefers-reduced-motion` shortens decorative animation; only real toggles announce pressed; panels region labeled “Agent panels”.

- **Doom-loop extras**
  Oscillating edits (A,B,A,B), stuck oracle signatures, repeated identical `ask_user`, including `apply_patch`. A Change-strategy banner sends a localized “try a different approach” prompt.

- **Startup budget**
  `dbinfoz` / jsdom / Readability lazy-load on first use. Activation logs `[startup] activate Nms …`. `npm run measure-startup` and a budget test (no static heavy imports, bundle ≤ 16 MB, load ≤ 500 ms).

- **Hermetic worktree tests**
  Shared temp-git-repo helper; worktree/subagent tests no longer touch the real checkout.

### Changed

- Bumped product version to **2.0.0-beta** (`package.json` / related product metadata).

- **System prompt overhaul**
  Composable sections: identity/tone, core rules, editing, verification/honesty, shell, git, plan/delegation, systems (PTY/QEMU/kconfig/maintainers/debug/bisect). Default profile drops systems detail (~40%+ smaller); sections gate on enabled tools. Headless uses the gated prompt.

- **`edit_file` is atomic multi-edit**
  `edits: [{old_string,new_string,replace_all?}]` applies in memory; one failure writes nothing. Compact `@@` diff in the result; CRLF and BOM preserved; stale-read (hash from prior read/write/patch) warns without blocking.

- **Shared output truncation**
  One helper with continuation hints for `read_file` (2000 lines), `exact_search` (60k chars), glob, and `view_subdirectory`.

- **Core type-check is clean**
  Path aliases for `knoxdev-package/config-yaml`, `win-ca` shim, test casts. Host reuses middleware `isMissingToolArg` instead of a duplicate.

- **Chat chrome**
  One Dark lifted composer and sent-message surfaces; last scrolled-away prompt stays pinned; transcript resticks when that pin appears or disappears; composer sits flush with the transcript (no duplicate top hairline); tool cards inset with the thinking block; chat scrollbar on by default; `apply_patch` hunks highlight in each file’s language while they stream.

- **Jobs panel** keeps command and last-line output as separate fields so a long line does not swallow the shell command.

- **Tool calling is schema-coerced**: arguments validated against each tool’s JSON Schema; cut-off calls report `InvalidJson`; deterministic input errors are not retried or counted by the circuit breaker; no-op patches are idempotent; host no longer rewrites tool errors as connection failures.

### Fixed

- **Three core tests** that were red: GUI loop-guard path, small-session slimming, ripgrep version (`>= 15.0` with PCRE2).

- **Missing files and directories** from glob/read/list are probe results, not failed tool calls.

- **Cancelling one in-flight tool card** no longer kills other background jobs; Stop still aborts detached shells.

- **Cargo oracle** waits instead of auto-backgrounding (a backgrounded check was reported green while cargo still ran), and skips after HTML/CSS/JS/docs edits that cannot affect a Rust build.

- **Windows packaging** skips File Explorer AppX when `product.json` has no context-menu CLSID (GitHub auto-update `quality=stable` was crashing on undefined `win32ContextMenu[arch]`).

- **Linux RPM/deb packages accept npm prerelease versions**
  RPM forbids `-` in `Version` (`2.0.0-beta` aborted `rpmbuild`). Packaging maps the npm prerelease to `2.0.0~beta` (sorts before `2.0.0`). Deb uses the same form. Auto-update metadata keeps the full `2.0.0-beta` product version.

- **CI sqlite3** rebuilds from source; git bisect accepts quoted `'bad'`.

- **Streaming code blocks** report the correct generated line count (the label was always one short of the gutter).

- **Memory bench precision gate** allows platform jitter so the quality check does not flake across machines.

### Removed

- Unused tool orchestration (`SmartToolRouter`, pipeline, transaction/rollback) and the unused host test-generation service.
- Memory Brain manual `test-*.ts` scripts (covered by `memory-*.test.ts`).
- The duplicate GUI agent-tool path (`tools/call` / doom-loop from the webview) and `knoxchat.sharedLoop` / `knox/sharedLoopEnabled`.

### Files touched in this release

| Path | Action |
|------|--------|
| `extensions/knox/src/core/agent/**` (`chatTurn`, `contextBudget`, `streamRetry`, `permissionGate`, doom-loop) | Added/modified (shared loop, budget, retry) |
| `extensions/knox/src/core/cli/**` | Added (headless run, login, background agents, team bundle) |
| `extensions/knox/src/core/hooks/**` | Added (lifecycle hooks, audit log) |
| `extensions/knox/src/core/tools/**` (`deferred`, `fetchUrl`, `commandGuard`, `stagedEdits`, `truncateOutput`, `schemaArgs`, oracle detect, `editFile`) | Added/modified |
| `extensions/knox/src/core/llm/**` (`systemPrompt`, `promptCache`, `modelPricing.json`, usage on `PromptLog`) | Added/modified |
| `extensions/knox/src/core/jev/guard.ts` | Added (budget, breaker, activity log) |
| `extensions/knox/src/core/util/redactSecrets.ts` / `sessionSearch.ts` / `sessionSizeCap.ts` | Added |
| `extensions/knox/src/core/config/instructionReport.ts` / `agentsMd.ts` / `teamBundle.ts` / skills scope | Added |
| `extensions/knox/src/core/context/memory/bench/**` | Added (benchmark + baseline) |
| `extensions/knox/src/core/eval/**` / `vitest.live.config.ts` | Added/modified (golden parity, live harness, startup budget) |
| `extensions/knox/src/core/test/tempRepo.ts` | Added (hermetic git) |
| `extensions/knox/src/host/extension/sharedChatTurn.ts` / `host/lm/inlineCompletionStats.ts` / Jev + hooks status | Added/modified |
| `src/vs/workbench/contrib/knox/browser/gui/controller/sharedTurn.ts` / `stream.ts` | Added/modified (GUI on shared loop) |
| GUI chrome, panels, composer, tools, i18n `en`/`zh`, queue/sessions/turn-summary/context-meter helpers | Added/modified |
| `.github/workflows/knox-ci.yml` / `knox-nightly.yml` / `build-desktop.yml` | Added/modified (Knox tests gate packaging; sqlite3 from source; prerelease version for RPM/deb) |
| `build/lib/packageVersion.ts` / `build/gulpfile.vscode.linux.ts` / `build/gulpfile.vscode.win32.ts` | Added/modified (npm `2.0.0-beta` → Linux `2.0.0~beta`; Windows RawVersion; skip AppX without CLSID) |
| `scripts/ci/generate-update-metadata.mjs` | Modified (keep prerelease in update feeds) |
| `extensions/knox/docs/README.md` / `extensions/knox/README.md` | Added/modified |
| `package.json` / `package-lock.json` | Modified (version 2.0.0-beta, Knox settings) |
| `CHANGELOG.md` | Modified |

## [1.138.2] - 2026-10-02

### Added

- **Ask / Edits / Auto permission dropdown**
  Chat vs Agent is no longer a user tab. The toolbar is one permission control (Ask / Edits / Auto, Shift+Tab). When Jev is on, it picks Chat vs Agent per turn; otherwise the session stays Agent. Worktree and Jobs live in that same menu. Host `knox.toggleAgentMode` can still force Agent on; turning it off no longer switches the GUI to Chat.

- **Empty model picker opens Add Model**
  First-run setups with no configured or custom models skip the empty dropdown and open the Add Model modal directly (title covers chat and agent).

- **GitHub auto-update**
  Packaged builds compare the running KnoxCoder version against published GitHub releases (`https://github.com/knoxchat/knoxcoder`) and download the matching installer instead of using a VS Code update feed. Linux still opens the releases page. CI attaches `latest-<platform>-<arch>.json`; macOS metadata comes from `./build_dmg.sh`.

- **Workspace checkpoints pin Memory Brain**
  File snapshots now pin a brain checkpoint (and rewind falls back to the nearest earlier pin). Restore-with-memory is transactional so semantic memory cannot stay ahead of the disk.

### Changed

- Bumped product version to **1.138.2** (`package.json` / related product metadata).

- **Knox Core messenger split into modules**
  `extensions/knox/src/core/core.ts` is now `core/Core.ts` plus focused modules (`agent`, `brain`, `tools`, `startup`, …). `import { Core } from "core/core"` still resolves; no handlers were dropped.

- **Memory Brain store and manager split into modules**
  `BrainStore.ts` and `BrainManager.ts` remain facades over `store/` and `manager/`. Call sites are unchanged.

- **README overview is a video** instead of screenshots.

### Fixed

- **Tool calls stay executable when models leak markup**
  Heal unpaired `tool_calls` before the API, remap `tool_name` placeholders, parse exploded DSML, and strip leading `>` / quotes / `:line` from file paths so reads and related tools resolve.

- **Ask-user no longer stalls on empty forms**
  Accept Cursor and Claude question shapes. Empty payloads settle with a schema hint so the turn can continue.

- **Chat replies no longer triple**
  Chat, Memory, and Checkpoint Graph all attach stream listeners; dispatch now de-dupes so the same envelope is not applied three times.

- **Hidden composer dock keeps transcript scroll buttons**, and **Approve / action buttons stay teal fills** in both themes (leftover text chips removed).

### Files touched in this release

| Path | Action |
|------|--------|
| `src/vs/platform/update/**` / `scripts/ci/generate-update-metadata.mjs` / `product.json` / `build_dmg.sh` / `.github/workflows/build-desktop.yml` | Added/modified (GitHub releases auto-update) |
| `extensions/knox/src/core/core/**` | Added (messenger hub split; `core.ts` removed) |
| `extensions/knox/src/core/context/memory/brain/store/**` / `manager/**` | Added (Brain facades kept) |
| `extensions/knox/src/core/llm/healToolCallMessages.ts` / `parseTextToolCalls.ts` / `util/toolFilePath.ts` | Added/modified |
| `extensions/knox/src/core/tools/implementations/askUser.ts` | Modified |
| `extensions/knox/src/core/jev/turn.ts` | Modified (permission-mode routing) |
| GUI chrome, overlays, i18n `en`/`zh`, agent mode, capabilities, state | Modified (Ask/Edits/Auto; leftover Chat/Agent strings removed) |
| Host/core/GUI contract and parity tests | Modified |
| `README.md` | Modified |
| `package.json` / `package-lock.json` | Modified (version 1.138.2) |
| `CHANGELOG.md` | Modified |

## [1.138.1]

### Added

- **OpenRouter provider for Knox Agent**
  Add Model and Configure Provider now include OpenRouter next to KnoxStudio, OpenAI, and Anthropic. Sign in with OpenRouter (one-shot PKCE on `127.0.0.1:8734`, key labeled `KnoxCoder` in the OpenRouter dashboard) or paste an `sk-or-…` key. The OAuth key stays in SecretStorage and is injected at runtime, so it is not written into `config.yaml`. KnoxStudio sign-in remains on port 8733; both sessions can coexist. Sign-out wipes the local key and deletes the minted OpenRouter key when possible; a Manage key link opens the owner’s key page.

- **OpenRouter live model catalog**
  Configure Provider and the Add Model modal (KnoxStudio / OpenRouter toggle) load OpenRouter’s public `GET https://openrouter.ai/api/v1/models` list — searchable, 24-hour cache, same metadata shape as KnoxStudio. If the catalog is unreachable, a small coding fallback is shown (Claude Sonnet 4.6, GPT-4o, Gemini 2.5 Pro). English and Chinese copy is included for the new strings.

- **English / Chinese toggle on Checkpoint Graph and Memory**
  Those editor tab bars now have the same globe language switch as the sidebar (`中` while English, `EN` while Chinese). Changing language in chat, Memory, or Checkpoint Graph updates every Knox view and is stored in the profile. The checkpoint graph remounts on a language switch so cached translated labels refresh.

### Changed

- Bumped product version to **1.138.1** (`package.json` / related product metadata).

- **OpenRouter picker shows advertised floor pricing from `/api/v1/models`**
  Canonical slugs such as `z-ai/glm-5.3-flash` still list a typical-provider rate (`$0.15/0.5`) on that endpoint, while the matching `~*-latest` alias (`~z-ai/glm-flash-latest`) carries the floor / website price (`$0.02/0.2475`). The catalog now copies cheaper alias pricing onto the alias target so GLM 5.3 Flash and similar family members match OpenRouter’s models list instead of the median list price. Badges keep four-decimal $/1M rates (so `0.2475` is not rounded to `0.25`).

- **KnoxChat provider renamed to KnoxStudio**
  The Add Model / Configure Provider label, YAML duplicate prefix, OAuth callback page, minted API token name, and related English/Chinese copy now say KnoxStudio (`api.knoxstudio.ai`). The internal provider id remains `knoxchat`, so existing `config.yaml` models keep working.

- **Add Model modal remembers the last provider tab**
  KnoxStudio vs OpenRouter is stored with the rest of GUI UI state. Reopening the modal — including after a reload — restores the tab you used last instead of always starting on KnoxStudio.

- **Knox Agent can chat through OpenRouter**
  New `OpenRouter` LLM class (`apiBase=https://openrouter.ai/api/v1/`) reuses the existing OpenAI-compatible stream, tools, images, and reasoning autodetect. Requests send KnoxCoder attribution (`HTTP-Referer`, `X-OpenRouter-Title`) so OpenRouter logs do not show the app as Unknown. Tool, image, and reasoning support follow the live catalog the same way KnoxStudio does.

- Shared OAuth loopback now accepts a port so OpenRouter can bind **8734** without moving KnoxStudio off **8733**.

- Adding the same catalog title from two providers prefixes the YAML name (`OpenRouter · GPT-4o`) instead of appending ` (1)`.

### Files touched in this release

| Path | Action |
|------|--------|
| `extensions/knox/src/core/auth/openrouterOAuth/**` | Added (PKCE client, session, tests) |
| `extensions/knox/src/host/oauth/OpenRouterOAuthController.ts` / `openrouterOAuthPersistence.ts` | Added |
| `extensions/knox/src/core/protocol/openrouterOAuth.ts` | Added |
| `extensions/knox/src/core/llm/llms/OpenRouter.ts` | Added |
| `extensions/knox/src/core/llm/openrouterModels.ts` / `openrouterModelsDisk.ts` | Added |
| `extensions/knox/src/pkg/fetch/openrouterAttribution.ts` | Added |
| `src/vs/workbench/contrib/knox/browser/media/logos/openrouter.svg` | Added |
| `src/vs/workbench/contrib/knox/browser/gui/widget/languageToggle.ts` | Added |
| `extensions/knox/src/core/auth/knoxOAuth/loopback.ts` / `session.ts` / `constants.ts` | Modified (shared port, OpenRouter key injection, KnoxStudio token name) |
| `extensions/knox/src/core/llm/autodetect.ts` / `toolSupport.ts` / `llms/index.ts` | Modified |
| `extensions/knox/src/pkg/openai-adapters/**` / `pkg/fetch/fetch.ts` | Modified |
| `extensions/knox/src/host/extension/VsCodeMessenger.ts` / `VsCodeExtension.ts` | Modified |
| GUI overlays, Add Model pages, inbound protocol, composer selects, i18n `en`/`zh` | Modified (KnoxStudio provider label + last tab persist) |
| Checkpoint Graph / Memory pages, `knoxGuiController.ts`, graph/memory CSS | Modified |
| Host/core/GUI contract and parity tests | Modified |
| `package.json` / `package-lock.json` | Modified (version 1.138.1) |
| `CHANGELOG.md` | Modified |

## [1.138.0]

### Added

- Native extenstion Knox agent

### Changed

- **Knox global directory moved from `~/.knox` to `~/.knoxcoder`**
  The builtin Knox agent now keeps config, Memory Brain, sessions, checkpoints, rules, prompts, skills, logs, and job output in `~/.knoxcoder` so it no longer conflicts with the external Knox marketplace extension (`knoxchat.knoxchat`), which uses `~/.knox`. The global `~/.knoxrules` file is now `~/.knoxcoder/.knoxrules`. There is no legacy fallback or migration from `~/.knox`; move files manually if you want to keep them. `KNOX_GLOBAL_DIR` still overrides the location.

- **Project license is now GPL-3.0-only**
  KnoxCoder (including Knox-owned sources) is licensed under the GNU GPL v3. Upstream Visual Studio Code files remain MIT; that notice is kept in `LICENSE.vscode.txt`.

- **Upgrade to VS Code 1.138.0**
  Merged upstream `microsoft/vscode` 1.138.0 while preserving Knox branding, Open VSX gallery, native TypeScript tooling, and Knox-specific customizations.

- Bumped product version to **1.138.0** (`package.json` / related product metadata).

### Removed

- **Chat, Copilot, LLM, prompt, agent, MCP, and sessions surfaces**
  Dropped upstream Copilot/chat/agent-host/MCP/sessions/LLM additions from 1.137–1.138, including the `agentsWindowActivation` proposal, `prompt-basics` language pack, and chat-only commands, so KnoxCoder stays a VS Code fork with an isolated AI context.

### Files touched in this release

| Path | Action |
|------|--------|
| Upstream VS Code 1.138.0 merge surface | Updated |
| `package.json` / related product metadata | Modified (version 1.138.0, Knox toolchain preserved) |
| Copilot / chat / agent-host / MCP / sessions / LLM sources | Removed or not adopted |
| `CHANGELOG.md` | Modified |

## [1.136.2] - 2026-09-07

### Added

- **Knox Agent (`vscode.knox`)**
  Knox ships inside the editor as a system extension (same class as Git): host `dist/`, webview `gui/`, and platform sqlite3. Linux/Windows CI packages it via `packageNativeLocalExtensionsStream` and verifies those artifacts. macOS uses `./build_dmg.sh` (no GitHub Actions macOS job). Disable it in the Extensions view if you need to; it cannot be uninstalled.

### Changed

- Bumped product version to **1.136.2** (`package.json` / related product metadata).
- Marketplace Knox (`knoxchat.knoxchat`) is not required in KnoxCoder and is hidden/blocked. This fork does **not** publish a KnoxCoder-dependent VSIX to Open VSX. Store Knox for vanilla VS Code remains in the **kc** product tree.

### Removed

- Dropped leftover `onnxruntime-node` embeddings stubs. Memory and code search use BM25 + product ripgrep.
- No Rust neon checkpoint crates; checkpoints stay TypeScript.

## [1.136.1] - 2026-09-06

### Changed

- **Upgrade to VS Code 1.136.1**
  Merged upstream `microsoft/vscode` 1.136.1 while preserving Knox branding, Open VSX gallery, native TypeScript tooling, and Knox-specific customizations.

- Bumped product version to **1.136.1** (`package.json` / related product metadata).

### Removed

- **Chat, Copilot, and agent-host surfaces**
  Dropped upstream Copilot/chat/agent-host/MCP/sessions additions from 1.135–1.136 so KnoxCoder stays a VS Code fork with an isolated AI context.

### Files touched in this release

| Path | Action |
|------|--------|
| Upstream VS Code 1.136.1 merge surface | Updated |
| `package.json` / related product metadata | Modified (version 1.136.1, Knox toolchain preserved) |
| Copilot / chat / agent-host / sessions sources | Removed or not adopted |
| `CHANGELOG.md` | Modified |

## [1.134.0] - 2026-08-21

### Changed

- **Upgrade to VS Code 1.134.0**
  Merged upstream `microsoft/vscode` 1.134.0 while preserving Knox branding, Open VSX gallery, native TypeScript tooling, and Knox-specific customizations (no Copilot/chat/agent-host surfaces).

- Bumped product version to **1.134.0** (`package.json` / related product metadata).

- Adopted VS Code 1.134 Modern UI (`contrib/modernUI`), including Knox shell and scroll-shadow styles previously kept under `styleOverrides`.

- Enabled the 1.134 incremental `build-fast` pipeline, skipping Copilot compile when that extension is not present.

### Files touched in this release

| Path | Action |
|------|--------|
| Upstream VS Code 1.134.0 merge surface | Updated |
| `package.json` / `package-lock.json` | Modified (version 1.134.0, Knox toolchain preserved) |
| `src/vs/workbench/contrib/modernUI/**` | Added/updated (Knox CSS ported from styleOverrides) |
| `src/vs/workbench/contrib/styleOverrides/**` | Removed (renamed upstream to modernUI) |
| `CHANGELOG.md` | Modified |

## [1.132.0] - 2026-08-08

### Changed

- **Upgrade to VS Code 1.132.0**
  Merged upstream `microsoft/vscode` 1.132.0 while preserving Knox branding, Open VSX gallery, native TypeScript tooling, and Knox-specific customizations.

- Bumped product version to **1.132.0** (`package.json` / related product metadata).

### Fixed

- **`core-ci` esbuild bundle crash (`"version" is a required argument`)**
  Minified NLS + mangle-privates builds called async `adjustSourceMap` without `await`, so a Promise was passed into `SourceMapConsumer` and CI failed on Linux/Windows during `esbuild-vscode-reh-min`.
  **Change:** await both mangle and NLS source-map adjustments in `build/next/index.ts`.

- **Policy packaging failure against Open VSX**
  Language-pack fetches used the VS Marketplace `extensionquery` API, which Open VSX does not implement, aborting the whole policy build.
  **Change:** skip failed policy localizations with a warning and continue with English-only policies (`build/lib/policies/policyGenerator.ts`).

- **Stale `agentHost` esbuild entry points**
  Removed deleted `agentHostMain` / `diffWorkerMain` bundle entries so `core-ci` can bundle again after those mains were dropped.

- **Build TypeScript / source-map 0.8 compatibility**
  - Pin `@types/glob` to 7.x and `@types/minimatch` to 5.x (stub v9/v6 resolved against modern package types and broke default imports).
  - Add explicit `glob` dependency for the build package.
  - Update `build/lib/nls.ts` and `build/lib/tsb/builder.ts` for async `SourceMapConsumer`.
  - Type empty `webOnlyEntryPoints` as `string[]`.

### Removed

- **Telemetry / AI relevance plumbing**
  Dropped orphaned telemetry senders, AI related-information/settings search, OTLP/sqlite otel paths, inline-completions telemetry helpers, and related eslint/i18n wiring that no longer belongs in this product.

### Files touched in this release

| Path | Action |
|------|--------|
| `build/next/index.ts` | Modified (await source-map adjust; entry cleanup) |
| `build/lib/policies/policyGenerator.ts` | Modified (Open VSX-safe localization) |
| `build/lib/nls.ts` | Modified (async SourceMapConsumer) |
| `build/lib/tsb/builder.ts` | Modified (async SourceMapConsumer) |
| `build/package.json` / `build/package-lock.json` | Modified (glob types + dep pins) |
| Telemetry / otel / agentHost-related sources | Removed or cleaned |
| Upstream VS Code 1.132.0 merge surface | Updated |

## [1.131.0] - 2026-08-05

### Fixed

- **HTML Language Server crash on startup**
  The HTML language features server (ESM bundle) died immediately with `ReferenceError: __filename is not defined` because bundled `@typescript/typescript6` still expects CommonJS globals. That produced the UI errors (`-32097`, connection disposed, “crashed 5 times”).
  **Change:** extend the esbuild banner in `extensions/html-language-features/esbuild.mts` to define `__filename` / `__dirname` from `import.meta.url` alongside the existing `createRequire` shim.

- **macOS codesign failures from Apple timestamp flakes**
  Production DMG builds could fail mid-sign with `The timestamp service is not available` when Apple’s timestamp authority flaked under Electron’s many nested signatures.
  **Changes:**
  - Retry transient keychain/timestamp errors in `build/darwin/sign.ts` (up to 5 attempts with backoff).
  - Add `codesign_with_retry` for DMG signing in `build_dmg.sh`.

### Added

- **Knox Lucide icon font pipeline**
  - New generator: `build/lib/generateKnoxLucideFont.ts` (`npm run generate-knox-icons`).
  - Generated assets under `src/vs/workbench/browser/media/knox/lucide/` (`codicon.ttf`, `icon-map.json`).
  - Typings for `oslllo-svg-fixer`; deps: `fantasticon`, `lucide-static`, `oslllo-svg-fixer`.

- **Knox shell style overrides**
  - New stylesheet `src/vs/workbench/contrib/styleOverrides/browser/media/knoxShell.css`, wired into `styleOverrides.contribution.ts`.

### Changed

- Bumped product version to **1.131.0** (`package.json` / related product metadata).
- One Dark Pro dark theme token updates (`extensions/theme-onedark-pro/themes/dark.json`).
- Workbench theme defaults and related contribution tweaks (`workbenchThemeService`, `theme.ts`, `workbench.contribution.ts`, getting-started contribution).
- Build/preLaunch wiring for Knox icon generation and packaging (`build/lib/preLaunch.ts`, `compilation.ts`, `gulpfile.extensions.ts`, `scripts/build-app.sh`, `build/npm/dirs.ts`).
- Minor GitHub authentication experimentation-service / lockfile cleanup.

### Files touched in this commit

| Path | Action |
|------|--------|
| `extensions/html-language-features/esbuild.mts` | Modified |
| `build/darwin/sign.ts` | Modified |
| `build_dmg.sh` | Modified |
| `build/lib/generateKnoxLucideFont.ts` | Added |
| `build/lib/typings/oslllo-svg-fixer.d.ts` | Added |
| `src/vs/workbench/browser/media/knox/lucide/*` | Added |
| `src/vs/workbench/contrib/styleOverrides/browser/media/knoxShell.css` | Added |
| `package.json` / `package-lock.json` | Modified |
| Theme, workbench, and build wiring files listed above | Modified |
