// The VS Code tree the port reads (milestone 22), resolved as native/vscode_src.rs does: $VSCODE_SRC (relative
// to the repo root), else upstream/.
import { join, resolve } from 'node:path';

export const vscodeSrc = resolve(join(import.meta.dir, '../../..'), process.env.VSCODE_SRC ?? 'upstream');
