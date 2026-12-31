#!/usr/bin/env bash
#
# Decide whether a GitHub Actions job should run for this change set.
# Schedule and workflow_dispatch always run. Push/PR diffs vs PRECOMMIT_BASE.
#
# Usage:
#   PRECOMMIT_BASE=<sha> ./scripts/ci/gha-changed.sh --pattern '^src/foo/' --pattern '^src/bar/'
#   # prints run=true|false and exits 0
#   # with --github-output, also writes run= to $GITHUB_OUTPUT
#
set -euo pipefail

GITHUB_OUT=0
PATTERNS=()
while [[ $# -gt 0 ]]; do
	case "$1" in
		--github-output) GITHUB_OUT=1; shift ;;
		--pattern)
			if [[ $# -lt 2 ]]; then
				echo "gha-changed: --pattern needs an ERE" >&2
				exit 2
			fi
			PATTERNS+=("$2")
			shift 2
			;;
		-h|--help)
			sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
			exit 0
			;;
		*)
			echo "gha-changed: unknown option $1" >&2
			exit 2
			;;
	esac
done

if [[ ${#PATTERNS[@]} -eq 0 ]]; then
	echo "gha-changed: pass at least one --pattern" >&2
	exit 2
fi

event="${GITHUB_EVENT_NAME:-}"
run=false

if [[ "$event" == "schedule" || "$event" == "workflow_dispatch" ]]; then
	run=true
elif [[ -z "${PRECOMMIT_BASE:-}" || "$PRECOMMIT_BASE" =~ ^0+$ ]]; then
	# New branch or missing base: run rather than skip a real failure.
	run=true
else
	if ! git cat-file -e "${PRECOMMIT_BASE}^{commit}" 2>/dev/null; then
		git fetch --no-tags --depth=1 origin "$PRECOMMIT_BASE"
	fi
	# A depth-1 checkout has no merge base, so the three-dot diff fails there. Compare the two
	# trees instead, and run when neither diff works: a failed diff must not read as "no changes".
	if files="$(git diff --name-only --diff-filter=ACMR "${PRECOMMIT_BASE}...HEAD" 2>/dev/null)"; then
		:
	elif files="$(git diff --name-only --diff-filter=ACMR "${PRECOMMIT_BASE}" HEAD)"; then
		:
	else
		files=""
		run=true
	fi
	while IFS= read -r f; do
		[[ -z "$f" ]] && continue
		for p in "${PATTERNS[@]}"; do
			if printf '%s\n' "$f" | grep -E "$p" >/dev/null; then
				run=true
				break 2
			fi
		done
	done <<< "$files"
fi

echo "run=$run"
if [[ "$GITHUB_OUT" -eq 1 && -n "${GITHUB_OUTPUT:-}" ]]; then
	echo "run=$run" >> "$GITHUB_OUTPUT"
fi
