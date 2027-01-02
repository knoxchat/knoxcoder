# Known issues in version 3

For what the editor does not have yet, see [coverage](../coverage.md). Risks that are accepted on purpose are in the [threat model](threat-model.md#accepted-risks).

## Safety

- **The command guard can be bypassed.** It knows many dangerous commands, but not commands that are hidden in encoded text, in a `make` recipe or in a script. In Auto a script that the agent has just written runs without a question.
- **Edits mode does not ask for everything that runs.** The check after an edit, hooks, the command that you let `/cmd` write, and the replay of a [recipe](recipes.md#when-a-recipe-is-applied) do not ask for each command. The check and the hooks can come from the project: see [Files that configure Knox](threat-model.md#files-that-configure-knox).
- **Secrets are found by their shape.** One that looks like ordinary text is not replaced, also not in the prompt log and the logs of commands. What Knox 2.x or an earlier 3.0 wrote there is not cleaned afterwards. See [Privacy](privacy.md#secrets-in-text).

## Agent

- **No remote windows.** Knox does not run in a window that is connected over SSH, WSL or a dev container.
- **`@web` works only with models that can search the web.** Knox has no search service of its own.
- **Checkpoints leave out lock files**, so going back does not undo a change to `package-lock.json`, `yarn.lock` or `Cargo.lock`. See [what a checkpoint leaves out](memory-and-checkpoints.md#what-a-checkpoint-leaves-out).
- **Background agents end with the window.**
- **Suggestions while you type are off by default.** They use a chat model, not one made for filling in code.
- **Packages for `config.yaml` come from your disk only.** A package that is not in `~/.knoxcoder/registry` is an error.
- **A general question can bring up a memory** that only shares some words with it.

## Department

- Without git (`trees: checkpoint`), a checkout of a large folder takes longer, because it is a copy.
- Reviews on GitHub are not read back.
- The inbox shows only what waits for your answer. The reports to you, such as the trace of a specification, the weekly report, a retro or an incident, are memos in the Department's database. You can read those that name a ticket in the details of that ticket, but not the weekly report and the retro.
- A ticket without an epic has no token limit.

## Packages

- The Windows installers are not signed yet, so Windows can warn about them.
- Flatpak and Snap do not update themselves.

## Interface

- Knox is in English and Chinese only. In a Chinese editor the names of its commands from the Command Palette and its settings in the Settings editor are still mostly in English.
- Use with a screen reader has not been checked with VoiceOver or NVDA.
