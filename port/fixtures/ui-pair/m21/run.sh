#!/bin/bash
# The m21 ui-pairs on a fresh git-repo.sh folder per app, as the steps change it: port/fixtures/ui-pair/m21/run.sh <out-dir> <steps name>...
# (on the Studio: port/tools/infra/studio --lane 'port/fixtures/ui-pair/m21/run.sh /tmp/out scm-view'; SETTINGS passes through).
out=$1; shift
for steps in "$@"; do
  for app in reference port; do
    port/fixtures/ui-pair/m21/git-repo.sh /tmp/m21-repo
    ONLY=$app FOLDER=/tmp/m21-repo port/tools/ui/ui-pair $out port/fixtures/ui-pair/m21/$steps.json
  done
done
