# Privacy

What KnoxCoder keeps, where, who can read it and how to delete it. What leaves the computer is in [Network](network.md).

- There is no telemetry, no crash reporter and no usage statistics. Telemetry that extensions send through VS Code's API goes nowhere.
- Chats, memories, checkpoints and recipes are files on this computer. Knox uploads none of them as a whole.
- A model reads your conversation, so the provider you choose gets it. Its rules apply to what you send there.
- With a key of Knox Chat or OpenRouter, parts of the conversation also go to that service for [judgments](network.md#judgments), also when you chat with a model of someone else. `knoxchat.jev.enabled` turns this off.
- You need no account. Knox works with a model on your own computer.

## What is on this computer

Knox keeps its data in `~/.knoxcoder`. `KNOX_GLOBAL_DIR` in the environment names another folder.

| Where | What |
|---|---|
| `sessions/` | Your chats, as you typed them, with the answers and what the tools returned |
| `memory/brain.sqlite` | [Memory Brain](memory-and-checkpoints.md#memory): conversations, facts, summaries, and recipes. Snapshots, exports and `backups/` are beside it |
| `checkpoints/` | [Checkpoints](memory-and-checkpoints.md#checkpoints): exact copies of files of your projects |
| `worktrees/`, `bg/` | Copies of a project that you opened from a checkpoint, and those of background agents |
| `org/` | Tickets, reviews, patches and the log of [the Department](department.md), once you turned it on |
| `reports/` | Drafts of the self-review of recipes, once you turned it on |
| `jobs/` | A log of each command that the agent ran, with what it printed |
| `dev_data/devdata.sqlite` | How many tokens you used, by model and time. No text |
| `.utils/repo_map.txt` | The last map of a project for `@repo-map`: its files and their main symbols |
| `globalContext.json` | Small choices, such as the selected model |
| `project-rules.json` | Your answers about the `always` rules of projects: the folder of each project, and hashes of the rules |
| `config.yaml`, `assistants/`, `rules/`, `prompts/`, `skills/`, `agents/`, `.knoxrules` | What you configured. A key that you write into `config.yaml` stays there as text; `${{ secrets.NAME }}` takes it from the environment variable `NAME` instead |

The folder also holds `extensions/`, the extensions you installed. Settings, window state and the logs, those of Knox among them, are in the editor's own folder: `~/.config/KnoxCoder`, `~/Library/Application Support/KnoxCoder` or `%APPDATA%\KnoxCoder`.

In a project, `.knoxcoder/` holds what the team shares: hooks, agents, instructions, `org/`. Knox writes there when you create or import such a file.

## Who can read it

Files are not encrypted, with these exceptions:

- **Sign-ins.** Each is one file, encrypted with AES-256-GCM, in the editor's folder. Its key is in the keychain of the system. On a Linux without a keychain the key is a file beside them that only your account can read.
- **Checkpoints**, when you turn on encryption in their settings. Contents are encrypted, names and times of files are not.
- **Exports of the memory**, when you give a password.

On macOS and Linux only your account can open `~/.knoxcoder` and the folder with the logs of the editor. Knox sets these rights each time it starts, so what an earlier version left there is covered too. New files with chats, memories, checkpoints, keys or output of commands are for you alone besides. On Windows the rights of your profile folder do the same.

Knox never changes the rights of a folder that `KNOX_GLOBAL_DIR` names and that exists: it may be shared on purpose. When other users can write to it, new files there get the rights that are usual on your system. Close it yourself if it is only yours: `chmod 700`.

A checkpoint bundle, a chat or a team bundle that you export gets the usual rights too, because it is made to be passed on.

Every program that runs as you can read these files. That includes the extensions you install and the commands the agent runs.

## Secrets in text

Knox knows the shape of common secrets: private keys, passwords in addresses, `Authorization` headers, tokens of AWS, GitHub, GitLab, Google, Slack, Stripe, npm, OpenAI, Anthropic and OpenRouter, JSON web tokens, and values of names such as `API_KEY=`. It replaces them with a mark. A secret of another shape is not found.

| Text | Secrets replaced |
|---|---|
| What tools return, before it goes into the conversation | Yes |
| Knox's log | Yes |
| Memories, summaries, recipes | Yes. A recipe is not saved at all when one of its files holds a secret |
| `/share` and the Markdown export of a chat | Yes |
| Exported team bundles | A file with a secret is left out |
| Records and messages of the Department | Yes |
| What you type and attach with `@` | No, neither in the chat's file nor on the way to the model |
| Judgments | Yes, but not in pictures |
| The output channel **Knox - LLM Prompt/Completion** | Yes. It holds each prompt with the options of the request, and is a file in the editor's log folder. Of headers it has the names, and values only of harmless ones such as `Content-Type` |
| The output channel **Knox Hooks** | Yes |
| The logs of commands in `jobs/` | Yes, each byte with a `*`, so that the places in the log stay right |
| Checkpoints and patches of the Department | No. They have to be exact |

Files whose name says that they are secret (`.env`, `*.pem`, `*.p12`, `*.pfx`, `id_rsa` and its kind, `.npmrc`, `.netrc`, `credentials.json`) are treated with more care. The agent has to ask before a tool reads one, also in Auto mode. A command in the terminal can still read them; see the [threat model](threat-model.md). Checkpoints leave the same files out, and [some more](memory-and-checkpoints.md#what-a-checkpoint-leaves-out).

## How long it stays

- **Chats** stay until you delete them. Deleting a chat also deletes its conversation from the memory. The facts learned in it stay.
- **Memories** stay until you forget them, except those with a time limit. The database has a size limit of 1 GiB (`knoxchat.memoryBrain.maxBytes`).
- **Checkpoints** are deleted after 7 days, or when there are more than 1000 or more than 1 GB of them. Those that you pinned or that something still needs stay.
- **Logs** of the editor stay for the last ten sessions. The logs of commands in `jobs/` stay for 7 days. When there are more than 100, the oldest go after a day. The log of a command that still runs, in any window, stays.

## Delete

- **One memory:** **Forget** in the Memory page, or ask the agent to forget it. Its text goes from the database, the search index, the summaries above it, and the snapshots. A pinned memory has to be unpinned first. **Archive** only hides it from search.
- **All memories:** **Knox: Wipe Memory Brain**. It also takes the pinned ones. A copy in `memory/backups` keeps your recipes, procedures and settings, without any memory. Exports that you made and copies from an upgrade (`brain-v…`, `brain.sqlite.corrupt-…`) stay: delete them yourself.
- **Checkpoints:** **Knox Checkpoints: Clean Up Old Checkpoints**, or the Checkpoints page.
- **Sign-ins:** sign out. That also deletes the key at Knox Chat or OpenRouter, when it can be reached.
- **Everything:** sign out, close KnoxCoder and delete `~/.knoxcoder`, but keep its `extensions/` if you want to keep your extensions.

## Switches

| Setting | Effect |
|---|---|
| `knoxchat.memoryBrain.enabled`, `knoxchat.memoryBrain.workspaceEnabled` | No memory, everywhere or in this project. Nothing is read or written; what is there stays until you wipe it. `KNOX_BRAIN_ENABLED=0` does the same |
| `knoxchat.jev.enabled` | No judgments |
| `knoxchat.networkMode` | Which pages and servers the agent and your `@` sources reach |
| `knoxchat.recipes.enabled`, `knoxchat.selfImprove.enabled`, `knoxchat.org.enabled` | Recipes, their self-review, the Department. All off by default |

Disabling the Knox extension in the Extensions view turns all of Knox off once the window has reloaded: no agent, no memory, no request. The files stay.

## Share

`/share` and the Markdown export write a file on this computer, with secrets replaced. **Knox: Copy Session Share Link** copies a link that opens such a file in KnoxCoder on this computer. Nothing is uploaded. Read a file before you send it to someone.

A checkpoint bundle holds the files of its checkpoint and the id of your machine. It is not encrypted. A checksum in it shows damage, but does not prove who made it.

## Other extensions

Extensions run with your rights and are not limited by Knox. Through Knox's own API they can use your models after you agreed, and the agent's tools under your permission rules. They cannot read chats, memories or keys through it.
