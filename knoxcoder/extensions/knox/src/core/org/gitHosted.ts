/**
 * Git-hosted mode (ORG-146): mirror change requests to real pull requests.
 *
 * Opt-in twice: `knoxchat.org.gitHosted` must be on, and every push is a
 * DecisionRequest the CEO approves (contract, out of scope: no push, PR,
 * or tag without a CEO decision). Local mode stays the default, and the
 * local merge queue still decides what lands; the PR is a mirror for
 * people who review on GitHub.
 *
 *  - `proposePrMirrors` (after an epic run): every change request that a
 *    reviewer approved (approved, queued, or landed) gets one `pr.mirror`
 *    decision per diff head. A new head is a new push, so a new decision.
 *    A declined head is never asked again.
 *  - The `pr.mirror` handler re-checks at approval time: the head is still
 *    the one the CEO saw, the change touches neither `.knoxcoder/**` nor
 *    `.git/**`, and the patch (hash-checked) holds no secret. Then, with no
 *    shell (`git` and `gh` argv only):
 *      1. a detached temporary worktree at `<remote>/<base>`, so the user's
 *         uncommitted local state is never pushed (only the ticket's patch);
 *      2. `git apply --index` the patch, commit `KX-n: title`;
 *      3. `git push --force-with-lease <remote> HEAD:refs/heads/<branch>`;
 *      4. `gh pr view` or `gh pr create`, then one `gh pr comment` with the
 *         reviews and test reports bound to this head;
 *      5. remove the temporary worktree; a `PR:` memo records the URL.
 *    A patch that only applies on top of uncommitted local work is refused.
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { containsSecret, redactSecrets } from "../util/redactSecrets";
import type { BoardContext } from "./board";
import { registerDecisionEffect, type DecisionEffectOutcome } from "./decisionEffects";
import { seatsWithRole, type Department } from "./department";
import { readPatch } from "./stages/common";
import { ORG_SCHEMA_VERSIONS, testReportPassed, type ChangeRequest, type DecisionRequest, type Memo } from "./types";

export const PR_MEMO_SUBJECT = /^PR: (CR-\d+) (\S+)/;
const MIRRORED_STATES: ReadonlySet<ChangeRequest["state"]> = new Set(["approved", "queued", "landed"]);
const PROTECTED = [".knoxcoder/", ".git/"];

export interface GitHostedSettings {
  /** Git remote to push to. Default `origin`. */
  remote?: string;
  /** Base branch for the PR. Empty = the remote's default branch. */
  base?: string;
}

const REF_RE = /^[A-Za-z0-9][A-Za-z0-9._/-]{0,199}$/;
const safeRef = (r: string) => REF_RE.test(r) && !r.includes("..") && !r.endsWith(".lock") && !r.endsWith("/");

/** One `pr.mirror` decision per approved change request head that has none yet. */
export async function proposePrMirrors(dep: Pick<Department, "store" | "chart" | "now">, settings: GitHostedSettings = {}): Promise<DecisionRequest[]> {
  const remote = settings.remote?.trim() || "origin";
  const base = settings.base?.trim() ?? "";
  if (!safeRef(remote) || (base && !safeRef(base))) {
    return [];
  }
  const asked = (await dep.store.list("decision")).rows.filter((d) => d.effect?.kind === "pr.mirror");
  const from = (seatsWithRole(dep.chart, "release")[0] ?? seatsWithRole(dep.chart, "head-of-engineering")[0])?.seat.id ?? "release";
  const out: DecisionRequest[] = [];
  for (const cr of (await dep.store.list("changeRequest")).rows.sort((a, b) => a.createdAt - b.createdAt)) {
    if (!MIRRORED_STATES.has(cr.state) || asked.some((d) => d.effect?.ref === cr.id && d.effect.data?.head === cr.headDiffHash)) {
      continue;
    }
    if (!safeRef(cr.branch) || Object.keys(cr.diffstat).some((p) => PROTECTED.some((x) => p.startsWith(x)))) {
      continue;
    }
    const ticket = await dep.store.get("ticket", cr.ticketId).catch(() => undefined);
    const files = Object.keys(cr.diffstat);
    const decision: DecisionRequest = {
      schemaVersion: ORG_SCHEMA_VERSIONS.decision as 1,
      id: await dep.store.nextId("decision"),
      from,
      question: `Push ${cr.id} (${cr.ticketId}${ticket ? ` ${ticket.title}` : ""}, ${files.length} file(s), diff ${cr.headDiffHash.slice(0, 12)}) to ${remote} as ${cr.branch} and open or update its pull request${base ? ` against ${base}` : ""}?`.slice(0, 2_000),
      options: [
        { id: "approve", label: `Push to ${remote} and open the PR`.slice(0, 200), consequence: "Only this change's patch is pushed, on a branch from the remote base; your local uncommitted work is not." },
        { id: "decline", label: "Keep it local" },
      ],
      blocking: [],
      effect: { kind: "pr.mirror", ref: cr.id, data: { head: cr.headDiffHash, remote, base, files: files.join("\n").slice(0, 8_000) } },
      state: "open",
      createdAt: dep.now(),
    };
    out.push(await dep.store.put("decision", decision, { actor: from, reason: "git-hosted mirror" }));
  }
  return out;
}

export interface CommandResult {
  ok: boolean;
  stdout: string;
  stderr: string;
}

export interface GitHostedPorts {
  /** `knoxchat.org.gitHosted` right now: turning it off refuses pushes already proposed. */
  enabled: () => Promise<boolean>;
  workspaceDir: () => Promise<string>;
  /** Run `git` or `gh` with argv (no shell). */
  run: (cmd: "git" | "gh", args: string[], cwd: string) => Promise<CommandResult>;
  /** Parent of the temporary worktree. Default: the OS temp dir. */
  tmpRoot?: () => string;
}

/** The PR URL already recorded for a change request, if any. */
export async function mirroredPrUrl(store: Department["store"], crId: string): Promise<string | undefined> {
  const memos = (await store.list("memo")).rows.filter((m) => PR_MEMO_SUBJECT.exec(m.subject)?.[1] === crId);
  return memos.sort((a, b) => b.createdAt - a.createdAt).map((m) => PR_MEMO_SUBJECT.exec(m.subject)![2])[0];
}

async function reviewComment(ctx: BoardContext, cr: ChangeRequest): Promise<string> {
  const reviews = (await ctx.store.list("review")).rows.filter((r) => r.changeRequestId === cr.id && r.diffHash === cr.headDiffHash);
  const reports = (await ctx.store.list("testReport")).rows.filter((r) => r.ticketId === cr.ticketId && r.diffHash === cr.headDiffHash);
  const lines = [`Knox Department, ${cr.id} at diff \`${cr.headDiffHash.slice(0, 12)}\` (local review; it does not approve this PR on GitHub).`, ""];
  for (const r of reviews) {
    lines.push(`**${r.reviewer}**: ${r.verdict.replace("_", " ")}`);
    for (const f of r.findings) {
      lines.push(`- ${f.severity} \`${f.file}${f.line ? `:${f.line}` : ""}\`: ${f.message}`);
    }
  }
  for (const t of reports) {
    lines.push(`**${t.seat}** (QA): ${testReportPassed(t) ? "green" : "red"}${t.runs.length ? `, ${t.runs.map((x) => `\`${x.command}\` ${x.oracle.passed ? "pass" : "fail"}`).join(", ")}` : ""}`);
  }
  if (!reviews.length && !reports.length) {
    lines.push("No review on this head yet.");
  }
  return redactSecrets(lines.join("\n")).slice(0, 60_000);
}

/** The `pr.mirror` handler. Returns an unregister function. */
export function registerPrMirror(ports: GitHostedPorts): () => void {
  return registerDecisionEffect("pr.mirror", (ctx, effect) => mirrorChangeRequest(ctx, effect, ports));
}

export async function mirrorChangeRequest(ctx: BoardContext, effect: NonNullable<DecisionRequest["effect"]>, ports: GitHostedPorts): Promise<DecisionEffectOutcome> {
  if (!(await ports.enabled())) {
    return { ok: false, message: "git-hosted mode is off (knoxchat.org.gitHosted); nothing was pushed" };
  }
  const cr = await ctx.store.get("changeRequest", effect.ref).catch(() => undefined);
  if (!cr) {
    return { ok: false, message: `no change request ${effect.ref}` };
  }
  if (effect.data?.head !== cr.headDiffHash) {
    return { ok: false, message: `${cr.id} has a new head since you were asked; a new decision will ask about it` };
  }
  if (!MIRRORED_STATES.has(cr.state)) {
    return { ok: false, message: `${cr.id} is ${cr.state}; only reviewed changes are mirrored` };
  }
  const remote = effect.data?.remote || "origin";
  let base = effect.data?.base ?? "";
  if (!safeRef(remote) || !safeRef(cr.branch) || (base && !safeRef(base))) {
    return { ok: false, message: "the remote, base, or branch name is not a plain ref" };
  }
  if (Object.keys(cr.diffstat).some((p) => PROTECTED.some((x) => p.startsWith(x)))) {
    return { ok: false, message: `${cr.id} touches .knoxcoder/ or .git/; it is never pushed` };
  }
  const patch = readPatch(cr);
  if (patch === undefined || !cr.patchPath) {
    return { ok: false, message: `${cr.id} patch is missing or does not match its hash` };
  }
  if (cr.source === "checkpoint" && /^Binary files .* differ$/m.test(patch)) {
    // ORG-197: the change text of a checkpoint tree names binary files by hash; git could not apply it.
    return { ok: false, message: `${cr.id} changes a binary file; commit it yourself, it is not mirrored` };
  }
  if (containsSecret(patch)) {
    return { ok: false, message: `${cr.id} patch contains what looks like a secret; not pushed` };
  }
  const ticket = await ctx.store.get("ticket", cr.ticketId).catch(() => undefined);
  const ws = await ports.workspaceDir();
  if (!ws) {
    return { ok: false, message: "no workspace folder" };
  }
  const git = (args: string[], cwd = ws) => ports.run("git", args, cwd);
  const gh = (args: string[]) => ports.run("gh", args, ws);
  const step = (what: string, r: CommandResult) => (r.ok ? undefined : `${what} failed: ${redactSecrets((r.stderr || r.stdout).trim()).slice(0, 500)}`);

  if (!base) {
    const head = await git(["symbolic-ref", "--short", `refs/remotes/${remote}/HEAD`]);
    base = head.ok ? head.stdout.trim().replace(new RegExp(`^${remote}/`), "") : "";
    if (!base || !safeRef(base)) {
      return { ok: false, message: `could not tell ${remote}'s default branch; set the base branch` };
    }
  }
  const fetched = await git(["fetch", "--no-tags", remote, base]);
  if (!fetched.ok) {
    return { ok: false, message: step(`git fetch ${remote} ${base}`, fetched)! };
  }
  const tmp = fs.mkdtempSync(path.join(ports.tmpRoot?.() ?? os.tmpdir(), "knox-pr-"));
  fs.rmSync(tmp, { recursive: true, force: true });
  const added = await git(["worktree", "add", "--detach", tmp, `${remote}/${base}`]);
  if (!added.ok) {
    return { ok: false, message: step("git worktree add", added)! };
  }
  try {
    const applied = await git(["apply", "--index", "--whitespace=nowarn", cr.patchPath], tmp);
    if (!applied.ok) {
      return { ok: false, message: `${cr.id} does not apply on ${remote}/${base} (it may build on uncommitted local work; commit that first): ${step("git apply", applied)}` };
    }
    const title = `${cr.ticketId}: ${ticket?.title ?? cr.id}`.slice(0, 200);
    const committed = await git(["commit", "--no-verify", "-m", title, "-m", `Knox Department ${cr.id}, diff ${cr.headDiffHash.slice(0, 12)}.`], tmp);
    const fail1 = step("git commit", committed);
    if (fail1) {
      return { ok: false, message: fail1 };
    }
    const sha = (await git(["rev-parse", "HEAD"], tmp)).stdout.trim();
    const pushed = await git(["push", "--force-with-lease", remote, `HEAD:refs/heads/${cr.branch}`], tmp);
    const fail2 = step("git push", pushed);
    if (fail2) {
      return { ok: false, message: fail2 };
    }
    const viewed = await gh(["pr", "view", cr.branch, "--json", "url", "--jq", ".url"]);
    let url = viewed.ok ? viewed.stdout.trim() : "";
    if (!/^https:\/\/\S+$/.test(url)) {
      const body = redactSecrets(
        [
          ticket?.description || "",
          ticket?.acceptance.length ? `\n**Acceptance**\n${ticket.acceptance.map((a) => `- [${a.met ? "x" : " "}] ${a.text}`).join("\n")}` : "",
          `\n_Mirrored by the Knox Department (${cr.id}). The local merge queue decides what lands._`,
        ].join("\n"),
      ).slice(0, 60_000);
      const created = await gh(["pr", "create", "--head", cr.branch, "--base", base, "--title", title, "--body", body]);
      const fail3 = step("gh pr create", created);
      if (fail3) {
        return { ok: false, message: `pushed ${cr.branch} (${sha.slice(0, 12)}), but ${fail3}` };
      }
      url = created.stdout.trim().split(/\s+/).find((w) => /^https:\/\//.test(w)) ?? "";
    }
    if (url) {
      await gh(["pr", "comment", url, "--body", await reviewComment(ctx, cr)]);
    }
    const memo: Memo = {
      schemaVersion: ORG_SCHEMA_VERSIONS.memo as 1,
      id: await ctx.store.nextId("memo"),
      from: "ceo",
      to: { kind: "seat", seat: (seatsWithRole(ctx.chart, "release")[0] ?? seatsWithRole(ctx.chart, "head-of-engineering")[0])?.seat.id ?? "release" },
      subject: `PR: ${cr.id} ${url || "(no url)"}`.slice(0, 200),
      body: `Pushed ${cr.branch} at ${sha} to ${remote} (base ${base}).`,
      links: [cr.id, cr.ticketId],
      createdAt: ctx.now?.() ?? Date.now(),
    };
    await ctx.store.put("memo", memo, { actor: "ceo", reason: "pull request mirrored" });
    return { ok: true, message: `${cr.id} pushed as ${cr.branch} (${sha.slice(0, 12)})${url ? `: ${url}` : ""}`, changed: [memo.id] };
  } finally {
    await git(["worktree", "remove", "--force", tmp]);
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}
