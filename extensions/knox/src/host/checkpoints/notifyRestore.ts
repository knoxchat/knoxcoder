import {
  recordSoulEvent,
  rewindMemoryForWorkspaceCheckpoint,
} from "core/context/soul/recordSoulEvent";

import { CheckpointManager } from "./CheckpointManager";

export interface CheckpointRestoredPayload {
  checkpointId: string;
  description?: string;
  restoredFiles: string[];
  sessionId?: string;
  memoryRewound?: boolean;
  memoryMessage?: string;
}

type RestoreListener = (payload: CheckpointRestoredPayload) => void;

let listener: RestoreListener | undefined;

export function setCheckpointRestoreListener(fn: RestoreListener | undefined): void {
  listener = fn;
}

const observers = new Set<() => void>();

/** Told after every restore, whatever surface it came from. Returns an unsubscribe. */
export function onCheckpointRestored(fn: () => void): () => void {
  observers.add(fn);
  return () => observers.delete(fn);
}

export async function notifyCheckpointRestored(
  checkpointId: string,
  restoredFiles: string[] = [],
  options?: { rewindMemory?: boolean },
): Promise<CheckpointRestoredPayload> {
  const manager = CheckpointManager.getInstance();
  const info = manager.getCheckpointInfo(checkpointId);
  const files =
    restoredFiles.length > 0
      ? restoredFiles
      : info?.fileSnapshots?.map((snapshot) => snapshot.relativePath) ?? [];
  const sessionId =
    (info?.conversationContext as { sessionId?: string } | undefined)?.sessionId ||
    manager.getBoundAgentSessionId() ||
    undefined;

  let memoryRewound = false;
  let memoryMessage: string | undefined;
  let memoryCheckpointId: number | undefined;

  if (options?.rewindMemory) {
    let rewindSessionId = sessionId;
    if (!rewindSessionId) {
      try {
        const { BrainManager } = await import("core/context/memory/brain/BrainManager");
        rewindSessionId = BrainManager.getActiveSessionId() || undefined;
      } catch {
        rewindSessionId = undefined;
      }
    }
    try {
      const rewind = await rewindMemoryForWorkspaceCheckpoint({
        sessionId: rewindSessionId ?? "",
        workspaceCheckpointId: checkpointId,
        createdAt: info?.created?.toISOString(),
      });
      memoryRewound = rewind.rewound;
      memoryMessage = rewind.message;
      memoryCheckpointId = rewind.memoryCheckpointId;
    } catch {
      memoryMessage = "Memory rewind failed; files were still restored.";
    }
  }

  const payload: CheckpointRestoredPayload = {
    checkpointId,
    description: info?.description,
    restoredFiles: files,
    sessionId,
    memoryRewound,
    memoryMessage,
  };

  listener?.(payload);
  for (const observer of observers) {
    observer();
  }
  // MC-34: undoing a recent recipe replay counts as a revert.
  void import("../extension/recipeFeedback").then((m) => m.recordRestoreFeedback(files)).catch(() => {});

  if (!sessionId) {
    return payload;
  }

  // NEW-18: the files this conversation's last answer changed were put back,
  // so that answer does not count as accepted for the memories it cited.
  try {
    const { BrainStore } = await import("core/context/memory/brain/BrainStore");
    const { voidLatestTurn } = await import("core/context/memory/brain/turnVoid");
    await voidLatestTurn(await BrainStore.get(), sessionId, "checkpoint_restore");
  } catch {
    // Attribution is best effort.
  }

  try {
    await recordSoulEvent({
      sessionId,
      kind: "restore",
      files,
      workspaceCheckpointId: checkpointId,
      memoryCheckpointId,
      ok: true,
      summary: [
        `Restored checkpoint ${checkpointId}${
          info?.description ? `: ${info.description}` : ""
        }`,
        memoryRewound ? memoryMessage : "",
      ]
        .filter(Boolean)
        .join(". "),
    });
  } catch {
    // Best-effort — restore already succeeded on disk.
  }

  return payload;
}
