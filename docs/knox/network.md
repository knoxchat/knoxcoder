# Network

Every address that the code of KnoxCoder 3 can call, when, what it sends there, and how to turn it off. There is no telemetry and no crash reporter.

Three things are not in this list, because KnoxCoder does not decide where they go: extensions that you install, commands in a terminal (yours or the agent's), and links that open in your browser.

## Without a model or a sign-in

A fresh installation still calls these by itself: the update feed, and the store for updates of extensions that you installed. A file you open can add more: the schemas of JSON and TOML files, and information about npm packages. The tables below name the switch of each one that has one.

## Knox

| Address | When | What is sent | How to turn it off |
|---|---|---|---|
| The chosen model: `https://api.knoxos.com/v1/` (Knox Chat), `https://openrouter.ai/api/v1/`, `https://api.anthropic.com/v1/`, `https://api.openai.com/v1/`, or the `apiBase` in `config.yaml` | Each step of a chat, and [what else asks a model](#what-else-asks-a-model) | Your key and [the conversation](#what-a-model-gets) | Choose another model, for example one on your own machine |
| `/models` at the address of an OpenAI-compatible model | Once a day for each address and key | Your key | The same |
| `https://api.knoxos.com/v1/models`, `https://openrouter.ai/api/v1/models` | You use a model of that provider, you sign in to it, or you open **Settings > Models** or the form that adds a model; at most once a day. Both also when another model, on this computer too, is named as in these lists, `vendor/name`: what it can do may stand there | Nothing for the first; for the second your OpenRouter key when you are signed in there | Use models with other names |
| `https://api.knoxos.com/v1/systemone` or `https://openrouter.ai/api/v1/systemone` | [Judgments](#judgments) during a turn, only with a key of that service | Parts of the conversation | `knoxchat.jev.enabled` |
| `https://knoxos.com/oauth2/authorize` in the browser, then `https://api.knoxos.com/api/oauth2/` | You sign in to Knox Chat | The sign-in. It makes an API key named "KnoxStudio" in your account | Do not sign in; use a key in `config.yaml` |
| `https://api.knoxos.com/api/token/self`, `https://api.knoxos.com/api/oauth2/revoke` | You sign out of Knox Chat | The key and the token to delete | |
| `https://openrouter.ai/auth` in the browser, then `https://openrouter.ai/api/v1/auth/keys` and `/key` | You sign in to OpenRouter; `/keys/…` when you sign out | The sign-in, the key | Do not sign in |
| Any public page | The agent uses `builtin_fetch_url`, or you use `@url` | The address, and nothing of yours besides what is in it | `knoxchat.networkMode` |
| `https://google.serper.dev/search` | You use `@google` | Your query and the key you configured | `knoxchat.networkMode`, or do not configure it |
| `https://api.greptile.com/v2/query` | You use `@greptile` | Your query, the name and branch of the repository, and the keys you configured, a GitHub token among them | The same |
| `https://discord.com/api/v10` | You use `@discord` | The bot token you configured | The same |
| `https://api.github.com`, or the `domain` you configured | You use `@issue` | The token you configured, if any | The same |
| An address you wrote | You use `@http` or `/http` | Your query or prompt; for `@http` also the options you configured | The same |
| The server you configured | You use `@database` or `@postgres` | Your connection and its queries. With Microsoft Entra also `https://login.microsoftonline.com` or the identity service of the Azure machine | Do not configure it |
| `https://registry.npmjs.org` through `npm audit`, your git remote and GitHub through `git` and `gh` | [The Department](department.md), only when you turned that on | The dependencies of the project; the reviewed change, after you said yes to that push | `dependencies.audit.npm` in `org.yaml`, `knoxchat.org.gitHosted` (both off by default) |

Requests of Knox carry `User-Agent: KnoxCoder/<version>`. Those to OpenRouter also name KnoxCoder as the app (`HTTP-Referer`, `X-Title`), without anything about you or your machine. Knox sends no machine id.

An old `apiBase` at `api.knox.chat` or `api.knoxstudio.ai` is called at `api.knoxos.com`.

### What a model gets

- The instructions of Knox, the names and descriptions of its tools, and your project's own instructions.
- Your message with what you attached, and the conversation so far.
- What tools returned: files the agent read, search hits, output of commands. Known kinds of secrets are blanked in it; see [Privacy](privacy.md#secrets-in-text).
- A short description of where you are: the active file and the cursor, up to 12 open editors, up to 40 lines of `git status`, up to 8 problems, and a summary of the project.
- [Memories](memory-and-checkpoints.md) that fit the question.

A file that you attach with `@` is sent as it is.

### What else asks a model

Not only the chat. These use the chat model or the one you chose for them:

- Shortening a long conversation, the title of a chat, drafting a plan, edits with the inline prompt, applying code from the chat, slash commands and prompt files.
- Memory Brain: what to remember, how important it is, the summary of a session. It has an hourly limit. `knoxchat.memoryBrain.enabled` turns it off.
- `builtin_search_web`: Knox has no search service of its own. It asks the model to use the search of its provider.
- `knoxchat.enableInlineCompletions` (off by default): code around the cursor while you type.
- `knoxchat.recipes.autoReplay` with `ask` or `adapt` (recipes are off by default).
- [The Department](department.md) (off by default) and background agents.
- Other extensions, through VS Code's API for language models. You are asked once for each extension; **Manage Language Model Access...** changes the answer.

`knoxchat.fallbackModel` (empty by default) names a second model. It gets the conversation when the first one failed twice in a step, and when only its window is large enough for the conversation. Leave it empty when a conversation must stay with one provider.

### Judgments

Before and during a turn Knox can ask a small, fast model for advice: which skill fits, whether the answer is complete, whether the agent goes in circles, whether a quoted place supports a claim. The answer never decides whether a tool may run. It is on by default (`knoxchat.jev.enabled`) and works only with a key of Knox Chat or OpenRouter. `knoxchat.jev.model` chooses the model.

What goes there, cut to these lengths and with known secrets blanked:

- your message (8,000 characters), the last four turns (600 each) and attached pictures;
- the names and descriptions of your skills, and the start of up to three of them;
- the finished answer (4,000), and for up to three places it quotes, up to 4,000 characters of the quoted file or tool result;
- the arguments and output of the last five tool calls (400 each) when the agent repeats itself;
- up to eight old messages (1,500 each) when a conversation is shortened.

So a judgment can hold text of your files: whether a quoted place supports a claim cannot be judged without it. A picture is sent as it is. A judgment may take 2 seconds for the check of an answer and of repeated steps, and 8 for the others. After three failures in a row Knox asks nothing for five minutes. **Knox: Show Judgments Log** lists the calls.

## The network policy

`knoxchat.networkMode` is `allow` (default), `deny` or `allowlist`. With `allowlist` only the hosts in `knoxchat.networkAllowlist` are reached: exact names, or `*.example.com` for a domain and everything below it. `KNOX_NETWORK_MODE` and `KNOX_NETWORK_ALLOWLIST` in the environment win over the settings.

The policy covers `builtin_fetch_url`, `@url`, `@http`, `/http`, `@google`, `@greptile`, `@discord` and `@issue`. It also counts for the host that a server redirects to. `deny` blocks servers on this computer too; `allowlist` with `localhost` keeps those.

It does **not** cover models (their `apiBase` and `/models`), the two lists of models, judgments, sign-in, databases and Microsoft Entra, `npm audit`, `git` and `gh` of the Department, commands in a terminal, or anything of the editor: updates, the stores, schemas, npm packages, git. To keep a machine off the network, use a firewall.

Pages for the agent have more rules, whatever the policy says: only `http` and `https`, no user name in the address, only public addresses (checked again for each redirect), at most five redirects, 2 MB and 15 seconds. `KNOX_FETCH_URL_ALLOW_PRIVATE=1` in the environment allows private addresses. The agent needs no permission for a page, also in Edits mode.

Pictures of web pages in an answer are not loaded.

## The editor

| Address | When | What is sent | How to turn it off |
|---|---|---|---|
| `https://github.com/knoxchat/knoxcoder/releases/…` | 30 seconds after the start and then each hour: the update feed. When you download an update: the package | Plain requests | `update.mode`: `manual` checks only when you ask, `none` never |
| `https://api.github.com/repos/knoxchat/knoxcoder/releases/…` | Release notes, after an update or when you open them | A plain request | `update.showReleaseNotes` |
| `https://open-vsx.org` and where it keeps its files | You search, open or install an extension. For installed ones at the start and every 12 hours | Your search, the names of the extensions | `extensions.autoCheckUpdates`, `extensions.autoUpdate` for the checks |
| `https://raw.githubusercontent.com`, `https://github.com` | You open or install an extension of the Zed Community store | Plain requests | Do not use that store |
| Stores in `extensions.stores` or `extensions.gallery.serviceUrl` | As Open VSX | The same | Remove them |
| The address of a JSON schema, which the file, a setting or an extension names | You open a JSON file that has a schema | A plain request | `json.schemaDownload.enable` |
| `https://www.schemastore.org` | You open a TOML file: the built-in extension Tombi reads the list of schemas and the one that fits | Plain requests | Disable the extension |
| `https://registry.npmjs.org` | You edit or hover over a dependency in `package.json`. Types for JavaScript projects, only while a window uses tsserver (`js/ts.experimental.useTsrs` is off, for example) | Names of packages | `npm.fetchOnlinePackageInfo`, `js/ts.tsserver.automaticTypeAcquisition.enabled` |
| Your git remotes | You fetch, pull, push or clone; by itself only with `git.autofetch` (off by default) | What git sends | |
| `https://github.com/login/…` in the browser and from the editor, `https://api.github.com/user`, or your GitHub Enterprise server | You sign in to GitHub for an extension, such as the built-in one that publishes a repository | The sign-in | Do not sign in |
| `https://api.github.com/gists/…` | An extension reads a public gist through the editor | The id of the gist | |
| `https://github.com/github/gitignore/…` | You use the command that adds a `.gitignore` | A plain request | |

The update check runs only in a packaged app, and not in the Flatpak or the Snap. `network.meteredConnection` lets it wait on a metered connection. What you open yourself, such as a web page in the editor, a profile or an extension from an address, or a debugger for another machine, goes where you point it.

Report Issue opens a page in your browser. Nothing is sent until you send it there.

## Proxies and certificates

Knox uses `requestOptions.proxy` of a model in `config.yaml`, else the proxy of the editor (`http.proxy`, then the proxy variables of the environment, then that of the system; on Linux the desktop is asked for it through its portal). It never uses a proxy for the machine itself, and none of the editor's with `http.proxySupport` set to `off`. When the proxy of the editor wants a login, Knox uses the Kerberos ticket of your system (on Linux with `libgssapi_krb5.so.2`, if the system has it) or the name and password that you gave the editor for it, else the editor asks for them. A login in the address of the proxy counts too. `requestOptions` also takes `caBundlePath`, a client certificate, and `verifySsl: false`, which turns the check of certificates off for that model.

With a proxy, the proxy looks up the names of pages for the agent. Knox still looks up each name itself first and refuses what is or leads to a private address, so such a request never reaches the proxy. But the proxy gets the name and not the address that was checked, and Knox cannot see what the proxy finds: a name that means something else there, or that changes between the two lookups, gets through. Block private addresses in the proxy too.

Update checks use `curl`, which follows the proxy variables of the environment (`HTTPS_PROXY`) and not `http.proxy`.

## Work offline

Knox works without the network with a model on your own machine. Memory, search, checkpoints and recipes never need the network, apart from the model they ask.

```json
{
  "knoxchat.jev.enabled": false,
  "knoxchat.networkMode": "deny",
  "update.mode": "none",
  "update.showReleaseNotes": false,
  "extensions.autoCheckUpdates": false,
  "extensions.autoUpdate": false,
  "json.schemaDownload.enable": false,
  "npm.fetchOnlinePackageInfo": false,
  "js/ts.tsserver.automaticTypeAcquisition.enabled": false
}
```

With a model of Knox Chat or OpenRouter in `config.yaml`, its list of models is still asked for. Without a network that fails with a line in the log, and Knox uses the last list it has.
