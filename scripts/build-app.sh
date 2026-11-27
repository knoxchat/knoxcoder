#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

if [ -s "${NVM_DIR:-$HOME/.nvm}/nvm.sh" ]; then
	# shellcheck disable=SC1091
	source "${NVM_DIR:-$HOME/.nvm}/nvm.sh"
	nvm use 2>/dev/null || nvm use 24.22.3
fi

if [[ "$(uname -s)" != "Darwin" ]]; then
	echo "This script must be run on macOS."
	exit 1
fi

if [[ "$(uname -m)" != "arm64" ]]; then
	if [[ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" == "1" ]]; then
		echo "This shell is running under Rosetta. Re-run ./scripts/build-app.sh in a native Apple Silicon terminal."
	else
		echo "KnoxCoder macOS builds are Apple Silicon (darwin-arm64) only. Intel Macs are not supported."
	fi
	exit 1
fi

GULP_TASK="vscode-darwin-arm64"

echo "Building standalone KnoxCoder app ($GULP_TASK)..."
echo "This can take 20-40 minutes on the first run."
echo

npm run gulp -- "$GULP_TASK"

APP_PATH="$(dirname "$ROOT")/VSCode-darwin-arm64/KnoxCoder.app"

if [[ ! -d "$APP_PATH" ]]; then
	echo "Build finished but app bundle was not found at:"
	echo "  $APP_PATH"
	exit 1
fi

bash "$ROOT/build/darwin/refresh-app-timestamps.sh" "$APP_PATH"

echo
echo "Build complete!"
echo "  $APP_PATH"
echo
echo "Open directly:"
echo "  open \"$APP_PATH\""
echo
echo "Install to Applications (optional):"
echo "  ditto \"$APP_PATH\" \"/Applications/KnoxCoder.app\""
