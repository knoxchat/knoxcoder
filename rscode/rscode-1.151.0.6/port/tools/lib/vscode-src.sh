# Sourced by the tools: exports VSCODE_SRC, the VS Code tree the port reads (milestone 22), resolved as
# native/vscode_src.rs does: $VSCODE_SRC (relative to the repo root), else upstream/.
VSCODE_SRC=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && cd "${VSCODE_SRC:-upstream}" && pwd)
export VSCODE_SRC
