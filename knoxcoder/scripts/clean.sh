#!/usr/bin/env bash
#
# Remove every installed node_modules directory in the repo, like `cargo clean`
# does for target/. Directories holding git-tracked files (test fixtures) are
# kept. Reinstall afterwards with `npm install`.
#
# Usage:
#   ./scripts/clean.sh              # delete all node_modules
#   ./scripts/clean.sh --dry-run    # list what would be deleted, delete nothing
#   ./scripts/clean.sh --help

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

DRY_RUN=0
for arg in "$@"; do
	case "$arg" in
		-n|--dry-run) DRY_RUN=1 ;;
		-h|--help)
			sed -n '2,11p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
			exit 0
			;;
		*) echo "Unknown option: $arg (try --help)" >&2; exit 2 ;;
	esac
done

# Without git, tracked fixtures cannot be told apart from installed packages.
if ! git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
	echo "Not a git checkout: $ROOT. Nothing was deleted." >&2
	exit 1
fi

count=0
total_kb=0
# -prune stops at the outermost node_modules; symlinks are never followed.
while IFS= read -r -d '' dir; do
	tracked="$(git ls-files -- "$dir")"
	if [ -n "$tracked" ]; then
		echo "keep     ${dir#./} (tracked by git)"
		continue
	fi
	kb="$(du -sk "$dir" | cut -f1)"
	if [ "$DRY_RUN" -eq 1 ]; then
		echo "would remove ${dir#./}"
	else
		echo "remove   ${dir#./}"
		rm -rf -- "$dir"
	fi
	count=$((count + 1))
	total_kb=$((total_kb + kb))
done < <(find . -name .git -prune -o -name node_modules -prune -print0)

verb="Removed"
[ "$DRY_RUN" -eq 1 ] && verb="Would remove"
echo "$verb $count node_modules directories ($((total_kb / 1024)) MiB)."
