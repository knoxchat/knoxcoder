# Memory and checkpoints

**Memory** is what Knox knows. **Checkpoints** are what your files were. Both stay on this computer, and a checkpoint can bring back the two together.

## Memory

Memory Brain keeps facts, decisions and preferences from your chats and gives the ones that fit to later chats. It is on by default. Open it with **Knox: View Memory**.

- Knox remembers what you tell it, what the agent stores with `builtin_memory`, and what it draws from a conversation by itself. A model can help to choose what is worth keeping; without one, rules do it.
- Before each answer it searches the memory with the words of your message and adds the best hits to the prompt, at most 4,096 tokens (`KNOX_MEMORY_INJECT_CAP` makes that smaller). The chat shows which ones.
- The search uses words, not meaning: full text, similar spelling, synonym rules, and links between names. There are no embeddings and no vector database, and a model never ranks memories.
- Lasting preferences ("answer in British English") go into every prompt, at most six.
- A memory about a file in the project is checked against the file. When the code changed, the memory carries a note; when the file is gone, the memory is closed.
- A memory belongs to its project. Two clones of one repository share theirs. **Memory Scope** in the settings of the page searches all projects instead.
- While nothing happens, Knox tidies up: it merges duplicates, writes summaries and closes facts that a later one contradicts. It deletes nothing.

### Look at it and change it

| You want to | Do this |
|---|---|
| See, search and edit memories | The Memory page |
| Correct one | Say so in the chat, or edit it on the page |
| Always have one at hand | **Pin** it |
| Hide one from search | **Archive** it. You can undo that |
| Remove one for good | **Forget** it. Pinned ones have to be unpinned first |
| Remove all | **Knox: Wipe Memory Brain** |
| Save or move all | **Knox: Export Memory Brain** |
| Turn it off | `knoxchat.memoryBrain.enabled`, or `knoxchat.memoryBrain.workspaceEnabled` for one project |

What forgetting and wiping reach is in [Privacy](privacy.md#delete).

## Checkpoints

A checkpoint is a copy of the files of a folder at one moment. Checkpoints do not need git and do not touch your repository. Open them with **Knox: View Checkpoints**.

Knox takes one:

- before the first tool of a turn that changes files or runs programs;
- after the reply, when files changed since the last checkpoint: the restore button below a reply goes back to this one (`knox_view/src/controller/checkpoints.rs`, `ensure_checkpoint`);
- while you work: when files changed, at the latest after five minutes (`knox.checkpoints.auto.enabled`);
- before it restores, switches or merges, so that you can go back;
- when you ask: **Knox Checkpoints: Create Checkpoint**.

If the checkpoint of a turn fails, the agent goes on without it, and Knox tells you. Its log says why.

### What a checkpoint leaves out

**A restore does not bring these back, and does not remove them**, also when an older checkpoint still has one of them.

- Files with secrets by name: `.env`, `.env.*`, `*.pem`, `*.p12`, `*.pfx`, `*.ppk`, private keys of SSH (`id_rsa`, `id_dsa`, `id_ecdsa`, `id_ed25519`), `.npmrc`, `.pypirc`, `.netrc`, `.git-credentials`, `.pgpass`, `credentials.json`, and also `*.key`, `*.keystore`, `*.jks` and `secrets.*`.
- The lock files `package-lock.json`, `yarn.lock` and `Cargo.lock`.
- `.git`, `node_modules`, `dist`, `build`, `out`, `target`, `coverage`, `.vscode`, `.idea`, `*.log`, and similar output.
- Archives, programs and videos, and files over 5 MB (`knox.checkpoints.maxFileSizeBytes`).
- What `.gitignore` and `.knoxignore` exclude. `~/.knoxcoder/.knoxignore` counts for all projects.

A `.knoxignore` in the project can take a file back in, for example with `!.env`. The checkpoint then holds its secrets as they are.

What a command changes outside the project, in a database or on a server, is not in a checkpoint either.

### Go back

- **Restore Checkpoint** brings the files to that moment. Files that came later are deleted; in the dialog of the Checkpoints page they stay unless you tick them. Knox first makes a checkpoint of the files as they are; if that fails, nothing is restored. Either all files are written or none.
- **Restore with memory** also brings the memory to that moment: facts, recipes and their record as they were, and without what this chat said later. Without it the memory stays as it is.
- **Undo** and **Redo** step through the last changes.
- A single file can go back alone, from its history or a comparison.

### Work with the history

| You want to | Command (category Knox Checkpoints) | Good to know |
|---|---|---|
| Put changes aside | **Stash Working Tree**, **Pop Stash**, **Show Stash** | A pop that meets other edits changes nothing |
| Go to another line of work | **Switch Checkpoint Branch**, **Check Out Checkpoint** | Open changes are stashed first (`knox.checkpoints.autoStashOnCheckout`); with that off, Knox refuses |
| Take over one change | **Cherry-pick Checkpoint** | |
| Undo one change and keep later ones | **Revert Checkpoint** | |
| Settle a conflict | **Continue Merge**, **Abort Merge** | Conflicts are marked in the files as git does it |
| See who wrote a line | **Blame File** | Follows renamed files (`knox.checkpoints.blame`) |
| Try an old state | **Open Checkpoint in Worktree** | A folder of its own in `~/.knoxcoder/worktrees`, at most four, up to 500 MB each |
| Find the change that broke something | The bisect commands | Each step is a worktree; your files stay |
| Pass a change on | **Export Checkpoint Patch**, **Apply Checkpoint Patch** | Binary files are left out of a patch, and the patch names them |

The agent has the same through `builtin_workspace_checkpoint`. It may look by itself, but has to ask for everything that changes files or checkpoints, also in Auto mode.

### Space

By default Knox keeps checkpoints for 7 days, at most 1000 and at most 1 GB. The next checkpoint takes over the files of one that goes. Checkpoints that you pinned, and those that a stash, a merge, a recipe or [the Department](department.md) needs, stay.

`knox.checkpoints.encryptAtRest` encrypts the contents of new checkpoints. Names of files stay readable.

## How the two belong together

For people who change the code. `knox_brain` and `knox_checkpoints` do not know each other. They share one id, through `knox_types`.

| What | Where | What it is for |
|---|---|---|
| File checkpoint | `~/.knoxcoder/checkpoints` | The bytes of files. Recipes keep only their hashes |
| Snapshot of the memory | `brain_checkpoints` in the database, with a JSON file beside it | The knowledge at one moment: facts, graph, procedures, tags, recipes, outcomes. Never turns or sessions |
| Link | `workspace_checkpoint_id` of the snapshot | One action can restore both |

Rules:

1. **Neither is the other.** A file checkpoint is not a memory, and a snapshot holds no files. Neither counts as more context for a model.
2. **A checkpoint that Knox did not take by itself also takes a snapshot of the memory** and leaves a memory that names it. Those whose message id starts with `auto-` do not. (`knox_checkpoints/src/engine/create.rs`, `knox_brain/src/soul/journal.rs::pin_checkpoint`)
3. **The snapshot never stops the checkpoint.** With the memory closed or broken, the files are still saved.
4. **Going back in memory is a choice.** `rewind_memory` is off by default. With it, Knox takes the linked snapshot, else the last one before that moment (`knox_brain/src/soul/journal.rs::rewind`). When that fails, the files stay restored and Knox says so.
5. **Snapshots with a link are not cleaned up.** They go with their checkpoint (`knox_brain/src/soul/journal.rs::forget_checkpoint`).
6. **Name it, do not paste it.** A prompt may name a checkpoint by its id. It never gets a snapshot, a list of all files, or the contents of a worktree.
7. **Erasing reaches snapshots.** What was forgotten does not come back with a rewind (`knox_brain/src/store/erasure.rs::erase`).
8. **Search stays lexical**, for memories, recipes and code: no embeddings, no vector index, no ranking by a model.
