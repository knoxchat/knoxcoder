/**
 * Command-palette entry points for 2.0 product gaps (P1-3, P1-7):
 * team bundles, custom agents, hook test, Memory Brain export/wipe,
 * background agents, and the grouped Knox settings filter.
 */

import * as fs from "node:fs";
import * as path from "node:path";

import * as vscode from "vscode";

import {
  bundleKeyId,
  exportTeamBundle,
  generateBundleKeyPair,
  importTeamBundle,
  parseTeamBundle,
  recipeSkillFiles,
  signTeamBundle,
  verifyTeamBundle,
} from "core/config/teamBundle";
import { getKnoxGlobalPath } from "core/util/paths";
import { createBrainRecipePort } from "core/org/recipes";
import {
  WORKSPACE_CUSTOM_AGENTS_DIR,
  loadCustomAgents,
  parseCustomAgent,
} from "core/tools/subagent/customAgents";
import {
  bgRoot,
  discardJob,
  formatJobLine,
  listJobs,
  loadJob,
  mergeJob,
} from "core/cli/background";
import { groupKnoxSettings, settingsSearchQuery } from "core/config/settingGroups";
import { HOOK_EVENTS, type HookEvent } from "core/hooks/hooks";
import { getWorkspaceHookRunner } from "core/hooks/workspaceHooks";
import { BrainManager } from "core/context/memory/brain/BrainManager";
import { localPathOrUriToPath } from "core/util/pathToUri";
import { buildSessionShareUri } from "core/util/sessionShareLink";

import type { Core } from "core/core/Core";
import {
  DEFAULT_PERMISSION_MODE,
  type PermissionMode,
} from "core/agent/permissions";

import { VsCodeIde } from "./VsCodeIde";
import { primaryWorkspaceFsPath } from "./util/primaryWorkspace";

const AGENT_TEMPLATE = `---
name: reviewer
description: Reviews diffs for risk
readonly: true
tools: [builtin_read_file, builtin_exact_search]
---
You review code changes. Be concise. Flag bugs, security issues, and missing tests.
`;

function workspaceDir(): string | undefined {
  return primaryWorkspaceFsPath();
}

export function registerKnoxProductCommands(
  context: vscode.ExtensionContext,
  ide: VsCodeIde,
  core?: Core,
): void {
  const register = (id: string, fn: () => Promise<void>) => {
    context.subscriptions.push(
      vscode.commands.registerCommand(id, () => fn().catch((error) => {
        void vscode.window.showErrorMessage(
          error instanceof Error ? error.message : String(error),
        );
      })),
    );
  };

  register("knox.openSettings", async () => {
    const props = context.extension.packageJSON?.contributes?.configuration;
    const list = Array.isArray(props) ? props : props ? [props] : [];
    const ids: string[] = list.flatMap((o: { properties?: object }) =>
      Object.keys(o.properties ?? {}),
    );
    const groups = groupKnoxSettings(ids);
    if (groups.length === 0) {
      await vscode.commands.executeCommand(
        "workbench.action.openSettings",
        "@id:knoxchat",
      );
      return;
    }
    const picked = await vscode.window.showQuickPick(
      [
        ...groups.map((g) => ({
          label: g.group.label,
          description: `${g.ids.length} settings`,
          detail: g.group.description,
          ids: g.ids,
        })),
        {
          label: "All Knox settings",
          description: `${ids.length} settings`,
          detail: "",
          ids,
        },
      ],
      { placeHolder: "Knox settings group" },
    );
    if (!picked) {
      return;
    }
    await vscode.commands.executeCommand(
      "workbench.action.openSettings",
      settingsSearchQuery(picked.ids),
    );
  });

  register("knox.session.copyShareLink", async () => {
    const active = vscode.window.activeTextEditor;
    let filePath: string | undefined;
    if (
      active &&
      /\.(md|markdown|txt)$/i.test(active.document.fileName) &&
      active.document.uri.scheme === "file"
    ) {
      filePath = active.document.uri.fsPath;
    } else {
      const picked = await vscode.window.showOpenDialog({
        canSelectMany: false,
        filters: { Markdown: ["md", "markdown", "txt"] },
        openLabel: "Copy share link",
      });
      filePath = picked?.[0]?.fsPath;
    }
    if (!filePath) {
      return;
    }
    const link = buildSessionShareUri(filePath);
    await vscode.env.clipboard.writeText(link);
    void vscode.window.showInformationMessage(
      `Knox: copied shareable link for ${path.basename(filePath)}`,
    );
  });

  // ORG-106: the Department kill switch from the command palette.
  register("knox.org.pause", async () => {
    if (!core) {
      throw new Error("Knox core is not running");
    }
    const r = await core.invoke("org/action", { action: "pause" });
    if (!r.ok) {
      throw new Error(r.error ?? "Could not pause the Department");
    }
    void vscode.window.showInformationMessage("Department paused. Running seats were stopped with handoffs; worktrees are kept.");
  });

  // ORG-160: after a restart or a kill, pick up what can move.
  register("knox.org.continue", async () => {
    if (!core) {
      throw new Error("Knox core is not running");
    }
    const r = await core.invoke("org/action", { action: "continue" });
    if (!r.ok) {
      throw new Error(r.error ?? "Could not continue");
    }
    void vscode.window.showInformationMessage(`The Department is continuing ${r.changed.join(", ")}.`);
  });

  // ORG-140: the CEO's goal for a period; the Head of Engineering drafts a roadmap to adopt in the inbox.
  register("knox.org.setGoal", async () => {
    if (!core) {
      throw new Error("Knox core is not running");
    }
    const goal = await vscode.window.showInputBox({
      title: "Department goal",
      prompt: "What should the Department deliver this period? The Head of Engineering drafts a roadmap; nothing runs until you adopt it in the CEO inbox.",
      ignoreFocusOut: true,
    });
    if (!goal?.trim()) {
      return;
    }
    const weeks = await vscode.window.showInputBox({ title: "Period (weeks)", value: "13", validateInput: (v) => (/^\d{1,2}$/.test(v.trim()) && Number(v) >= 1 && Number(v) <= 52 ? undefined : "1 to 52") });
    if (weeks === undefined) {
      return;
    }
    const cap = await vscode.window.showInputBox({ title: "Token cap (empty = none)", value: "", validateInput: (v) => (!v.trim() || /^\d+$/.test(v.trim()) ? undefined : "a whole number of tokens") });
    if (cap === undefined) {
      return;
    }
    const r = await core.invoke("org/roadmap", { goal, weeks: Number(weeks), budgetTokens: cap.trim() ? Number(cap) : undefined });
    if (!r.ok) {
      throw new Error(r.error);
    }
    void vscode.window.showInformationMessage("The Head of Engineering is drafting the roadmap. Its adopt decision will appear in the CEO inbox.");
  });

  // ORG-147: a PRD (markdown file or the active editor) becomes a Department epic.
  register("knox.org.buildFromPrd", async () => {
    if (!core) {
      throw new Error("Knox core is not running");
    }
    const active = vscode.window.activeTextEditor?.document;
    let prd = active && active.languageId === "markdown" ? active.getText() : "";
    if (!prd) {
      const picked = await vscode.window.showOpenDialog({ canSelectMany: false, filters: { Markdown: ["md", "markdown"] }, title: "Pick the PRD" });
      if (!picked?.[0]) {
        return;
      }
      prd = fs.readFileSync(picked[0].fsPath, "utf8");
    }
    const r = await core.invoke("org/spec", { prd, permissionMode: "acceptEdits" });
    if (!r.ok) {
      throw new Error(r.error);
    }
    void vscode.window.showInformationMessage(`The Department is building "${r.title}" (${r.requirements} requirements). Follow it on the board.`);
  });

  // ORG-194: what the Department's records say about the open file.
  register("knox.org.whyFile", async () => {
    if (!core) {
      throw new Error("Knox core is not running");
    }
    const uri = vscode.window.activeTextEditor?.document.uri;
    if (!uri || uri.scheme !== "file") {
      throw new Error("Open a file first");
    }
    const r = await core.invoke("org/whyFile", { path: uri.toString() });
    if (r.error || !r.markdown) {
      throw new Error(r.error ?? "Nothing on record");
    }
    await vscode.window.showTextDocument(await vscode.workspace.openTextDocument({ language: "markdown", content: r.markdown }), { preview: true });
  });

  // ORG-195: take a whole epic off the tree.
  register("knox.org.undoEpic", async () => {
    if (!core) {
      throw new Error("Knox core is not running");
    }
    const board = await core.invoke("org/board", undefined);
    const picked = await vscode.window.showQuickPick(
      board.epics.filter((e) => e.state !== "cancelled").map((e) => ({ label: e.id, description: e.title })),
      { title: "Undo which epic?" },
    );
    if (!picked) {
      return;
    }
    const choice = await vscode.window.showWarningMessage(
      `Undo ${picked.label}? Every change it landed is taken off your files. Your own later edits stay; a conflict stops the undo with nothing changed.`,
      { modal: true },
      "Undo Epic",
    );
    if (choice !== "Undo Epic") {
      return;
    }
    const r = await core.invoke("org/action", { action: "undoEpic", epicId: picked.label, confirm: true });
    if (!r.ok) {
      throw new Error(r.error ?? "Could not undo the epic");
    }
    void vscode.window.showInformationMessage(`${picked.label} undone: ${r.changed.filter((id) => id.startsWith("KX-")).join(", ")}. Restore the checkpoint to put it back.`);
  });

  register("knox.org.standDown", async () => {
    if (!core) {
      throw new Error("Knox core is not running");
    }
    const choice = await vscode.window.showWarningMessage(
      "Stand down the Department? Running seats stop, and the worktrees and change requests of every ticket in flight are discarded. Landed work is not touched.",
      { modal: true },
      "Stand Down",
    );
    if (choice !== "Stand Down") {
      return;
    }
    const r = await core.invoke("org/action", { action: "standDown", confirm: true });
    if (!r.ok) {
      throw new Error(r.error ?? "Could not stand the Department down");
    }
    void vscode.window.showInformationMessage(`Department stood down (${r.changed.length} artifact(s) changed).`);
  });

  register("knox.team.export", async () => {
    const dir = workspaceDir();
    if (!dir) {
      throw new Error("Open a folder first");
    }
    const uri = await vscode.window.showSaveDialog({
      defaultUri: vscode.Uri.file(path.join(dir, "knox-team-bundle.json")),
      filters: { JSON: ["json"] },
    });
    if (!uri) {
      return;
    }
    // ORG-144: verified recipes travel as skill files (SOPs) only when the user says so.
    const recipes = await createBrainRecipePort(dir).listVerified?.().catch(() => []) ?? [];
    const sops = recipeSkillFiles(recipes);
    let include = false;
    if (sops.length) {
      const pick = await vscode.window.showQuickPick(
        [
          { label: `Include ${sops.length} verified recipe(s) as skills`, id: "yes", detail: sops.map((f) => f.path).join(", ").slice(0, 300) },
          { label: "Leave recipes out", id: "no" },
        ],
        { placeHolder: "Recipes are exported as step lists (paths and commands, redacted), never file contents" },
      );
      if (!pick) {
        return;
      }
      include = pick.id === "yes";
    }
    const { bundle, skipped } = exportTeamBundle(dir, undefined, { recipes: include ? recipes : [] });
    // ORG-144: sign with this machine's bundle key (created on first use, 0600, never in the bundle).
    const sign = await vscode.window.showQuickPick(
      [
        { label: "Sign the bundle", id: "sign", detail: "Importers see your key id and can tell if the files were changed." },
        { label: "Export unsigned", id: "plain" },
      ],
      { placeHolder: "Team bundle export" },
    );
    if (!sign) {
      return;
    }
    let out = bundle;
    let keyNote = "";
    if (sign.id === "sign") {
      const key = loadOrCreateBundleKey();
      out = signTeamBundle(bundle, key.privateKeyPem);
      keyNote = `, signed by key ${bundleKeyId(out.signature!.publicKey)}`;
    }
    fs.writeFileSync(uri.fsPath, `${JSON.stringify(out, null, 2)}\n`);
    const skip = skipped.length ? ` (${skipped.length} skipped)` : "";
    void vscode.window.showInformationMessage(
      `Exported ${bundle.files.length} files${skip}${keyNote}`,
    );
  });

  register("knox.team.import", async () => {
    const dir = workspaceDir();
    if (!dir) {
      throw new Error("Open a folder first");
    }
    const picked = await vscode.window.showOpenDialog({
      canSelectMany: false,
      filters: { JSON: ["json"] },
    });
    if (!picked?.[0]) {
      return;
    }
    const parsed = parseTeamBundle(fs.readFileSync(picked[0].fsPath, "utf-8"));
    if ("error" in parsed) {
      throw new Error(parsed.error);
    }
    // ORG-144: say who signed it (or that nobody did) before anything is written.
    const trust = verifyTeamBundle(parsed, trustedBundleKeys());
    if (trust.status === "invalid") {
      const go = await vscode.window.showWarningMessage(
        `This bundle's signature does not match its files (${trust.reason}). It was changed after it was signed.`,
        { modal: true },
        "Import anyway",
      );
      if (go !== "Import anyway") {
        return;
      }
    } else if (trust.status === "unsigned" || !trust.trusted) {
      const who = trust.status === "unsigned" ? "This bundle is not signed." : `This bundle is signed by key ${trust.keyId}, which you have not trusted before.`;
      const choices = trust.status === "valid" ? ["Continue", "Trust this key and continue"] : ["Continue"];
      const go = await vscode.window.showWarningMessage(
        `${who} Department charters in it are imported as candidates and are not staffed until they pass the bench and you promote them.`,
        { modal: true },
        ...choices,
      );
      if (!go) {
        return;
      }
      if (go === "Trust this key and continue" && trust.status === "valid") {
        trustBundleKey(trust.keyId);
      }
    }
    const dry = await vscode.window.showQuickPick(
      [
        { label: "Dry run (preview only)", id: "dry" },
        { label: "Import (keep existing files)", id: "import" },
        { label: "Import and overwrite", id: "force" },
      ],
      { placeHolder: "Team bundle import" },
    );
    if (!dry) {
      return;
    }
    const hasHooks = parsed.files.some((f) => /hooks/i.test(f.path));
    let allowHooks = false;
    if (hasHooks && dry.id !== "dry") {
      const choice = await vscode.window.showWarningMessage(
        "This bundle includes hooks that can run shell commands from the repo. Allow hooks?",
        { modal: true },
        "Allow hooks",
        "Skip hooks",
      );
      allowHooks = choice === "Allow hooks";
    }
    const res = importTeamBundle(parsed, dir, {
      overwrite: dry.id === "force",
      allowHooks,
      dryRun: dry.id === "dry",
    });
    const prefix = dry.id === "dry" ? "Would write" : "Wrote";
    const cand = res.candidates.length ? `; ${res.candidates.length} charter(s) as candidates` : "";
    void vscode.window.showInformationMessage(
      `${prefix} ${res.written.length} files (${res.skipped.length} skipped)${cand}`,
    );
  });

  register("knox.agents.list", async () => {
    const agents = await loadCustomAgents(ide);
    if (!agents.length) {
      void vscode.window.showInformationMessage(
        "No custom agents in .knoxcoder/agents (or ~/.knoxcoder/agents). Use Knox: Create Custom Agent.",
      );
      return;
    }
    const pick = await vscode.window.showQuickPick(
      agents.map((a) => ({
        label: a.name,
        description: a.readonly ? "readonly" : "",
        detail: a.description || a.source,
      })),
    );
    if (pick) {
      const agent = agents.find((a) => a.name === pick.label);
      const file = agent
        ? localPathOrUriToPath(agent.source)
        : path.join(workspaceDir() ?? "", WORKSPACE_CUSTOM_AGENTS_DIR, `${pick.label}.md`);
      if (fs.existsSync(file)) {
        await vscode.window.showTextDocument(vscode.Uri.file(file));
      }
    }
  });

  register("knox.agents.create", async () => {
    const dir = workspaceDir();
    if (!dir) {
      throw new Error("Open a folder first");
    }
    const name = await vscode.window.showInputBox({
      prompt: "Agent name (letters, numbers, _-)",
      value: "reviewer",
      validateInput: (v) =>
        /^[a-zA-Z0-9][a-zA-Z0-9_-]{0,47}$/.test(v.trim())
          ? undefined
          : "Use a short identifier",
    });
    if (!name) {
      return;
    }
    const agentsDir = path.join(dir, WORKSPACE_CUSTOM_AGENTS_DIR);
    fs.mkdirSync(agentsDir, { recursive: true });
    const file = path.join(agentsDir, `${name.trim()}.md`);
    if (fs.existsSync(file)) {
      throw new Error(`${file} already exists`);
    }
    const body = AGENT_TEMPLATE.replace("name: reviewer", `name: ${name.trim()}`);
    const parsed = parseCustomAgent(body, path.basename(file));
    if (!parsed) {
      throw new Error("Template did not parse");
    }
    fs.writeFileSync(file, body);
    await vscode.window.showTextDocument(vscode.Uri.file(file));
  });

  register("knox.hooks.test", async () => {
    const dir = workspaceDir();
    if (!dir) {
      throw new Error("Open a folder first");
    }
    const runner = await getWorkspaceHookRunner(ide, () => undefined);
    if (!runner) {
      throw new Error("No hooks configured (.knoxcoder/hooks.json)");
    }
    const events = HOOK_EVENTS.filter((e) => runner.has(e));
    if (!events.length) {
      throw new Error("Hooks file has no events");
    }
    const event = (await vscode.window.showQuickPick(events, {
      placeHolder: "Hook event to test",
    })) as HookEvent | undefined;
    if (!event) {
      return;
    }
    const outcome = await runner.run(event, {
      toolName: "builtin_read_file",
      args: { filepath: "README.md" },
      prompt: "hook test",
    });
    const detail = outcome.denied
      ? `denied: ${outcome.denied.reason}`
      : outcome.additionalContext.length
        ? outcome.additionalContext.join("\n")
        : "ok";
    void vscode.window.showInformationMessage(`Hook ${event}: ${detail}`);
  });

  register("knox.memoryBrain.export", async () => {
    const result = await BrainManager.exportMemories();
    void vscode.window.showInformationMessage(result);
  });

  register("knox.memoryBrain.wipe", async () => {
    const choice = await vscode.window.showWarningMessage(
      "Wipe Memory Brain? This permanently deletes the live database (forget/delete is reversible; wipe is not). A backup is kept under ~/.knoxcoder/memory/backups.",
      { modal: true },
      "Wipe",
    );
    if (choice !== "Wipe") {
      return;
    }
    const { BrainStore } = await import("core/context/memory/brain/BrainStore");
    const out = await BrainStore.wipeAll();
    void vscode.window.showInformationMessage(
      out.backup ? `Memory Brain wiped. Backup: ${out.backup}` : "Memory Brain wiped.",
    );
  });

  register("knox.bg.start", async () => {
    if (!workspaceDir()) {
      void vscode.window.showErrorMessage("Open a folder to start a background agent.");
      return;
    }
    const task = await vscode.window.showInputBox({
      prompt: "Background agent task",
      placeHolder: "What should Knox do in a worktree?",
    });
    if (!task?.trim()) {
      return;
    }
    const picked = await vscode.window.showQuickPick(
      [
        {
          label: "Auto (YOLO, default)",
          description: "Writes and shell apply without asking",
          mode: "fullAuto" as PermissionMode,
        },
        {
          label: "Edits",
          description: "File writes apply; shell is denied (no prompt in background)",
          mode: "acceptEdits" as PermissionMode,
        },
      ],
      { placeHolder: "Background job permission" },
    );
    if (!picked) {
      return;
    }
    const permissionMode = picked.mode ?? DEFAULT_PERMISSION_MODE;
    if (!core) {
      void vscode.window.showErrorMessage("Background agent core is not ready.");
      return;
    }
    const result = await Promise.resolve(
      core.invoke("agent/jobs", {
        action: "start",
        task: task.trim(),
        permissionMode,
      }),
    );
    if (!result.ok) {
      void vscode.window.showErrorMessage(result.error ?? "Failed to start background job.");
      return;
    }
    const id = result.jobs.find((job) => job.kind === "bg")?.id ?? "";
    void vscode.window.showInformationMessage(
      `Background job ${id || "started"} is running in a worktree. Merge or discard from Background Agents when finished.`,
    );
  });

  register("knox.bg.list", async () => {
    const jobs = listJobs(bgRoot());
    if (!jobs.length) {
      void vscode.window.showInformationMessage("No background agents.");
      return;
    }
    const pick = await vscode.window.showQuickPick(
      jobs.map((j) => ({
        label: j.id,
        description: j.status,
        detail: formatJobLine(j),
      })),
    );
    if (pick) {
      const job = loadJob(bgRoot(), pick.label);
      if (job) {
        void vscode.window.showInformationMessage(
          `${job.id} ${job.status}: ${job.task.slice(0, 120)}`,
        );
      }
    }
  });

  register("knox.bg.merge", async () => {
    const jobs = listJobs(bgRoot()).filter((j) => j.status === "done");
    const pick = await vscode.window.showQuickPick(
      jobs.map((j) => ({ label: j.id, description: j.task.slice(0, 80) })),
      { placeHolder: "Merge which background agent?" },
    );
    if (!pick) {
      return;
    }
    const out = mergeJob(bgRoot(), pick.label);
    void vscode.window.showInformationMessage(out.message);
  });

  register("knox.bg.discard", async () => {
    const jobs = listJobs(bgRoot());
    const pick = await vscode.window.showQuickPick(
      jobs.map((j) => ({ label: j.id, description: j.status })),
      { placeHolder: "Discard which background agent?" },
    );
    if (!pick) {
      return;
    }
    const out = discardJob(bgRoot(), pick.label);
    void vscode.window.showInformationMessage(out.message);
  });
}

/** ORG-144: this machine's bundle signing key, `~/.knoxcoder/org/bundle-key.pem` (0600). */
function loadOrCreateBundleKey(): { privateKeyPem: string } {
  const file = path.join(getKnoxGlobalPath(), "org", "bundle-key.pem");
  try {
    return { privateKeyPem: fs.readFileSync(file, "utf8") };
  } catch {
    const keys = generateBundleKeyPair();
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, keys.privateKeyPem, { mode: 0o600, flag: "wx" });
    return { privateKeyPem: keys.privateKeyPem };
  }
}

const trustedKeysFile = () => path.join(getKnoxGlobalPath(), "org", "trusted-bundle-keys.json");

function trustedBundleKeys(): string[] {
  try {
    const raw = JSON.parse(fs.readFileSync(trustedKeysFile(), "utf8")) as unknown;
    return Array.isArray(raw) ? raw.filter((k): k is string => typeof k === "string" && /^[0-9a-f]{16}$/.test(k)) : [];
  } catch {
    return [];
  }
}

function trustBundleKey(keyId: string): void {
  const keys = [...new Set([...trustedBundleKeys(), keyId])];
  fs.mkdirSync(path.dirname(trustedKeysFile()), { recursive: true });
  fs.writeFileSync(trustedKeysFile(), `${JSON.stringify(keys, null, 2)}\n`, { mode: 0o600 });
}
