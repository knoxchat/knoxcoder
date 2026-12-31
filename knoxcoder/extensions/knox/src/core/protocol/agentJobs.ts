/** Shared wire types for the background agent jobs panel (P3.10). */

/** `seat`: a Department seat session (ORG-046). */
export type AgentBackgroundJobKind = "shell" | "task" | "bg" | "seat";
export type AgentBackgroundJobStatus =
  | "running"
  | "exited"
  | "killed"
  | "failed"
  | "done"
  | "merged"
  | "discarded";
export type AgentJobEvent = "started" | "updated" | "completed";
export type AgentJobAction =
  | "list"
  | "kill"
  | "killAll"
  | "dismiss"
  | "clear"
  | "merge"
  | "discard"
  | "start";

export interface AgentBackgroundJob {
  id: string;
  kind: AgentBackgroundJobKind;
  title: string;
  status: AgentBackgroundJobStatus;
  startedAt?: number;
  endedAt?: number;
  exitCode?: number | null;
  detail?: string;
  /** Last ~4KB of stdout/stderr for the expandable jobs row. */
  output?: string;
  truncated?: boolean;
  /** Full untruncated log for make/ninja/gcc/qemu jobs (HL-09). */
  logPath?: string;
}

export interface AgentJobsRequest {
  action: AgentJobAction;
  jobId?: string;
  /** Required for `start`: the task to run in a worktree. */
  task?: string;
  /** Inherited from the session; default Edits. Auto skips shell prompts. */
  permissionMode?: string;
}

export interface AgentJobsResponse {
  ok: boolean;
  error?: string;
  jobs: AgentBackgroundJob[];
}

export interface AgentJobUpdate {
  event: AgentJobEvent;
  job: AgentBackgroundJob;
  jobs: AgentBackgroundJob[];
}
