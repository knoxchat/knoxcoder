import { ORG_CHECKPOINT_PIN_PROVIDER, orgReferencedCheckpointIds } from 'core/org/checkpointPins';

import { registerCheckpointPinProvider } from './store/checkpointPins';

/** Keep the checkpoints the Department's landing records name out of retention (ORG-181). */
export function registerOrgCheckpointPins(): () => void {
    return registerCheckpointPinProvider(ORG_CHECKPOINT_PIN_PROVIDER, () => orgReferencedCheckpointIds());
}
