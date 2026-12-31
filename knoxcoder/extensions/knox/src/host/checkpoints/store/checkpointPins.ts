/**
 * Checkpoints other subsystems still name (ORG-181).
 *
 * `blobPins.ts` keeps blobs alive; this keeps whole checkpoint records. The
 * Department registers the ids its landing records and open journals point
 * at, so retention (count / age / quota) cannot remove the undo of a landing.
 * A user can still delete one by hand.
 *
 * A provider that throws makes retention delete nothing: losing an undo is
 * worse than keeping an old checkpoint.
 */

export type CheckpointPinProvider = () => Promise<Iterable<string>> | Iterable<string>;

const providers = new Map<string, CheckpointPinProvider>();

/** Register (or replace) a provider by name. Returns an unregister function. */
export function registerCheckpointPinProvider(name: string, provider: CheckpointPinProvider): () => void {
    providers.set(name, provider);
    return () => {
        if (providers.get(name) === provider) {
            providers.delete(name);
        }
    };
}

/** True when a provider names the checkpoint, or a provider failed (fail closed). */
export async function isCheckpointReferenced(checkpointId: string): Promise<boolean> {
    for (const provider of providers.values()) {
        try {
            for (const id of await provider()) {
                if (id === checkpointId) {
                    return true;
                }
            }
        } catch {
            return true;
        }
    }
    return false;
}
