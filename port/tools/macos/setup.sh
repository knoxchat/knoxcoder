#!/bin/bash
#
# Prepares a Mac and this checkout to build, test and debug KnoxCoder 3. Run it once, and again after a pull:
# a step that is done is skipped. It installs nothing on the system: it says what is missing and how to get it.
#
# Usage:
#   port/tools/macos/setup.sh           # check the tools, then get VS Code's sources and build the extension host
#   port/tools/macos/setup.sh --check   # only check the tools
#
set -euo pipefail
ONLY_CHECK=false
for arg in "$@"; do
  case $arg in
    --check) ONLY_CHECK=true ;;
    -h | --help) sed -n '3,9s/^# \{0,1\}//p' "$0"; exit 0 ;;
    *) echo "Unknown option: $arg (try --help)" >&2; exit 2 ;;
  esac
done
source "$(dirname "$0")/lib.sh"
log_to setup

missing=0
check() { # check <name> <how to get it> <command…>: the command prints what there is, or fails.
  local name=$1 fix=$2 found
  shift 2
  if found=$("$@" 2>/dev/null) && [[ -n $found ]]; then
    printf '  ok       %-12s %s\n' "$name" "$found"
  else
    printf '  MISSING  %-12s %s\n' "$name" "$fix"
    missing=$((missing + 1))
  fi
}
# Not head: a program that still writes when head ends has failed.
first_line() { "$@" 2>/dev/null | awk 'NR == 1'; }
macos() { [[ $(sw_vers -productVersion | cut -d. -f1) -ge 13 ]] && sw_vers -productVersion; }
# app's build.rs draws the Dock icons with the Icon Composer of Xcode 26.
xcode() { [[ $(xcodebuild -version | awk 'NR == 1 { split($2, version, "."); print version[1] }') -ge 26 ]] && first_line xcodebuild -version; }
metal() { xcrun metal --version >/dev/null && first_line xcrun metal --version; }
node_24() { [[ $(node -p 'process.versions.node.split(".")[0]') -ge 24 ]] && node --version; }
# package-app puts this Bun into the app.
bun_pinned() { [[ $(bun --version) == "$BUN_VERSION" ]] && bun --version; }

step "Tools"
check macOS "version 13 or later is needed" macos
check Xcode "install Xcode 26 or later, open it once, then: sudo xcode-select --switch /Applications/Xcode.app" xcode
check Metal "xcodebuild -downloadComponent metalToolchain" metal
check git "xcode-select --install" first_line git --version
check Rust "https://rustup.rs (native/rust-toolchain.toml picks the version)" first_line rustup --version
check "Bun $BUN_VERSION" "curl -fsSL https://bun.sh/install | bash -s bun-v$BUN_VERSION" bun_pinned
check "Node 24" "brew install node@24, and put it on the PATH" node_24
check CMake "brew install cmake" first_line cmake --version
if has uvx; then
  printf '  ok       %-12s %s\n' uv "$(first_line uvx --version)"
else
  printf '  later    %-12s %s\n' uv "only for the disk image: brew install uv"
fi
[[ $missing == 0 ]] || die "
$missing missing. Install them, open a new terminal and run this again."
[[ $ONLY_CHECK == false ]] || exit 0

if ! has zig || [[ $(zig version) != "$ZIG_VERSION" ]]; then
  step "Zig $ZIG_VERSION, which builds the terminal"
  archive=zig-aarch64-macos-$ZIG_VERSION.tar.xz
  download=$(mktemp -d)
  curl -fL --progress-bar -o "$download/$archive" "https://ziglang.org/download/$ZIG_VERSION/$archive"
  echo "75f1bc7a1e9852f17ec9a0c1895f767c4ec56d46bc8a834920eece1d0359dd8d  $download/$archive" | shasum -a 256 -c -
  tar xJf "$download/$archive" -C "$download"
  rm -rf "$WORK/zig-$ZIG_VERSION"
  mv "$download/zig-aarch64-macos-$ZIG_VERSION" "$WORK/zig-$ZIG_VERSION"
  rm -rf "$download"
  PATH=$WORK/zig-$ZIG_VERSION:$PATH
fi

step "Rust"
(cd native && rustup show active-toolchain && rustup target add wasm32-wasip2)

step "Packages of the terminal"
port/tools/build/fetch-ghostty-zig-packages

if [[ ! -f $VSCODE_SRC/package.json ]]; then
  step "VS Code 1.151.0 in $VSCODE_SRC"
  git clone --branch 1.151.0 --depth 1 https://github.com/microsoft/vscode "$VSCODE_SRC"
fi
# The mark is written when both ended: an install that was stopped halfway starts again.
if [[ ! -d $VSCODE_SRC/node_modules || $(cat "$WORK/upstream-ready" 2>/dev/null) != "$VSCODE_SRC" ]]; then
  step "VS Code's packages and extensions (10 to 20 minutes)"
  (
    cd "$VSCODE_SRC"
    VSCODE_SKIP_NODE_VERSION_CHECK=1 npx -y pnpm@12.26.0 install
    npx -y pnpm@12.26.0 run compile
  )
  printf '%s\n' "$VSCODE_SRC" > "$WORK/upstream-ready"
fi
# package-app takes the document types from the Info.plist of this app.
if [[ ! -d "$VSCODE_SRC/.build/electron/Code - OSS.app" ]]; then
  step "The reference app"
  (cd "$VSCODE_SRC" && node build/lib/electron.ts)
fi

step "Built-in extensions and grammars"
port/tools/build/fetch-builtin-extensions
bun port/tools/package/knox-grammars.ts

# The same question as package-app's: is an input newer than the bundle?
if [[ ! -f out-exthost/bootstrap-exthost.js ||
  -n $(find port/tools/build/build-exthost port/product.json port/patches/src-*.patch -newer out-exthost/bootstrap-exthost.js) ]]; then
  step "Extension host"
  bun port/tools/build/build-exthost
fi

cat <<'EOF'

Ready.
  port/tools/macos/debug.sh    build and start KnoxCoder with a profile of its own
  port/tools/macos/test.sh     run the tests
  ./build_dmg.sh               build, sign and notarize the app and the disk image
EOF
