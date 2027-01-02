# Upgrade from 2.x to 3

The changes for users are in the [changelog](../../CHANGELOG.md). This page says what happens to your data.

## Install

Install 3 over 2.x. [Packages](../packaging.md#upgrade-from-2x) has the steps for each system. macOS needs version 13 or later.

**On a Mac, check your macOS before you restart to update.** 2.x installs version 3 by itself, also on macOS 12, where version 3 does not start. If you stay on macOS 12, set `update.mode` to `none` in 2.x.

For macOS, version 3 is another app (`com.knoxcoder.knoxcoder`, before `com.knox.knoxcoder`). An updated 2.x keeps the old id until the update after that; with the disk image you have the new id at once. When the id changes, macOS asks again for permissions that you gave to 2.x. Policies that a configuration profile of your company sets for the old id still count, but a profile that grants permissions of macOS has to name the new id, too.

Make a copy of `~/.knoxcoder` first if its chats and memories matter to you.

## What stays

| What | Where |
|---|---|
| Settings, keybindings, profiles, open windows | The same folder: `~/.config/KnoxCoder`, `~/Library/Application Support/KnoxCoder` or `%APPDATA%\KnoxCoder` |
| Extensions | `~/.knoxcoder/extensions` |
| Chats, memory, checkpoints, recipes, models, rules, skills, the Department | `~/.knoxcoder` |
| Files in your projects | `.knoxcoder/`, `.knoxrules`, `.knoxignore` and `AGENTS.md` are read as before. Their `always` rules now need your yes |

Settings and commands keep their ids. Of the commands that the Command Palette, the menus and the keybindings know, only four are gone: `knoxchat.acceptSuggestion`, `knoxchat.rejectSuggestion`, `knoxchat.acceptAllSuggestions` and `knoxchat.rejectAllSuggestions`. Some that only the code of 2.x ran by their id, such as `knox.showDiff`, are gone too.

**Sign-ins and keys** are copied once, at the first start, from 2.x into the secret store of your system. macOS can ask you to allow it. If some cannot be read, Knox says how many, and you sign in again. Passwords that the editor itself saved, such as the one of a proxy, are asked for again.

## What changes

- **Remote tunnels are gone.** The installer removes a tunnel service of 2.x on Windows.
- **Workspace Trust counts.** With `security.workspace.trust.enabled`, Knox does not run in a folder that you do not trust.
- **Other extensions** reach fewer parts of Knox, and a tool that one of them asks for needs your yes.
- **Edits asks more often.** An `always` rule in a file of a project counts only after you agreed to it, and a build asks when it runs a command or a script of the project.
- **Agents that Knox starts, and seats of the Department, follow the mode of the chat.** What would ask you is refused.
- **`@database` checks the certificate of a SQL Server**, and for MySQL also the name in it. For a certificate of your own, name its authority in the connection, or turn the check off there. TLS older than 1.2 does not work.
- **Pictures from the web are not loaded** in answers.
- **Report Issue** opens the browser.
- **JavaScript and TypeScript** use another language server, which needs a tenth of the memory. It does not download the types of packages for JavaScript projects by itself. The first refactoring that you ask for brings the server of 2.x back until the window reloads. Set `js/ts.experimental.useTsrs` to `false` to use that one always.
- What the editor leaves out of VS Code or has not finished is in [coverage](../coverage.md).
- These settings do nothing: `knoxchat.sandbox`, `knoxchat.sharedLoop`, `knoxchat.trustedGitRemotes`, `knox.checkpoints.smart.maxCheckpoints`.

## Go back

Install 2.3 again. It reads the same data:

- Version 3 adds to the memory database and removes nothing from it.
- Chats and checkpoints have the same format.
- `config.yaml` is not rewritten by the upgrade. When you change a model in the settings, a copy of the old file stays as `config.yaml.vpre-edit.bak`.
- The sign-ins of 2.x stay where they were. A sign-in that you made in version 3 is not in 2.x.

A file that Knox cannot read as its own format is copied before it is written again: a chat to `<file>.v<version>.bak`, the memory to `~/.knoxcoder/memory/backups`.
