#!/usr/bin/env bash
#
# Frees disk space: removes every target folder of Cargo and every node_modules folder in the project. Folders with files that
# git tracks (test fixtures) are kept, and so are the finished packages in native/target (the DMG, the zip of the updater, ...).
#
# Usage:
#   ./clean.sh                 # delete all target and node_modules folders
#   ./clean.sh target          # only the builds: the next one compiles everything again
#   ./clean.sh node_modules    # only the installed packages
#   ./clean.sh --packages      # the finished packages in native/target too
#   ./clean.sh --dry-run       # list what would be deleted, delete nothing
#   ./clean.sh --help
#
# Do not run it during a build. Afterwards port/tools/macos/setup.sh installs again what a Mac needs, and CONTRIBUTING.md has
# the steps for the other systems.

set -euo pipefail

DRY_RUN=0 PACKAGES=0 names=()
for arg in "$@"; do
  case $arg in
    target | node_modules) names+=("$arg") ;;
    --packages) PACKAGES=1 ;;
    -n | --dry-run) DRY_RUN=1 ;;
    -h | --help) sed -n '3,15s/^# \{0,1\}//p' "${BASH_SOURCE[0]}"; exit 0 ;;
    *) echo "Unknown option: $arg (try --help)" >&2; exit 2 ;;
  esac
done
((${#names[@]})) || names=(target node_modules)
cd "$(dirname "${BASH_SOURCE[0]}")"

# Without git, tracked fixtures cannot be told apart from installed packages.
if ! git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  echo "Not a git checkout: $PWD. Nothing was deleted." >&2
  exit 1
fi

wanted=(-name "${names[0]}")
((${#names[@]} == 1)) || wanted+=(-o -name "${names[1]}")
is_package=(-type f \( -name 'KnoxCoder-*' -o -name 'latest-*.json' -o -name SHA256SUMS \))
size() { du -skc "$@" | awk 'END { print $1 }'; }

count=0 total=0
# -prune stops at the outermost folder, and links are never followed. .claude has the worktrees of other sessions.
while IFS= read -r -d '' dir; do
  dir=${dir#./} name=${dir##*/} parent=$(dirname "$dir")
  # Another folder can be called target too.
  [[ $name != target || -f $parent/Cargo.toml || -f $dir/CACHEDIR.TAG ]] || continue
  # In the checkout that the folder belongs to: upstream has one of its own.
  if [[ -n $(git -C "$parent" ls-files -- "$name") ]]; then
    echo "keep          $dir (tracked by git)"
    continue
  fi
  kept=()
  if [[ $dir == native/target && $PACKAGES == 0 ]]; then
    while IFS= read -r -d '' package; do
      echo "keep          $package (a finished package: --packages)"
      kept+=("$package")
    done < <(find "$dir" -maxdepth 1 "${is_package[@]}" -print0)
  fi
  kb=$(size "$dir")
  ((${#kept[@]} == 0)) || kb=$((kb - $(size "${kept[@]}")))
  printf '%s  %s (%d MiB)\n' "$( ((DRY_RUN)) && echo 'would remove' || echo 'remove      ')" "$dir" $((kb / 1024))
  if ((DRY_RUN)); then
    :
  elif ((${#kept[@]})); then
    find "$dir" -mindepth 1 -maxdepth 1 ! \( "${is_package[@]}" \) -exec rm -rf -- {} +
  else
    rm -rf -- "$dir"
  fi
  count=$((count + 1)) total=$((total + kb))
done < <(find . \( -name .git -o -path ./.claude \) -prune -o -type d \( "${wanted[@]}" \) -prune -print0)

awk -v count="$count" -v kb="$total" -v dry="$DRY_RUN" 'BEGIN { printf "%s %d folders (%.1f GiB).\n", dry ? "Would remove" : "Removed", count, kb / 1048576 }'
