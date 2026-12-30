#!/bin/bash
# A git folder with staged, modified, added and deleted files, a folder x in both a and b, and a long-running task, for the m21 ui-pairs: port/fixtures/ui-pair/m21/git-repo.sh <folder>
set -e
d=${1:-/tmp/m21-repo}
rm -rf "$d"; mkdir -p "$d/src" "$d/.vscode" "$d/a/x" "$d/b/x"
cd "$d"
git init -q -b main
printf 'one\ntwo\nthree\nfour\nfive\n' > notes.txt
printf 'export const a = 1;\n' > src/main.ts
printf 'export const b = 2;\n' > src/util.ts
printf '# Readme\n' > README.md
printf 'one\n' > a/x/one.txt
printf 'two\n' > b/x/two.txt
printf '{"version":"2.0.0","tasks":[{"label":"watch","type":"shell","command":"sleep 600","problemMatcher":[]}]}\n' > .vscode/tasks.json
git add -A; git -c user.name=t -c user.email=t@t commit -qm init
printf 'one\nTWO\nthree\nfour\nfive\nsix\n' > notes.txt
printf 'export const a = 10;\n' > src/main.ts
git add src/main.ts
printf 'export const a = 100;\n' > src/main.ts
printf 'new\n' > added.txt
rm src/util.ts
