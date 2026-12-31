# Recipes

A recipe is work that Knox did, checked, and can do again: the files it wrote, the commands it ran, and the check that passed. Experimental and off by default.

Sending the same message twice makes no recipe. A recipe comes from a turn that changed files and then passed a check.

## Turn it on

Open the Memory page, **Settings**, **Reuse verified work (experimental)**. The settings are the same as in `settings.json`.

| Control | Setting | Values |
|---|---|---|
| **Remember verified work** | `knoxchat.recipes.enabled` | Off by default |
| **Reuse a recipe on a repeat task** | `knoxchat.recipes.autoReplay` | `off` (default), `ask`, `exact`, `adapt` |
| **Let Knox review its own history** | `knoxchat.selfImprove.enabled` | Off by default |

What the values of `autoReplay` do when a verified recipe fits a request:

| Value | In the settings | What happens |
|---|---|---|
| `off` | **Off** | The recipe is shown to the model as an example |
| `ask` | **Ask me first** | You see a preview and choose. For a close match, one model call plans a small change first |
| `exact` | **Automatic** | An identical match is applied without a question and without a model. With slots to fill or changes to merge you see a preview. A close match is only an example for the model |
| `adapt` | **Adapt close matches** | As `exact`, and for a close match one model call plans a small change, which you always see first |

## From a turn to a recipe

Knox saves a turn as a **candidate** when all of this is true:

1. The agent changed files of the project.
2. A check passed after the last change: diagnostics, a build or tests.
3. The turn has a checkpoint.
4. No changed file is a secret or holds one, none is binary, none is over 512 KB, and all together are under 2 MB.

Lock files and build output are left out unless your request names them. Of a turn with more than 50 files a recipe keeps the files that your request names, or else the first 50. Up to eight commands are kept, and none that uses the network, holds a secret or is denied as dangerous.

The **Recipes** tab of the Memory page says why the last turn was not saved.

What you changed yourself before the message is not part of the recipe. The [Department](department.md) saves each change that it lands as a candidate, also when **Remember verified work** is off.

A candidate is never applied. It becomes **verified** when you accept the result (**Save as recipe**, **Verify**, or accepting the change), or when the same work passed a check a second time.

After two similar successes, such as "create a Button component" and "create a Card component", Knox keeps one recipe with a **slot** for what differs.

## When a recipe is applied

Knox compares your request with the verified recipes of this project by words, by linked memories, and by the files you name or have open. There is no model in this step. When several fit, Knox asks first.

You always see a preview first when a slot gets another value, a file has changed, several recipes run in a row (at most three), or the recipe has only commands. In the preview you can leave out files. Files that the recipe did not have stay out until you check them.

Then, in this order:

1. Knox takes a checkpoint. Without one, or without a check in the recipe, nothing is applied.
2. It writes the files and runs the commands, by the rules of the [command guard](threat-model.md#commands). A file that has changed since the preview is not overwritten.
3. It runs the check of the recipe again.
4. When something fails, the files go back to the checkpoint and the model goes on with the task.

**Undo** in the chat takes a replay back. A change that a model adapted also stands on a checkpoint branch of its own, `what-if/…`.

**One yes counts for the whole replay.** The single writes, commands and the check do not ask again, also in Edits mode, and with `exact` an identical match does not ask at all. The policy still applies. Choose `ask` if you want to see every replay first.

## Keep and remove

- A recipe that you undo within ten minutes, or whose check fails twice, goes into **quarantine** and is not used. **Restore** makes it a candidate again.
- **Retire** ends a recipe for good. Knox deletes retired ones after 30 days and quarantined ones after 90.
- **Use in all projects** needs your consent and at least one condition, such as a file or a dependency. Each project checks it before a replay.
- After three clean replays you can save a recipe as a [skill](README.md#skills): a list of its steps, without the contents of files.
- `@recipe` adds a recipe to a message. The agent can list recipes and propose one, and you approve it.

## Review of its own history

With `knoxchat.selfImprove.enabled`, Knox looks at recorded failures while it is idle. It remembers an error that came three times in 30 days, puts recipes that fail into quarantine, and merges those that are identical. Proposals to combine recipes are drafts in `~/.knoxcoder/reports`. Nothing is sent anywhere.

## Privacy

Recipes are in the memory database, with known secrets replaced. The contents of their files are in checkpoints. A recipe leaves the computer only in a checkpoint bundle or a team bundle that you export. Imported recipes start as candidates.
