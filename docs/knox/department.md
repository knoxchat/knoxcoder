# The Department

The Department turns Knox into a small software organization: agents with fixed roles that work through tickets, review each other's changes and land them one after the other. Experimental and off by default.

- **You are the CEO.** You say what you want, answer questions in the inbox, and approve what is risky.
- **The Head of Engineering** takes your request in the chat, makes an epic with tickets, and reports back.
- **Seats** do the work: product manager, architect, engineering manager, tech lead, engineers, QA, security, release, SRE, writer, librarian (memory) and scouts (search).
- **Code decides, not a model.** The state of a ticket, who works on it, the budget and the order of landing are program logic. Whether something works is decided by a build, a test, or you.

The rules that always hold, with the code and tests behind them, are in the [contract](department-contract.md). What it means for security is in the [threat model](threat-model.md#the-department).

## Start

1. Turn on `knoxchat.org.enabled`, or use the **Department** tab of **Knox: Open Knox Settings**.
2. Open a folder that is the root of a git repository with at least one commit. Its tests have to pass in a fresh checkout. [Without git](#without-git) is possible too.
3. Choose **Department** in the chat and write what you want.

Before it spends tokens, Knox runs your check in a fresh checkout. If the check already fails, Knox asks whether to start anyway. If there is no check that it can run, it does not start: set `knoxchat.verifyCommand`.

**Permissions.** A seat can never do more than your mode allows, and it cannot ask you. What would ask you is refused. In Edits mode the seats therefore cannot run commands in the terminal; the check still runs. Use Auto for work that needs commands.

## How much process

Rules sort a request by its paths, size, dependencies, public API and security.

| Level | Example | What happens |
|---|---|---|
| L0 | A typo, a small change of a text | A normal answer of the agent, without a ticket |
| L1 | A bug in one module | Engineer, review, QA, landing, acceptance |
| L2 | A feature across modules | The same. A ticket whose check stays red twice starts over once from a clean checkout |
| L3 | Sign-in, permissions, migrations, public API, CI, dependencies, your `riskyPaths` | Also a design that you approve before any code, a security review, and all tests before it lands, alone |

## What happens to a change

1. An **engineer** works in a checkout of their own, inside the paths of the ticket.
2. The **tech lead** who owns the paths reviews exactly that patch. Any later change needs a new review. Nobody reviews their own work.
3. **QA** runs your check on the patch. A bug fix needs a new test. A red run cannot be talked green.
4. **Security** reviews L3 and everything that touches sensitive paths, secrets, dependencies or the start of programs. A critical or high finding stops the change.
5. The **merge queue** applies the patch to your files as they are now, in a copy, and runs the check again. Only when it is green does it write to your files, under a checkpoint that covers every file it writes.
6. The **product manager** accepts the ticket when each of its criteria has evidence that passed. What is left goes into a new ticket.

A ticket that goes back and forth stops after three review rounds and comes to you.

If your files turn red after a landing, the SRE looks for the landing that did it in copies, takes only that one back and files a ticket.

## Your part

The **Department** view has a **Board** with the tickets, the **Org chart**, your **Inbox** and the **Ledger** with tokens and cost.

| You want to | Do this |
|---|---|
| Stop all seats and keep the work | **Knox: Pause Department** |
| Go on after a pause or a crash | **Knox: Continue Department Work** |
| Throw away work that has not landed | **Knox: Stand Down Department** |
| Take back everything an epic landed | **Knox: Undo Department Epic**. Your later edits stay. If that is not possible, nothing changes |
| See why a file is as it is | **Knox: Why Is This Here?** |
| Build a specification | **Knox: Build from PRD**: Markdown with a title and a list of requirements. Each requirement is tracked to its tickets and tests |
| Give a goal for some weeks | **Knox: Set Department Goal**. A roadmap waits for your yes. Then one item at a time runs while the editor is open and the Department is idle |

One window at a time works on a folder.

## Configuration

`.knoxcoder/org/org.yaml`, which the Department tab also edits. Comments stay. Without it, a preset is used: `knoxchat.org.preset` is `auto` (`systems` for a kernel or QEMU tree, `rust` with a `Cargo.toml` at the root, else `standard`), or one of `solo`, `standard`, `systems`, `rust`.

```yaml
version: 1
preset: standard                  # where teams and seats come from when they are not below
headcount: { seatsInFlight: 3, worktrees: 6, background: 2 }   # at most 8, 32 and 2
budget:
  epicTokens: 2000000             # default; 0 = no limit
worktree:
  trees: git                      # or checkpoint, see "Without git"
  setup: npm run codegen          # runs in each new checkout
  link: [.venv, testdata]         # paths outside git to link from your folder
  linkDependencies: true          # default: link node_modules
riskyPaths: ["src/billing/**"]    # in addition to the built-in ones
dependencies:
  allowLicenses: ["GPL-3.0-only"]
  denyLicenses: ["LGPL-*"]
  audit: { npm: false, cargo: true }   # npm asks its registry, so it is off by default
teams:
  - { id: backend, name: Backend, lead: backend-lead, owns: ["src/server/**"] }
seats:
  - { id: head-of-engineering, charter: head-of-engineering }
  - { id: backend-lead, charter: tech-lead, team: backend }
  - { charter: engineer, team: backend, count: 2 }
  - { id: ui-lead, charter: tech-lead, holder: human, slaHours: 8 }
  - { id: release, charter: release }
```

An organization needs a head of engineering, a release seat, an engineer and somebody else who reviews. With a file that is not valid, the Department does not run, and the settings page says why.

- The most specific `owns` decides who reviews a path. When nobody owns it, the seat that landed there last does.
- A seat with `holder: human` is a person: the review waits in your inbox instead of going to a model.
- Links lead into your own folder. A tool that writes into a linked package changes yours.
- In a workspace with several folders, the first one holds `org.yaml` and the board. Tickets name their folder, and changes that belong together land together or not at all.

**Roles.** A role is described by a Markdown file, its charter. `.knoxcoder/org/roles/*.md` and `~/.knoxcoder/org/roles/*.md` replace the ones that ship. A charter can take rights away from a role but not add any. One with `status: candidate` gets no work.

**Hooks.** `TicketTransition`, `PreLand`, `PostLand`, `DecisionRequested`, `ReviewSubmitted` and `ReviewRequested` run [hooks](README.md#hooks). `PreLand` can refuse a landing.

### Without git

With `trees: checkpoint`, the folder needs no repository. Tickets work in exact copies of it, without what `.gitignore` excludes. The copies take up to 2 GB for each project while tickets are open. Open tickets keep the kind of checkout they started with.

### Pull requests

With `knoxchat.org.gitHosted`, a reviewed change can go to GitHub as a pull request, through your `git` and `gh`. Every push waits for your yes, and a changed patch asks again. Only the patch goes out, on a branch made from the remote's, and not your other local work. The local queue still decides what lands, and reviews on GitHub are not read.

After your yes, a release commits the changelog and makes a tag for the new version, both on this computer. It pushes nothing.

## Memory

The librarian keeps what a landing taught, as facts of this project in [Memory Brain](memory-and-checkpoints.md#memory).

- There are two kinds. **State** is true of the code ("the retry limit is in `http/retry.ts`"). **Lessons** are true for longer ("a retry here charges twice").
- **Memory follows your files.** When a landing is undone, or you restore an older checkpoint, its state facts are closed. When you go forward again, they come back. Lessons stay. Facts of yours and of other projects are never touched.
- Seats get facts, earlier landings and past findings about the files of their ticket, and say which ones they used.
- Memory is a help and never a condition: when it is off or broken, tickets move on all the same.
- With `knoxchat.org.recipeReplay` (off by default), a ticket that repeats a request word for word starts from the result that was verified before. Review, QA, security and the queue still run.

## How it changes itself

It does not, without you. After an epic, code may propose something in your inbox: a folder should belong to another team, a team needs a second reviewer, or a kind of mistake that keeps coming back deserves a specialist. A specialist starts as a candidate without work. Nothing of `org.yaml` or a charter changes before you say yes.

## Where things are

| Path | What |
|---|---|
| `.knoxcoder/org/` | `org.yaml`, `roles/`, `adr/` (decisions on architecture). For the team, in the repository |
| `~/.knoxcoder/org/` | One folder for each project: the database, patches, checkouts, records of the last 200 landings, exports. Only here |

`Knox: Export Team Bundle` takes the files in the repository and never the database. The Department tab of the settings exports the event log for an audit, with secrets replaced and a signature of this computer.

## Limits

- It uses many more tokens than the chat. A ticket without an epic has no token limit, only limits on steps.
- Results depend on your check. What the check does not test, the Department does not know.
