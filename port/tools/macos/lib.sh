# Sourced by the scripts for a Mac (setup.sh, test.sh, debug.sh and build_dmg.sh in the root): the checkout as the working directory,
# the pinned tools on the PATH, and a few helpers. macOS runs them with bash 3.2.
if [[ $(uname -s) != Darwin ]]; then
  echo "This script must be run on macOS." >&2
  exit 1
fi
if [[ $(uname -m) != arm64 ]]; then
  if [[ $(sysctl -n hw.optional.arm64 2>/dev/null) == 1 ]]; then
    echo "This shell is running under Rosetta. Run the script again in a native Apple Silicon terminal." >&2
  else
    echo "KnoxCoder for macOS is Apple Silicon (darwin-arm64) only. Intel Macs are not supported." >&2
  fi
  exit 1
fi

cd "$(dirname "${BASH_SOURCE[0]}")/../../.." || exit 1
ROOT=$PWD
export VSCODE_SRC=${VSCODE_SRC:-$ROOT/upstream}
# What these scripts write: logs, the profile of debug.sh, the pinned Zig. Git ignores it.
WORK=$ROOT/.build/macos
ZIG_VERSION=0.17.1
BUN_VERSION=1.4.5
mkdir -p "$WORK/logs"
if [[ -x $WORK/zig-$ZIG_VERSION/zig ]]; then
  PATH=$WORK/zig-$ZIG_VERSION:$PATH
fi
# rustup and the installer of Bun put theirs here, and a shell that was open before does not know.
PATH=$PATH:$HOME/.cargo/bin:$HOME/.bun/bin:/opt/homebrew/bin
export PATH

step() { printf '\n>>> %s\n' "$*"; }
die() { printf '%s\n' "$*" >&2; exit 1; }
# Everything from here on goes to the terminal and to this log.
log_to() { exec > >(tee "$WORK/logs/$1.log") 2>&1; }
has() { command -v "$1" >/dev/null 2>&1; }

# cargo gc (CONTRIBUTING.md) keeps native/target from growing without end. Cargo alone builds the same.
run_cargo() {
  if has cargo-gc; then
    (cd native && cargo gc "$@")
  else
    (cd native && cargo "$@")
  fi
}

# Stops with one line when setup.sh has not run in this checkout.
need_setup() {
  if [[ ! -f $VSCODE_SRC/package.json || ! -d $VSCODE_SRC/node_modules || ! -f out-exthost/bootstrap-exthost.js ]] || ! has cargo || ! has bun || ! has zig; then
    die "This checkout is not set up yet, or clean.sh removed its packages. Run port/tools/macos/setup.sh first."
  fi
}
