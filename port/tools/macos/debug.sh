#!/bin/bash
#
# Builds KnoxCoder 3 from this checkout and starts it. It gets settings, extensions, chats and memories of its own in
# .build/macos/profile, so the installed KnoxCoder and its data are not touched. Run setup.sh first.
#
# Usage:
#   port/tools/macos/debug.sh [options] [<folder or file>...]
#
# Options:
#   --release   the optimized build; it takes much longer to compile
#   --lldb      start it in the debugger: `run` starts, `bt` shows where it stopped
#   --fresh     begin with an empty profile
#   --my-data   use your own settings, chats and memories; close the installed KnoxCoder before
#   --logs      do not start it: print the logs of the last run
#
# macOS may ask to allow the key of Knox in the keychain, because each build has another signature. You can deny it.
#
set -euo pipefail
release=false lldb=false fresh=false own_profile=true only_logs=false
paths=()
for arg in "$@"; do
  case $arg in
    --release) release=true ;;
    --lldb) lldb=true ;;
    --fresh) fresh=true ;;
    --my-data) own_profile=false ;;
    --logs) only_logs=true ;;
    -h | --help) sed -n '3,17s/^# \{0,1\}//p' "$0"; exit 0 ;;
    -*) echo "Unknown option: $arg (try --help)" >&2; exit 2 ;;
    # lib.sh changes the working directory.
    /*) paths+=("$arg") ;;
    *) paths+=("$PWD/$arg") ;;
  esac
done
source "$(dirname "$0")/lib.sh"
profile=$WORK/profile
log=$WORK/logs/debug.log

if [[ $only_logs == true ]]; then
  [[ -f $log ]] || die "There is no log yet."
  cat "$log"
  last=$(ls -1d "$profile"/user-data/logs/*/ 2>/dev/null | tail -1)
  [[ -z $last ]] || find "$last" -name '*.log' -size +0 -exec sh -c 'printf "\n==> %s\n" "$1"; tail -200 "$1"' sh {} \;
  exit 0
fi
need_setup
[[ $fresh == false ]] || rm -rf "$profile"

step "Build"
if [[ $release == true ]]; then
  # Thin LTO: the full one needs 30 GB, and changes nothing that can be seen in a test.
  CARGO_PROFILE_RELEASE_LTO=${CARGO_PROFILE_RELEASE_LTO:-thin} run_cargo build --release -p app --locked
  binary=native/target/release/knoxcoder
else
  run_cargo build -p app --locked
  binary=native/target/debug/knoxcoder
fi

args=()
if [[ $own_profile == true ]]; then
  mkdir -p "$profile/knox"
  export KNOX_GLOBAL_DIR=$profile/knox
  args=(--user-data-dir "$profile/user-data" --extensions-dir "$profile/extensions")
fi
export RUST_BACKTRACE=1 KNOX_LOG_LEVEL=${KNOX_LOG_LEVEL:-debug}

step "Start (log: .build/macos/logs/debug.log, more with --logs)"
if [[ $lldb == true ]]; then
  debugger=lldb
  ! has rust-lldb || debugger=rust-lldb
  exec "$debugger" -- "$binary" ${args[@]+"${args[@]}"} ${paths[@]+"${paths[@]}"}
fi
"$binary" ${args[@]+"${args[@]}"} ${paths[@]+"${paths[@]}"} 2>&1 | tee "$log"
