# Knox

Knox is the coding agent in KnoxCoder. It reads your project, changes files, runs commands and checks the result, with the model that you choose.

| Read | For |
|---|---|
| [Privacy](privacy.md) | What Knox stores, where, for how long, and how to delete it |
| [Network](network.md) | Every address that KnoxCoder calls, and how to turn it off |
| [Threat model](threat-model.md) | What protects you, and what does not |
| [Memory and checkpoints](memory-and-checkpoints.md) | What Knox remembers, and how to go back |
| [Recipes](recipes.md) | Reuse of verified work (experimental) |
| [Department](department.md) and its [contract](department-contract.md) | A team of agents with roles (experimental) |
| [Upgrade](upgrade.md) | From 2.x to 3, and back |
| [Known issues](known-issues.md) | What does not work yet |

## Start

1. Open a folder. If KnoxCoder asks, say whether you trust it: Knox does not run in a folder that you do not trust.
2. Open the chat with Ctrl+L (macOS: Cmd+L).
3. Sign in with KnoxStudio or OpenRouter, or add a model with your own key.
4. Write what you want. With code selected, Ctrl+L starts a new chat with that code, and Ctrl+Shift+L adds it to the one you have.

In a workspace with several folders, the one of the active file is where commands and git run. Search, instructions, hooks and agents use all of them.

## What Knox may do

| Mode | Read and change files | Run commands in the terminal |
|---|---|---|
| **Auto**, the default | Without asking | Without asking |
| **Edits** | Without asking in the workspace, else asks | Asks |

Switch in the mode menu at the message box or with Shift+Tab. The menu also has the choices below. `knoxchat.permissionDefault` (`auto` or `edits`) is the mode of new chats in a folder where you have not chosen one.

- In both modes Knox asks before it reads or writes a file with secrets, and before it restores or changes checkpoints.
- Dangerous commands such as `rm -rf` or `git push --force` are denied, but no list is complete.
- In Edits, a build asks when it runs a command that the agent names or a script of the project, such as `make` or `npm run build`. `cargo check` and the like run without a question, and so does the check after an edit.
- **Use Edits for a project that you did not write**, and turn on Workspace Trust (`security.workspace.trust.enabled`), which is off by default. Without it the hooks of a project run as soon as Knox works in it. The [threat model](threat-model.md#files-that-configure-knox) has the details.

**Plan** is for thinking first: the agent only reads, asks you and writes a plan. **Execute plan** starts the work.

**Review edits** keeps every file change of the agent aside until you apply it. Commands still see and change the files on disk.

**Worktree** lets the agent work in a separate git worktree. You apply or discard the result.

**Run in background** starts a task in its own worktree while you go on, at most two at a time. What would ask you is refused there. Merge or discard the result in **Jobs**. They end when the window closes.

## Edit in the editor

| Keys (macOS: Cmd for Ctrl) | What |
|---|---|
| Ctrl+I | Change the selected code by an instruction |
| Shift+Ctrl+Enter, Shift+Ctrl+Backspace | Accept or reject all changes in the file |
| Alt+Ctrl+Y, Alt+Ctrl+N | Accept or reject one change |
| Alt+A | Apply code from the chat |

`knoxchat.enableInlineCompletions` turns on suggestions while you type. It is off by default and asks the model often.

## Models

Models come from a provider that you sign in to, or from `~/.knoxcoder/config.yaml`. A key can stay out of the file: `${{ secrets.NAME }}` takes it from the environment variable `NAME`. `uses: owner/package` loads `~/.knoxcoder/registry/owner/package.yaml` and nothing from the network.

`knoxchat.fallbackModel` names the model that takes over when yours keeps failing.

A chat that gets too long is summarized at about 75% of what the model can read.

## Instructions

Files that every request brings along, later ones with more weight:

1. `~/.knoxcoder/.knoxrules` and `~/.knoxcoder/rules/`, for all projects.
2. `CLAUDE.md`, `AGENTS.md`, `.knoxcoder/AGENTS.md` and `.knoxrules` of each folder of the workspace.
3. `AGENTS.md` in folders below, for the files there.

`knoxchat.compatInstructions` adds the rules of `cursor` or `copilot`. With `applyTo` in the front matter, a rule counts only for some files. `/instructions` lists what is loaded and warns about long files. `/init` writes a first `AGENTS.md`.

These files can also hold rules for the tools, one per line: `- never: npm publish*`, `- ask: git push*` and `- always: npm test*`. An `always` rule in a file of a project counts only after you agreed to it: in Edits, the question about a call shows the rule that would allow it. **Knox: Review Allow Rules of This Project** changes your answers. Those in `~/.knoxcoder` count at once.

`.knoxignore` keeps files out of search, listings, automatic context and checkpoints. The agent can still open such a file by its path.

### Skills

A skill is a folder with a `SKILL.md` that the agent reads when a task needs it. Knox looks in `.claude/skills` and `.agents/skills` of the project and your home folder, in `skills` of the project and in `~/.knoxcoder/skills`. `/skills` lists them.

### Agents

A Markdown file in `.knoxcoder/agents` or `~/.knoxcoder/agents` describes an agent that Knox can give work to: `name`, `description`, `tools`, `readonly`, `model`, and the instructions below. **Knox: Create Custom Agent** makes one. Up to eight work on one task, three at a time. If several write, each has its own worktree, and changes that conflict are reported and not applied.

## Commands and context

Type `/` for commands, such as `/commit`, `/review`, `/pr`, `/changelog` and `/share`. `/commit` describes the staged changes. `/cmd` writes a shell command for what you describe and runs it in the terminal at once, in both modes. One that the policy denies, or that holds `sudo`, is only shown. `/autonomous` works without you until the task is done, there is no progress in three rounds, or 100 rounds are over.

Type `@` to add context: files, the current file, the open files, the diff, commits, problems, the terminal, a folder tree, search results, a web address, a database, memories and more. The providers `@web`, `@google`, `@greptile`, `@discord` and `@http` use the [network](network.md).

**Knox: Import Session Transcript** opens a chat that was saved with `/share`. **Knox: Copy Session Share Link** copies a link to that file on your disk. Nothing is uploaded.

## Hooks

Hooks are programs of yours that run when Knox does something. They are in `.knoxcoder/hooks.json` of a folder, or under `hooks:` in its `.knoxcoder/config.yaml` or in `~/.knoxcoder/config.yaml`.

```json
{ "hooks": { "PreToolUse": [
  { "matcher": "run_terminal_command|edit_file", "command": "./check.sh", "timeoutMs": 5000 }
] } }
```

| Event | When | Can refuse |
|---|---|---|
| `SessionStart`, `Stop` | A chat starts, a turn ends | No |
| `UserPromptSubmit` | You send a message | Yes |
| `PreToolUse`, `PostToolUse` | Before and after a tool | `PreToolUse` |
| `PreLand`, `PostLand` | Before and after the Department lands a change | `PreLand` |
| `TicketTransition`, `DecisionRequested`, `ReviewSubmitted`, `ReviewRequested` | In the Department | No |

The hook gets JSON on its standard input: `event`, `cwd`, and depending on the event `toolName`, `args`, `result`, `prompt`, `match` or `org`. It runs in the folder that it comes from.

- **Exit code 2** refuses. What it wrote to standard error is the reason.
- **Exit code 0** goes on. JSON on standard output can have `decision` (`deny` refuses), `reason`, `updatedArgs` and `additionalContext`. Other text goes to the model as context.
- **Any other exit code, a crash or a timeout (10 s by default) does not refuse.** Do not rely on a hook alone for safety.

**Knox: Test Hook** tries one, and **Knox: Show Hooks Log** shows what ran.

## Check after a change

After it changed files, Knox reads the problems that the editor reports and tries to fix them. `knoxchat.verifyCommand` names a command to run instead, such as `cargo check`, and `knoxchat.verifyMode` chooses `diagnostics`, `command` or `off`. When the command reports the same errors eight times (`knoxchat.verifyMaxIterations`), Knox stops running it.

## Share a setup

**Knox: Export Team Bundle** saves the instructions, hooks, agents and skills of a project, and the roles and `org.yaml` of the Department, in one file. Your `config.yaml`, keys, memory and checkpoints are never in it. **Knox: Import Team Bundle** shows how much of each kind a file holds before it writes, and imports hooks only when you say so.

## When something goes wrong

| You see | Do this |
|---|---|
| "Connection problem, retrying" | Wait. Knox tries four times and uses the fallback model after two |
| A limit, a wrong key or a model that is not found | **Retry**, or **Open settings** |
| The agent repeats itself | Knox stops it. **Change strategy** asks it to say why it failed and to try something else |
| A hook does not run | Check that `hooks.json` is valid JSON, then open **Knox: Show Hooks Log** |
| Anything else | **Knox: View Logs** |

The interface of Knox is in English and Chinese, and so is that of the editor. The globe in the title bar switches both and restarts KnoxCoder for it. **Toggle Chat Language** in the Command Palette changes Knox alone, at once.
