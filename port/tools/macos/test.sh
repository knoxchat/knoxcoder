#!/bin/bash
#
# Runs the tests of KnoxCoder 3 on a Mac: the same that GitHub runs for Linux and Windows. Run setup.sh first.
#
# Usage:
#   port/tools/macos/test.sh                          # Knox, the editor and the lints, one after the other
#   port/tools/macos/test.sh knox | editor | clippy   # only that part; several can be named
#   port/tools/macos/test.sh app                      # start the app that build_dmg.sh packaged, and test it from inside
#   port/tools/macos/test.sh -p <crate> [<filter>...] # tests of one crate (app, exthost, knox_core, ...) with a filter in their names
#
# The logs are in .build/macos/logs. .build/macos/report.txt has the versions, the results and the failed tests, without
# your user name or home folder: send that file when something fails.
#
set -uo pipefail
parts=()
crate=
filters=()
while [[ $# -gt 0 ]]; do
  case $1 in
    knox | editor | clippy | app) parts+=("$1") ;;
    -p)
      [[ $# -ge 2 ]] || { echo "-p needs the name of a crate" >&2; exit 2; }
      crate=$2
      shift 2
      filters=(${@+"$@"})
      break
      ;;
    -h | --help) sed -n '3,14s/^# \{0,1\}//p' "$0"; exit 0 ;;
    *) echo "Unknown part: $1 (try --help)" >&2; exit 2 ;;
  esac
  shift
done
source "$(dirname "$0")/lib.sh"
need_setup
if [[ -z $crate && ${#parts[@]} == 0 ]]; then
  parts=(knox editor clippy)
fi

# The tests that need ripgrep fail without it, and none of them may write into the ~/.knoxcoder of the user.
export KNOX_REQUIRE_TEST_RG=1 KNOX_TEST_RG=$VSCODE_SRC/node_modules/@vscode/ripgrep-universal/bin/darwin-arm64/rg
[[ -x $KNOX_TEST_RG ]] || die "There is no ripgrep at $KNOX_TEST_RG. Run port/tools/macos/setup.sh again."
# macOS lets a program have 256 files open, and one with hundreds of tests needs more. The app raises this itself.
if [[ $(ulimit -Sn) != unlimited && $(ulimit -Sn) -lt 10240 ]]; then
  ulimit -Sn 10240 2>/dev/null || ulimit -Sn "$(ulimit -Hn)"
fi
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
export KNOX_GLOBAL_DIR=$scratch/knox

report=$WORK/report.txt
without_names() { sed -e "s#$HOME#~#g" -e "s#/Users/$(id -un)#~#g"; }
{
  echo "KnoxCoder $(git rev-parse --short HEAD)$([[ -z $(git status --porcelain --untracked-files=no) ]] || echo ' with local changes')"
  echo "macOS $(sw_vers -productVersion) ($(sw_vers -buildVersion)), $(sysctl -n machdep.cpu.brand_string), $(($(sysctl -n hw.memsize) / 1073741824)) GB"
  echo "$(xcodebuild -version | tr '\n' ' '), $( (cd native && rustc --version)), Bun $(bun --version), Zig $(zig version)"
} | without_names > "$report"

# The compile errors and what failed tests printed.
problems() {
  tr -d '\r' < "$1" | sed $'s/\x1b\\[[0-9;]*m//g' | awk '
    /^error(\[|:)/ { left = 12 }
    /^failures:$/ { open = 1 }
    /^test result:/ { open = 0 }
    open || left > 0 { print; left-- }' | head -400
}

failed=0
run() { # run <name> <command…>
  local name=$1 log=$WORK/logs/$1.log code=0 started=$SECONDS totals
  shift
  step "$name (log: .build/macos/logs/$name.log)"
  "$@" 2>&1 | tee "$log" || code=1
  totals=$(awk '/^test result:/ { passed += $4; failed += $6; ignored += $8; any = 1 } END { if (any) printf ", %d passed, %d failed, %d ignored", passed, failed, ignored }' "$log")
  {
    echo
    echo "$name: $([[ $code == 0 ]] && echo ok || echo FAILED)$totals, $(((SECONDS - started) / 60)) min"
    [[ $code == 0 ]] || problems "$log"
  } | without_names >> "$report"
  [[ $code == 0 ]] || failed=1
}

start_app() {
  local app=${APP:-$ROOT/native/target/KnoxCoder.app}
  local plist=$app/Contents/Info.plist
  [[ -f $plist ]] || { echo "error: there is no $app. Run ./build_dmg.sh --skip-sign first."; return 1; }
  [[ $(plutil -extract CFBundleIdentifier raw "$plist") == com.knoxcoder.knoxcoder ]] || { echo "error: another bundle id"; return 1; }
  [[ $(plutil -extract CFBundleURLTypes.0.CFBundleURLSchemes.0 raw "$plist") == knoxcoder ]] || { echo "error: another URL scheme"; return 1; }
  codesign --verify --deep --strict "$app" || return 1
  APP=$app/Contents/MacOS/knoxcoder port/tools/linux/smoke
}

if [[ -n $crate ]]; then
  run "$crate" run_cargo test -p "$crate" --locked -- ${filters[@]+"${filters[@]}"}
fi
for part in ${parts[@]+"${parts[@]}"}; do
  case $part in
    knox) run knox run_cargo test -p 'knox_*' --locked --no-fail-fast --lib --bins --tests ;;
    editor) run editor run_cargo test --workspace --exclude 'knox_*' --locked --no-fail-fast --lib --bins --tests ;;
    clippy) run clippy run_cargo clippy --workspace --all-targets --locked -- -D warnings ;;
    app) run app start_app ;;
  esac
done

step "Report"
cat "$report"
printf '\nThis is the file .build/macos/report.txt\n'
exit $failed
