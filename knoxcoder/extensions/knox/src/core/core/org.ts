/**
 * Department view handlers (ORG-040): `org/board`, `org/artifact`,
 * `org/events`, `org/ledger`, `org/action`, and the `org/update` push.
 *
 * Off unless `knoxchat.org.enabled` is true (contract I-11): with it off,
 * `org/board` answers `{ enabled: false }` and nothing opens the store.
 * The store is opened once per workspace folder and shared by every request;
 * the chart is reloaded per board read so org.yaml edits show without a
 * restart. A seq poller (only while a view has asked for the board) pushes
 * `org/update` when the log moves, including writes from another window.
 */

import { execFile } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

import { localPathOrUriToPath } from "../util/pathToUri";
import { ORG_BOARD_COLUMNS, type OrgBoardSnapshot } from "../protocol/org";
import { applyCeoAction, artifactDetail,
  ORG_DETAIL_PATCH_CAP, buildBoardSnapshot, eventsSince, ledgerSummary, type BoardContext } from "../org/board";
import { getWorkspaceHookRunner } from "../hooks/workspaceHooks";
import { writeAuditExport } from "../org/auditExport";
import { attachOrgHooks, type OrgHookRunner } from "../org/hooks";
import { createHostDepartment, createReconcileDepartment } from "../org/host";
import { createBrainRecipePort, registerSkillPromotion } from "../org/recipes";
import { getKnoxGlobalPath } from "../util/paths";
import { endSeatRun, killAllSeatJobs, startSeatRun } from "../org/jobs";
import { pauseDepartment, standDown } from "../org/killSwitch";
import { createTicketWorktreeManager, DEFAULT_TREES } from "../org/ticketTrees";
import { redactSecrets } from "../util/redactSecrets";
import { classifyIntake } from "../org/rituals/intake";
import { beforeRun, continueEpic, runEpic } from "../org/runEpic";
import { dispatchTickets } from "../org/dispatcher";
import { backlogTickets, epicsToContinue, movableEpics } from "../org/resume";
import { acquireRunLease, foreignLeaseHolder, type RunLease } from "../org/runLease";
import { repoIdsFor } from "../org/multiRepo";
import type { OrgActionResult, OrgRedBuildRequest, OrgRedBuildResult, OrgRoadmapRequest, OrgRoadmapResult, OrgRunRequest, OrgRunResult, OrgSpecRequest, OrgSpecResult } from "../protocol/org";
import { parsePrd, runSpecEpic, specMetrics } from "../org/rituals/spec";
import { activeRoadmap, draftRoadmap, runRoadmapTick } from "../org/roadmap";
import { remindHumanSeats } from "../org/humanSeats";
import { listLandingRecords } from "../org/landings";
import { reportRedTree } from "../org/oncall";
import { recoverReverts } from "../org/revertRecovery";
import { treeStoreAt } from "../org/checkpointTrees";
import { undoEpic } from "../org/epicUndo";
import { createBrainMemoryPort } from "../org/memory";
import { createTicketRounds } from "../org/rounds";
import { formatWhyFile, whyFile } from "../org/whyFile";
import { reconcileWork } from "../org/workReconcile";
import { runPostmortem } from "../org/rituals/postmortem";
import type { Department } from "../org/department";
import { workflowEnvFor } from "../org/department";
import { loadOrgChart, withPresetCharters, WORKSPACE_ORG_YAML } from "../org/orgChart";
import { registerOrgChange } from "../org/reorg";
import { registerPrMirror } from "../org/gitHosted";
import { registerSeatHire } from "../org/hiring";
import { OwnershipMap } from "../org/ownership";
import { loadCharters, WORKSPACE_ORG_ROLES_DIR } from "../org/roles/charter";
import { registerReleaseTag } from "../org/rituals/release";
import { registerCharterChange } from "../org/rituals/retro";
import { customizeCharter, orgInsights, readOrgConfig, writeOrgConfig } from "../org/orgConfig";
import { resolveOrgSettings } from "../org/settings";
import { openOrgStore, type OrgStore } from "../org/store/orgStore";
import type { IDE } from "..";
import type { CoreRuntime } from "./runtime";

export const ORG_UPDATE_POLL_MS = 2_000;
/** ORG-140: how often an adopted roadmap is worked while the editor is open (first tick a minute after start). */
export const ROADMAP_TICK_MS = 15 * 60_000;
const ROADMAP_FIRST_TICK_MS = 60_000;

function emptySnapshot(enabled: boolean, error?: string): OrgBoardSnapshot {
  return {
    enabled,
    ok: false,
    error,
    warnings: [],
    paused: false,
    columns: ORG_BOARD_COLUMNS,
    teams: [],
    cards: [],
    seats: [],
    epics: [],
    inbox: [],
    seq: 0,
  };
}

type Loaded = { ok: true; ctx: BoardContext } | { ok: false; enabled: boolean; error?: string };

/** Per-core org state: one store per workspace dir, one poller. */
export class OrgViewRuntime {
  private stores = new Map<string, Promise<OrgStore>>();
  /** One department run at a time per window. */
  activeRun: string | undefined;
  /** Settles when the active run has stopped (ORG-106 stand down waits on it). */
  activeRunDone: Promise<unknown> | undefined;
  /** Workspace root the store was last loaded for. */
  lastWorkspaceDir: string | undefined;
  /** On-call for a red user build is running (ORG-111); further reports are dropped meanwhile. */
  onCallBusy = false;
  /**
   * Permissions of the last Department run in this window. A run the CEO's
   * inbox action resumes uses them; with none known it uses Edits, never
   * the wider default (contract I-3).
   */
  lastRunPermissions: Pick<OrgRunRequest, "permissionMode" | "toolSettings"> | undefined;
  /** ORG-140: epic → when a roadmap tick last drove it (so an unchanged epic is retried at most daily). */
  readonly roadmapDriven = new Map<string, number>();
  /** Roadmap tick timers; cleared on dispose. */
  readonly timers: ReturnType<typeof setTimeout>[] = [];

  /**
   * Epics a CEO action made movable while a run was active (ORG-160). Picked
   * up when that run ends, or with the next action after a killed one.
   */
  readonly pendingEpics = new Set<string>();
  /** Last roadmap-tick failure shown, so an unattended tick says it once. */
  lastTickError: string | undefined;
  /** The "epics were interrupted" offer was made in this window. */
  offeredContinue = false;

  /** Wait for the active run to stop, at most `timeoutMs`. */
  async waitForRun(timeoutMs: number): Promise<void> {
    const done = this.activeRunDone;
    if (!done) {
      return;
    }
    let timer: ReturnType<typeof setTimeout> | undefined;
    await Promise.race([done.catch(() => undefined), new Promise((resolve) => (timer = setTimeout(resolve, timeoutMs)))]);
    clearTimeout(timer);
  }
  private poller: ReturnType<typeof setInterval> | undefined;
  private lastSeq = -1;

  constructor(
    private readonly ide: IDE,
    private readonly push: (seq: number) => void,
    private readonly opts: { globalDir?: string; pollMs?: number } = {},
  ) {}

  async load(): Promise<Loaded> {
    const settings = await this.ide.getIdeSettings().catch(() => ({}) as Awaited<ReturnType<IDE["getIdeSettings"]>>);
    const org = resolveOrgSettings({ enabled: settings.orgEnabled, preset: settings.orgPreset });
    if (!org.enabled) {
      return { ok: false, enabled: false };
    }
    const dirs = await this.ide.getWorkspaceDirs().catch(() => [] as string[]);
    const dir = dirs[0] ? localPathOrUriToPath(dirs[0]).replace(/[\\/]+$/, "") : "";
    if (!dir) {
      return { ok: false, enabled: true, error: "Open a folder to use the Department." };
    }
    const charters = await loadCharters(this.ide);
    const chartResult = await loadOrgChart(this.ide, charters, { preset: org.preset });
    if (!chartResult.ok) {
      return { ok: false, enabled: true, error: chartResult.errors.map((e) => e.message).join("\n") };
    }
    this.lastWorkspaceDir = dir;
    let store: OrgStore;
    try {
      store = await this.storeFor(dir);
    } catch (error) {
      return { ok: false, enabled: true, error: error instanceof Error ? error.message : String(error) };
    }
    const chart = chartResult.chart;
    const ownership = OwnershipMap.fromChart(chart);
    const warnings = [
      ...chartResult.warnings.map((w) => w.message),
      ...charters.errors.map((e) => `${e.source}: ${e.error}`),
      ...charters.warnings.map((w) => `${w.source}: ${w.message}`),
    ];
    return { ok: true, ctx: { store, chart, ownership, env: workflowEnvFor(chart, ownership), warnings } };
  }

  private storeFor(dir: string): Promise<OrgStore> {
    let p = this.stores.get(dir);
    if (!p) {
      p = openOrgStore({ workspaceDir: dir, globalDir: this.opts.globalDir }).then((store) => {
        // ORG-104: ticket / decision / review / land notifications for every writer of this store.
        attachOrgHooks(store, this.hooks, (line) => console.log(line));
        return store;
      });
      p.catch(() => this.stores.delete(dir));
      this.stores.set(dir, p);
    }
    return p;
  }

  /**
   * Workspace hooks as the Department sees them: re-read per call (like the
   * agent's), so a hooks.json edit applies at once; no hooks = nothing runs.
   */
  readonly hooks: OrgHookRunner = {
    has: () => true,
    run: async (event, payload) => {
      const runner = await getWorkspaceHookRunner(this.ide, (line) => console.log(line)).catch(() => null);
      return runner?.has(event) ? runner.run(event, payload) : { additionalContext: [] };
    },
  };

  /** Global root override (tests); undefined = `~/.knoxcoder`. */
  get globalDir(): string | undefined {
    return this.opts.globalDir;
  }

  /** Workspace root of the loaded org (the first folder). */
  async workspaceDir(): Promise<string> {
    const dirs = await this.ide.getWorkspaceDirs().catch(() => [] as string[]);
    return dirs[0] ? localPathOrUriToPath(dirs[0]).replace(/[\\/]+$/, "") : "";
  }

  async board(): Promise<OrgBoardSnapshot> {
    const loaded = await this.load();
    if (!loaded.ok) {
      return emptySnapshot(loaded.enabled, loaded.error);
    }
    const snapshot = await buildBoardSnapshot(loaded.ctx);
    this.lastSeq = snapshot.seq;
    this.watch(loaded.ctx.store);
    return snapshot;
  }

  /** Start the seq poller once a view has read the board. */
  private watch(store: OrgStore): void {
    if (this.poller) {
      return;
    }
    this.poller = setInterval(() => {
      void store
        .latestSeq()
        .then((seq) => {
          if (seq !== this.lastSeq) {
            this.lastSeq = seq;
            this.push(seq);
          }
        })
        .catch(() => this.stop());
    }, this.opts.pollMs ?? ORG_UPDATE_POLL_MS);
    (this.poller as { unref?: () => void }).unref?.();
  }

  /** After a local write: push now instead of waiting for the poller. */
  async notify(store: OrgStore): Promise<void> {
    const seq = await store.latestSeq().catch(() => this.lastSeq);
    if (seq !== this.lastSeq) {
      this.lastSeq = seq;
      this.push(seq);
    }
  }

  stop(): void {
    if (this.poller) {
      clearInterval(this.poller);
      this.poller = undefined;
    }
  }

  async dispose(): Promise<void> {
    this.stop();
    this.timers.splice(0).forEach((t) => clearTimeout(t));
    const stores = [...this.stores.values()];
    this.stores.clear();
    await Promise.all(stores.map((p) => p.then((s) => s.close()).catch(() => undefined)));
  }
}

export function registerOrgHandlers(core: CoreRuntime): OrgViewRuntime {
  const on = core.messenger.on.bind(core.messenger);
  const runtime = new OrgViewRuntime(core.ide, (seq) => {
    core.send("org/update", { seq, ids: [] });
  });

  // ORG-083: an approved skill proposal writes the skill (global skills dir, never the repo).
  registerSkillPromotion({
    recipes: createBrainRecipePort(""),
    skillsDir: path.join(getKnoxGlobalPath(), "skills"),
  });

  // ORG-086: an approved retro rule rewrites the workspace charter override (text only).
  registerCharterChange({
    load: async (name) => {
      const set = await loadCharters(core.ide);
      const charter = set.charters.get(name);
      if (!charter) {
        return undefined;
      }
      try {
        return { charter, text: fs.readFileSync(charter.source, "utf8") };
      } catch {
        return undefined;
      }
    },
    write: async (name, text) => {
      const file = path.join(await runtime.workspaceDir(), WORKSPACE_ORG_ROLES_DIR, `${name}.md`);
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, text);
      return file;
    },
  });

  // ORG-143: an approved reorg rewrites org.yaml, only if it builds and narrows nothing it must not.
  registerOrgChange({
    read: async () => {
      try {
        return fs.readFileSync(path.join(await runtime.workspaceDir(), WORKSPACE_ORG_YAML), "utf8");
      } catch {
        return undefined;
      }
    },
    write: async (text) => {
      const file = path.join(await runtime.workspaceDir(), WORKSPACE_ORG_YAML);
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, text);
      return file;
    },
    charters: async () => {
      const loaded = await runtime.load();
      const set = await loadCharters(core.ide);
      return loaded.ok ? withPresetCharters(set, loaded.ctx.chart.preset) : set;
    },
    // ORG-142: a promotion flips a workspace candidate charter to active.
    readCharter: async (name) => {
      try {
        return fs.readFileSync(path.join(await runtime.workspaceDir(), WORKSPACE_ORG_ROLES_DIR, `${name}.md`), "utf8");
      } catch {
        return undefined;
      }
    },
    writeCharter: async (name, text) => {
      const file = path.join(await runtime.workspaceDir(), WORKSPACE_ORG_ROLES_DIR, `${name}.md`);
      fs.writeFileSync(file, text);
      return file;
    },
  });

  // ORG-142: an approved hire writes a candidate charter (never staffed until promoted).
  registerSeatHire({
    exists: async (name) =>
      (await loadCharters(core.ide)).charters.has(name) || fs.existsSync(path.join(await runtime.workspaceDir(), WORKSPACE_ORG_ROLES_DIR, `${name}.md`)),
    write: async (name, text) => {
      const file = path.join(await runtime.workspaceDir(), WORKSPACE_ORG_ROLES_DIR, `${name}.md`);
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, text, { flag: "wx" });
      return file;
    },
  });

  // ORG-110: an approved release commits CHANGELOG.md and tags locally (no shell, never pushes).
  registerReleaseTag({
    workspaceDir: () => runtime.workspaceDir(),
    git: (args, cwd) =>
      new Promise((resolve) => {
        execFile("git", args, { cwd, timeout: 60_000, maxBuffer: 4 * 1024 * 1024 }, (error, stdout, stderr) =>
          resolve({ ok: !error, stdout: String(stdout ?? ""), stderr: String(stderr ?? (error ? error.message : "")) }),
        );
      }),
  });

  // ORG-146: an approved push mirrors one change request head to a pull request (git and gh argv, no shell).
  registerPrMirror({
    enabled: async () => {
      const s = await core.ide.getIdeSettings().catch(() => ({}) as Awaited<ReturnType<IDE["getIdeSettings"]>>);
      return resolveOrgSettings({ enabled: s.orgEnabled, gitHosted: s.orgGitHosted }).gitHosted;
    },
    workspaceDir: () => runtime.workspaceDir(),
    run: (cmd, args, cwd) =>
      new Promise((resolve) => {
        execFile(cmd, args, { cwd, timeout: 120_000, maxBuffer: 8 * 1024 * 1024, env: { ...process.env, GH_PROMPT_DISABLED: "1", GIT_TERMINAL_PROMPT: "0" } }, (error, stdout, stderr) =>
          resolve({ ok: !error, stdout: String(stdout ?? ""), stderr: String(stderr ?? (error ? error.message : "")) }),
        );
      }),
  });

  on("org/board", async () => runtime.board());

  on("org/artifact", async (msg) => {
    const loaded = await runtime.load();
    if (!loaded.ok || typeof msg.data?.id !== "string") {
      return null;
    }
    return (await artifactDetail(loaded.ctx, msg.data.id)) ?? null;
  });

  // ORG-194: any two kept rounds of a ticket (0 = where it started).
  on("org/ticketDiff", async (msg) => {
    const loaded = await runtime.load();
    const { ticketId, from, to } = msg.data ?? {};
    if (!loaded.ok || typeof ticketId !== "string" || !Number.isInteger(from) || !Number.isInteger(to)) {
      return { error: "not available" };
    }
    const rounds = createTicketRounds(treeStoreAt(path.join(path.dirname(loaded.ctx.store.info.path), "trees"), core.ide));
    const diff = await rounds.diff(ticketId, from!, to!).catch(() => undefined);
    if (diff === undefined) {
      return { error: "this round is not kept any more" };
    }
    return { diff: redactSecrets(diff.slice(0, ORG_DETAIL_PATCH_CAP)), ...(diff.length > ORG_DETAIL_PATCH_CAP ? { truncated: true } : {}) };
  });

  on("org/whyFile", async (msg) => {
    const loaded = await runtime.load();
    if (!loaded.ok || typeof msg.data?.path !== "string") {
      return { error: loaded.ok ? "no file" : (loaded.error ?? "The Department is off (knoxchat.org.enabled).") };
    }
    const dirs = await core.ide.getWorkspaceDirs().catch(() => [] as string[]);
    const roots = rootPaths(dirs);
    const abs = localPathOrUriToPath(msg.data.path);
    // The innermost root that holds it; a relative path is the primary repo's.
    const at = roots.map((r, i) => ({ r, i, rel: path.relative(r, abs) })).filter((x) => path.isAbsolute(abs) && x.rel && !x.rel.startsWith("..") && !path.isAbsolute(x.rel)).sort((a, b) => a.rel.length - b.rel.length)[0];
    if (path.isAbsolute(abs) && !at) {
      return { error: "this file is not in an open folder" };
    }
    const repo = at && at.i > 0 ? repoIdsFor(roots).find((x) => x.dir === at.r)?.id : undefined;
    const memory = createBrainMemoryPort({ workspaceDir: dirs[0] ?? (await runtime.workspaceDir()) });
    const why = await whyFile(loaded.ctx, at ? at.rel : abs, { memory, repo });
    return { why, markdown: formatWhyFile(why) };
  });

  on("org/events", async (msg) => {
    const loaded = await runtime.load();
    if (!loaded.ok) {
      return { events: [], seq: 0 };
    }
    const limit = Math.min(Math.max(Number(msg.data?.limit) || 500, 1), 5_000);
    return eventsSince(loaded.ctx, Math.max(Number(msg.data?.afterSeq) || 0, 0), limit);
  });

  on("org/ledger", async () => {
    const loaded = await runtime.load();
    if (!loaded.ok) {
      const zero = { key: "total", tokensIn: 0, tokensOut: 0, wallMs: 0, steps: 0, sessions: 0, redOracles: 0 };
      return { total: zero, byEpic: [], bySeat: [], byModel: [], recent: [] };
    }
    return ledgerSummary(loaded.ctx);
  });

  on("org/action", async (msg) => {
    const loaded = await runtime.load();
    if (!loaded.ok) {
      return { ok: false, error: loaded.error ?? "The Department is off (knoxchat.org.enabled).", changed: [] };
    }
    const action = msg.data;
    if (action?.action === "continue") {
      return continueDepartment(core, runtime, loaded.ctx);
    }
    const elsewhere = action?.action === "standDown" ? foreignLeaseHolder(loaded.ctx.store.info.path) : undefined;
    if (elsewhere) {
      return { ok: false, error: `The Department is working in another window (process ${elsewhere.pid} on ${elsewhere.host}). Stand it down there.`, changed: [] };
    }
    if (action?.action === "undoEpic") {
      return handleUndoEpic(core, runtime, action);
    }
    // ORG-106: a department-wide pause also aborts running seats (Handoffs, worktrees kept);
    // stand down discards in-flight worktrees after the GUI or command confirmed.
    const result =
      action?.action === "pause" && !action.epicId
        ? await pauseDepartment(loaded.ctx, { abortRuns: killAllSeatJobs })
        : action?.action === "standDown"
          ? await standDown(
              loaded.ctx,
              {
                abortRuns: killAllSeatJobs,
                waitForRuns: () => runtime.waitForRun(30_000),
                release: async (id) => releaseTicket(core, loaded.ctx, id),
              },
              action.confirm === true,
            )
          : await applyCeoAction(loaded.ctx, action);
    if (result.changed.length) {
      await runtime.notify(loaded.ctx.store);
    }
    // An approved L3 RFC, an answered decision, or a resumed epic lets the Department pick the epic up.
    if (action && action.action !== "standDown" && action.action !== "pause") {
      for (const id of await epicsToContinue(loaded.ctx, action, result).catch(() => [])) {
        runtime.pendingEpics.add(id);
      }
      void drainPending(core, runtime);
    }
    return result;
  });

  on("org/run", async (msg) => runDepartment(core, runtime, msg.data));

  on("org/roadmap", async (msg) => draftDepartmentRoadmap(core, runtime, msg.data));

  on("org/spec", async (msg) => runDepartmentSpec(core, runtime, msg.data));

  // ORG-140: an adopted roadmap keeps moving while the editor is open (never alongside another run).
  // ORG-145: the same tick reminds people in seats of reviews past their SLA (no model call).
  const tick = () =>
    void (async () => {
      const loaded = await runtime.load();
      if (loaded.ok && (await remindHumanSeats(loaded.ctx)).length) {
        await runtime.notify(loaded.ctx.store);
      }
      await tickRoadmap(core, runtime);
      await offerContinue(core, runtime);
    })().catch((error) => console.log(`[org] tick: ${error instanceof Error ? error.message : String(error)}`));
  runtime.timers.push(setTimeout(tick, ROADMAP_FIRST_TICK_MS), setInterval(tick, ROADMAP_TICK_MS));
  runtime.timers.forEach((t) => (t as { unref?: () => void }).unref?.());

  // ORG-185: the user restored a checkpoint; what landings recorded about the code follows the tree.
  on("org/treeRestored", async () => handleTreeRestored(core, runtime));

  on("org/redBuild", async (msg) => handleRedBuild(core, runtime, msg.data));

  // ORG-170: the settings tab. Config reads and edits never open the store, so they work with the Department off.
  const configOpts = async () => {
    const settings = await core.ide.getIdeSettings().catch(() => ({}) as Awaited<ReturnType<IDE["getIdeSettings"]>>);
    return { preset: resolveOrgSettings({ preset: settings.orgPreset }).preset, globalDir: runtime.globalDir };
  };

  on("org/config", async () => readOrgConfig(core.ide, await configOpts()));

  on("org/configSet", async (msg) => {
    const result = await writeOrgConfig(core.ide, msg.data, await configOpts());
    if (result.ok) {
      core.send("org/update", { seq: 0, ids: [] });
    }
    return result;
  });

  on("org/charterCustomize", async (msg) => customizeCharter(core.ide, msg.data?.name, await configOpts()));

  on("org/insights", async () => {
    const loaded = await runtime.load();
    return loaded.ok ? orgInsights(loaded.ctx) : null;
  });

  on("org/auditExport", async (msg) => {
    const loaded = await runtime.load();
    if (!loaded.ok) {
      return { ok: false as const, error: loaded.error ?? "The Department is off." };
    }
    const from = typeof msg.data?.from === "number" ? msg.data.from : undefined;
    const to = typeof msg.data?.to === "number" ? msg.data.to : undefined;
    try {
      const written = await writeAuditExport(loaded.ctx.store, { workspaceDir: await runtime.workspaceDir(), from, to, globalDir: runtime.globalDir });
      return { ok: true as const, ...written };
    } catch (error) {
      return { ok: false as const, error: error instanceof Error ? error.message : String(error) };
    }
  });

  return runtime;
}

let runCounter = 0;

/** `showToast` takes the text as its message; further arguments are buttons. */
function toast(core: CoreRuntime, type: "info" | "warning" | "error", body: string): void {
  void Promise.resolve(core.ide.showToast(type, `Knox Department: ${body}`)).catch(() => undefined);
}

type RunPermissions = Pick<OrgRunRequest, "permissionMode" | "toolSettings">;

/** Edits when no run has said otherwise: never the wider default (contract I-3). */
function resumePermissions(runtime: OrgViewRuntime): RunPermissions {
  return runtime.lastRunPermissions ?? { permissionMode: "acceptEdits" };
}

const BUSY = "The Department is already working on a request. Pause it or wait for it to finish.";

/**
 * Start one background run: claim the window's run slot, take the org's
 * lease, build the department, run `work`, and always give both back
 * (ORG-155 / ORG-157). The slot is claimed before the first await, so two
 * requests can never both start. Resolves once the run has started.
 */
async function launchRun(
  core: CoreRuntime,
  runtime: OrgViewRuntime,
  ctx: BoardContext,
  options: {
    prefix: string;
    permissions: RunPermissions;
    /** A person started this: ask them about a red baseline. */
    attended: boolean;
    work: (dep: Department, signal: AbortSignal) => Promise<void>;
    /** Default: an error toast. */
    onError?: (message: string) => void;
  },
): Promise<{ ok: true; runId: string } | { ok: false; error: string }> {
  if (runtime.activeRun) {
    return { ok: false, error: BUSY };
  }
  const runId = `${options.prefix}${Date.now().toString(36)}${++runCounter}`;
  runtime.activeRun = runId;
  const controller = startSeatRun(runId);
  let lease: RunLease | undefined;
  const finish = async () => {
    await lease?.release();
    endSeatRun(runId);
    runtime.activeRun = undefined;
    runtime.activeRunDone = undefined;
  };
  let dep: Department;
  try {
    const taken = await acquireRunLease(ctx.store.info.path, () => {
      controller.abort();
      toast(core, "warning", "Another window took over this folder's Department; the run here was stopped.");
    });
    if (!taken.ok) {
      await finish();
      return taken;
    }
    lease = taken.lease;
    const built = await hostDepartmentFor(core, runtime, ctx, { runId, signal: controller.signal, attended: options.attended, ...options.permissions });
    if (!built.ok) {
      await finish();
      return built;
    }
    dep = built.dep;
  } catch (error) {
    await finish();
    return { ok: false, error: error instanceof Error ? error.message : String(error) };
  }
  const onError = options.onError ?? ((message: string) => toast(core, "error", message));
  runtime.activeRunDone = (async () => {
    try {
      await options.work(dep, controller.signal);
    } catch (error) {
      if (!controller.signal.aborted) {
        onError(error instanceof Error ? error.message : String(error));
      }
    } finally {
      const stopped = controller.signal.aborted;
      await finish();
      void runtime.notify(ctx.store);
      // A run the CEO stopped is not restarted by what arrived meanwhile.
      if (!stopped) {
        void drainPending(core, runtime);
      }
    }
  })();
  return { ok: true, runId };
}

/** Continue the epics that became movable while the window was busy (ORG-160). */
async function drainPending(core: CoreRuntime, runtime: OrgViewRuntime): Promise<void> {
  if (runtime.activeRun || !runtime.pendingEpics.size) {
    return;
  }
  const loaded = await runtime.load();
  if (!loaded.ok || runtime.activeRun) {
    return;
  }
  const wanted = [...runtime.pendingEpics];
  const epics = await movableEpics(loaded.ctx, wanted).catch(() => [] as string[]);
  if (runtime.activeRun) {
    return;
  }
  wanted.forEach((id) => runtime.pendingEpics.delete(id));
  if (epics.length) {
    const r = await resumeDepartment(core, runtime, epics);
    if (!r.ok) {
      if (runtime.activeRun) {
        epics.forEach((id) => runtime.pendingEpics.add(id));
      } else {
        toast(core, "error", r.error ?? "Could not continue.");
      }
    }
  }
}

/** ORG-160 `continue`: open epics that can move, then the ready backlog. */
async function continueDepartment(core: CoreRuntime, runtime: OrgViewRuntime, ctx: BoardContext): Promise<OrgActionResult> {
  const epics = await movableEpics(ctx);
  const backlog = await backlogTickets(ctx);
  if (!epics.length && !backlog.length) {
    return { ok: false, error: "Nothing is waiting to continue.", changed: [] };
  }
  const r = await resumeDepartment(core, runtime, epics, backlog);
  return r.ok ? { ok: true, changed: [...epics, ...backlog] } : { ok: false, error: r.error, changed: [] };
}

/** Once per window: an earlier window closed or crashed with epics in flight. Nothing runs until the CEO says so. */
async function offerContinue(core: CoreRuntime, runtime: OrgViewRuntime): Promise<void> {
  if (runtime.offeredContinue || runtime.activeRun) {
    return;
  }
  const loaded = await runtime.load();
  if (!loaded.ok) {
    return;
  }
  runtime.offeredContinue = true;
  if (foreignLeaseHolder(loaded.ctx.store.info.path)) {
    return;
  }
  const epics = await movableEpics(loaded.ctx);
  if (!epics.length || runtime.activeRun) {
    return;
  }
  // Not awaited by the tick: a toast may stay open for hours.
  void Promise.resolve(core.ide.showToast("info", `Knox Department: ${epics.join(", ")} stopped before finishing.`, "Continue"))
    .then((choice: unknown) => (choice === "Continue" ? resumeDepartment(core, runtime, epics) : undefined))
    .catch(() => undefined);
}

/**
 * Department mode send (ORG-045). The L0 rule check is pure and answers at
 * once (`fast_path`: the GUI runs today's turn, contract I-7). Anything else
 * starts `runEpic` in the background and returns; the board, the jobs panel
 * (seat rows), and `org/update` show progress, and a toast reports the end.
 */
export async function runDepartment(core: CoreRuntime, runtime: OrgViewRuntime, data: OrgRunRequest): Promise<OrgRunResult> {
  const message = typeof data?.message === "string" ? data.message.trim() : "";
  if (!message) {
    return { kind: "error", error: "Describe what you want built." };
  }
  const loaded = await runtime.load();
  if (!loaded.ok) {
    return { kind: "error", error: loaded.error ?? "The Department is off (knoxchat.org.enabled)." };
  }
  const intake = await classifyIntake(message, loaded.ctx.chart);
  if (intake.level === "L0") {
    return { kind: "fast_path", level: intake.level, reasons: intake.reasons };
  }
  if (runtime.activeRun) {
    return { kind: "error", error: BUSY };
  }
  const permissions = { permissionMode: data.permissionMode, toolSettings: data.toolSettings };
  runtime.lastRunPermissions = permissions;
  const started = await launchRun(core, runtime, loaded.ctx, {
    prefix: "r",
    permissions,
    attended: true,
    work: async (dep, signal) => {
      const result = await runEpic(dep, { message, signal });
      const body =
        result.kind === "fast_path"
          ? "Handled as a small change."
          : `${result.intake.epic.id}: ${result.tickets.filter((t) => t.state === "done").length}/${result.planning.tickets.length} tickets done.`;
      toast(core, "info", body);
    },
  });
  return started.ok ? { kind: "started", runId: started.runId, level: intake.level, reasons: intake.reasons } : { kind: "error", error: started.error };
}

/**
 * Pick open epics (and backlog tickets) up again: one background run, epics
 * in order, same toast and jobs rows as `org/run`.
 */
export async function resumeDepartment(
  core: CoreRuntime,
  runtime: OrgViewRuntime,
  epicIds: readonly string[],
  ticketIds: readonly string[] = [],
): Promise<{ ok: boolean; runId?: string; error?: string }> {
  const loaded = await runtime.load();
  if (!loaded.ok) {
    return { ok: false, error: loaded.error ?? "The Department is off." };
  }
  return launchRun(core, runtime, loaded.ctx, {
    prefix: "r",
    permissions: resumePermissions(runtime),
    attended: true,
    work: async (dep, signal) => {
      const lines: string[] = [];
      for (const id of epicIds) {
        if (signal.aborted) {
          break;
        }
        const r = await continueEpic(dep, id, { signal });
        lines.push(`${id}: ${r.tickets.filter((t) => t.state === "done").length}/${r.resumed.length} resumed tickets done.`);
      }
      if (ticketIds.length && !signal.aborted) {
        await beforeRun(dep);
        const r = await dispatchTickets(dep, ticketIds, { signal });
        lines.push(`Backlog: ${r.runs.filter((t) => t.state === "done").length}/${ticketIds.length} tickets done.`);
      }
      if (lines.length) {
        toast(core, "info", lines.join(" "));
      }
    },
  });
}

/** ORG-147: a PRD becomes an epic, run in the background like `org/run`; the trace memo lands in the inbox. */
export async function runDepartmentSpec(core: CoreRuntime, runtime: OrgViewRuntime, data: OrgSpecRequest | undefined): Promise<OrgSpecResult> {
  const prd = typeof data?.prd === "string" ? data.prd : "";
  const parsed = parsePrd(prd);
  if ("error" in parsed) {
    return { ok: false, error: parsed.error };
  }
  const loaded = await runtime.load();
  if (!loaded.ok) {
    return { ok: false, error: loaded.error ?? "The Department is off (knoxchat.org.enabled)." };
  }
  if (runtime.activeRun) {
    return { ok: false, error: BUSY };
  }
  const permissions = { permissionMode: data?.permissionMode, toolSettings: data?.toolSettings };
  runtime.lastRunPermissions = permissions;
  const started = await launchRun(core, runtime, loaded.ctx, {
    prefix: "sp",
    permissions,
    attended: true,
    work: async (dep, signal) => {
      const r = await runSpecEpic(dep, { prd, signal });
      if (!r.ok) {
        toast(core, "error", r.error);
        return;
      }
      const m = specMetrics(r.trace);
      toast(core, "info", `${r.epicId} ${parsed.title}: ${m.done}/${m.requirements} requirements done${m.uncovered ? `, ${m.uncovered} without a ticket` : ""}. The trace is in the CEO inbox.`);
    },
  });
  return started.ok ? { ok: true, runId: started.runId, title: parsed.title, requirements: parsed.requirements.length } : started;
}

/** ORG-140: the HoE drafts a roadmap for the CEO's goal (background); the adopt decision lands in the inbox. */
export async function draftDepartmentRoadmap(core: CoreRuntime, runtime: OrgViewRuntime, data: OrgRoadmapRequest | undefined): Promise<OrgRoadmapResult> {
  const goal = typeof data?.goal === "string" ? data.goal.trim() : "";
  if (!goal) {
    return { ok: false, error: "Write the goal first." };
  }
  const loaded = await runtime.load();
  if (!loaded.ok) {
    return { ok: false, error: loaded.error ?? "The Department is off (knoxchat.org.enabled)." };
  }
  const weeks = typeof data?.weeks === "number" ? data.weeks : undefined;
  const budgetTokens = typeof data?.budgetTokens === "number" ? data.budgetTokens : undefined;
  return launchRun(core, runtime, loaded.ctx, {
    prefix: "rm",
    // The draft is read-only work (one HoE session); edits mode is the narrowest that runs it.
    permissions: resumePermissions(runtime),
    attended: true,
    work: async (dep) => {
      const r = await draftRoadmap(dep, { goal, weeks, budgetTokens });
      toast(core, r.ok ? "info" : "error", r.ok ? `${r.roadmap.id}: ${r.roadmap.items.length} epics drafted. Adopt it in the CEO inbox (${r.decision.id}).` : r.error,
      );
    },
  });
}

/**
 * ORG-140 scheduler tick: when the Department is on, idle, and has an active
 * roadmap, do what `planRoadmapTick` allows (weekly report, budget ask,
 * continue, start the next item). Uses the last run's permissions, Edits
 * when unknown (never the wider default). Returns the run id, or undefined.
 */
export async function tickRoadmap(core: CoreRuntime, runtime: OrgViewRuntime): Promise<string | undefined> {
  if (runtime.activeRun) {
    return undefined;
  }
  const loaded = await runtime.load();
  if (!loaded.ok) {
    return undefined;
  }
  const roadmap = await activeRoadmap(loaded.ctx.store);
  if (!roadmap || runtime.activeRun) {
    return undefined;
  }
  const started = await launchRun(core, runtime, loaded.ctx, {
    prefix: "rmt",
    permissions: resumePermissions(runtime),
    attended: false,
    onError: (message) => {
      // Every 15 minutes: say a new problem once.
      if (runtime.lastTickError !== message) {
        runtime.lastTickError = message;
        toast(core, "error", message);
      }
    },
    work: async (dep, signal) => {
      const r = await runRoadmapTick(dep, roadmap.id, { signal, lastDriven: runtime.roadmapDriven });
      runtime.lastTickError = undefined;
      const parts = [
        r.started ? `started ${r.started.item}${r.started.epicId ? ` as ${r.started.epicId}` : " (small change: run it as a chat turn)"}` : "",
        r.continued.length ? `continued ${r.continued.join(", ")}` : "",
        r.report ? "weekly report in the inbox" : "",
        r.budgetDecision ? `budget cap reached (${r.budgetDecision})` : "",
        r.closed ? "roadmap done" : "",
      ].filter(Boolean);
      if (parts.length) {
        toast(core, r.budgetDecision ? "warning" : "info", `${roadmap.id}: ${parts.join("; ")}.`);
      }
    },
  });
  return started.ok ? started.runId : undefined;
}

/** A red-baseline question nobody answers must not hold the run slot forever. */
const CONFIRM_RED_MS = 5 * 60_000;

async function confirmRedBaseline(core: CoreRuntime, reason: string, signal: AbortSignal): Promise<boolean> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let onAbort: (() => void) | undefined;
  const choice = await Promise.race([
    Promise.resolve(core.ide.showToast("warning", `Knox Department: ${reason.split("\n")[0]}`, "Start Anyway")).catch(() => undefined),
    new Promise<undefined>((resolve) => (timer = setTimeout(() => resolve(undefined), CONFIRM_RED_MS))),
    new Promise<undefined>((resolve) => {
      onAbort = () => resolve(undefined);
      signal.addEventListener("abort", onAbort, { once: true });
    }),
  ]);
  clearTimeout(timer);
  if (onAbort) {
    signal.removeEventListener("abort", onAbort);
  }
  return (choice as unknown) === "Start Anyway";
}

function rootPaths(dirs: readonly string[]): string[] {
  return dirs.map((d) => localPathOrUriToPath(d).replace(/[\\/]+$/, ""));
}

/** Discard one ticket's worktree, in the repo it lives in (ORG-141). */
async function releaseTicket(core: CoreRuntime, ctx: BoardContext, ticketId: string): Promise<void> {
  const roots = rootPaths(await core.ide.getWorkspaceDirs().catch(() => [] as string[]));
  const ticket = await ctx.store.get("ticket", ticketId);
  const dir = ticket?.repo ? repoIdsFor(roots).find((r) => r.id === ticket.repo)?.dir : roots[0];
  if (!dir) {
    throw new Error(`no open folder for ${ticket?.repo ?? ticketId}`);
  }
  await createTicketWorktreeManager(DEFAULT_TREES, { ide: core.ide, workspaceDir: dir }).release(ticketId);
}

/** The live Department for this window's workspace (shared by `org/run` and on-call). */
async function hostDepartmentFor(
  core: CoreRuntime,
  runtime: OrgViewRuntime,
  ctx: BoardContext,
  options: { runId: string; signal: AbortSignal; attended?: boolean; permissionMode?: string; toolSettings?: OrgRunRequest["toolSettings"] },
): Promise<{ ok: true; dep: Department } | { ok: false; error: string }> {
  try {
    const workspaceDir = await runtime.workspaceDir();
    const { config } = await core.configHandler.loadConfig();
    const title = config?.selectedModelByRole?.chat?.title ?? "";
    const llm = title ? await core.configHandler.llmFromTitle(title).catch(() => undefined) : undefined;
    if (!llm) {
      return { ok: false, error: "No chat model is available." };
    }
    const settings = await core.ide.getIdeSettings().catch(() => ({}) as Awaited<ReturnType<IDE["getIdeSettings"]>>);
    const dirs = await core.ide.getWorkspaceDirs().catch(() => [] as string[]);
    const dep = await createHostDepartment({
      ide: core.ide,
      workspaceDir,
      llm,
      resolveModel: (t) => core.configHandler.llmFromTitle(t).catch(() => undefined),
      tools: config?.tools ?? [],
      permissionMode: options.permissionMode,
      toolSettings: options.toolSettings,
      board: ctx,
      runId: options.runId,
      signal: options.signal,
      verifyCommand: settings.agentVerifyCommand,
      hooks: runtime.hooks,
      memoryWorkspaceDir: dirs[0],
      recipeReplay: resolveOrgSettings({ enabled: settings.orgEnabled, recipeReplay: settings.orgRecipeReplay }).recipeReplay,
      otherRoots: rootPaths(dirs).slice(1),
      gitHosted: resolveOrgSettings({ enabled: settings.orgEnabled, gitHosted: settings.orgGitHosted }).gitHosted ? {} : undefined,
      confirmRedBaseline: options.attended ? (reason) => confirmRedBaseline(core, reason, options.signal) : undefined,
    });
    return { ok: true, dep };
  } catch (error) {
    return { ok: false, error: error instanceof Error ? error.message : String(error) };
  }
}

/**
 * ORG-111: the user's terminal build or test went red. On-call runs only when
 * the Department is on and has landed something; it opens an incident only
 * when a department landing may be the cause and the department's own
 * verify reproduces the red (`reportRedTree`). A mitigated incident gets its
 * postmortem at once (ORG-112). The fix ticket waits `ready` on the board.
 */
/** ORG-195: only with `confirm`, only while nothing else drives the org. */
export async function handleUndoEpic(core: CoreRuntime, runtime: OrgViewRuntime, action: { epicId: string; confirm: boolean }): Promise<OrgActionResult> {
  const loaded = await runtime.load();
  if (!loaded.ok) {
    return { ok: false, error: loaded.error ?? "the Department is off", changed: [] };
  }
  if (action.confirm !== true) {
    return { ok: false, error: "undoing an epic needs confirmation", changed: [] };
  }
  const runId = `undo${Date.now().toString(36)}${++runCounter}`;
  const controller = startSeatRun(runId);
  let lease: RunLease | undefined;
  try {
    const taken = await acquireRunLease(loaded.ctx.store.info.path, () => controller.abort());
    if (!taken.ok) {
      return { ok: false, error: taken.error, changed: [] };
    }
    lease = taken.lease;
    const built = await hostDepartmentFor(core, runtime, loaded.ctx, { runId, signal: controller.signal });
    if (!built.ok) {
      return { ok: false, error: built.error, changed: [] };
    }
    await recoverReverts(built.dep);
    const r = await undoEpic(built.dep, String(action.epicId));
    await runtime.notify(loaded.ctx.store);
    return { ok: r.ok, ...(r.reason ? { error: r.reason } : {}), changed: r.reverted.length ? [String(action.epicId), ...r.reverted] : [] };
  } catch (error) {
    return { ok: false, error: error instanceof Error ? error.message : String(error), changed: [] };
  } finally {
    await lease?.release();
    endSeatRun(runId);
  }
}

/** Skipped while a run holds the lease: the next run starts with the same check. */
export async function handleTreeRestored(core: CoreRuntime, runtime: OrgViewRuntime): Promise<{ offTree: string[]; backOnTree: string[] }> {
  const none = { offTree: [], backOnTree: [] };
  const loaded = await runtime.load();
  const workspaceDir = await runtime.workspaceDir();
  if (!loaded.ok || !workspaceDir || !listLandingRecords({ store: loaded.ctx.store }).length) {
    return none;
  }
  const taken = await acquireRunLease(loaded.ctx.store.info.path, () => {});
  if (!taken.ok) {
    return none;
  }
  try {
    const dirs = await core.ide.getWorkspaceDirs().catch(() => [] as string[]);
    const dep = createReconcileDepartment({ ide: core.ide, workspaceDir, board: loaded.ctx, memoryWorkspaceDir: dirs[0], otherRoots: rootPaths(dirs).slice(1) });
    const { offTree, backOnTree } = await reconcileWork(dep);
    return { offTree, backOnTree };
  } finally {
    await taken.lease.release();
  }
}

export async function handleRedBuild(core: CoreRuntime, runtime: OrgViewRuntime, data: OrgRedBuildRequest | undefined): Promise<OrgRedBuildResult> {
  const command = typeof data?.command === "string" ? data.command.trim() : "";
  if (!command || (data?.category && data.category !== "build" && data.category !== "test")) {
    return { handled: false, reason: "not a build or test failure" };
  }
  if (runtime.onCallBusy) {
    return { handled: false, reason: "on-call is already running" };
  }
  const loaded = await runtime.load();
  if (!loaded.ok) {
    return { handled: false, reason: loaded.error ?? "the Department is off" };
  }
  if (!listLandingRecords({ store: loaded.ctx.store }).length) {
    return { handled: false, reason: "the Department has not landed anything" };
  }
  runtime.onCallBusy = true;
  const runId = `oncall${Date.now().toString(36)}${++runCounter}`;
  const controller = startSeatRun(runId);
  let lease: RunLease | undefined;
  try {
    const taken = await acquireRunLease(loaded.ctx.store.info.path, () => controller.abort());
    if (!taken.ok) {
      return { handled: false, reason: taken.error };
    }
    lease = taken.lease;
    const built = await hostDepartmentFor(core, runtime, loaded.ctx, { runId, signal: controller.signal });
    if (!built.ok) {
      return { handled: false, reason: built.error };
    }
    const exit = typeof data?.exitCode === "number" ? ` (exit ${data.exitCode})` : "";
    await recoverReverts(built.dep);
    await reconcileWork(built.dep);
    const oc = await reportRedTree(built.dep, {
      trigger: `\`${command.slice(0, 300)}\` failed in the terminal${exit}`,
      source: "user_build",
      output: typeof data?.output === "string" ? data.output.slice(-8_000) : undefined,
    });
    let postmortem = false;
    if (oc.incident?.state === "mitigated") {
      postmortem = !(await runPostmortem(built.dep, oc.incident.id).catch(() => ({ skipped: "failed" }))).skipped;
    }
    if (oc.incident) {
      toast(core, oc.outcome === "reverted" ? "warning" : "info", oc.outcome === "reverted"
          ? `${oc.incident.id}: reverted ${oc.culprit}${oc.fixTicket ? `; fix ticket ${oc.fixTicket.id}` : ""}.`
          : `${oc.incident.id}: ${oc.outcome.replace(/_/g, " ")}. See the CEO inbox.`,
      );
      await runtime.notify(loaded.ctx.store);
    }
    return { handled: true, outcome: oc.outcome, incidentId: oc.incident?.id, culprit: oc.culprit, fixTicket: oc.fixTicket?.id, postmortem };
  } catch (error) {
    return { handled: false, reason: error instanceof Error ? error.message : String(error) };
  } finally {
    await lease?.release();
    endSeatRun(runId);
    runtime.onCallBusy = false;
  }
}
