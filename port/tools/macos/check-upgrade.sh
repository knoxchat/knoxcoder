#!/bin/bash
#
# Would an installed KnoxCoder 2.x take this update? Its updater, Squirrel.Mac, wants an app with its own bundle id that satisfies
# the requirement of its own signature: the same id, signed by the same team. An app that it refuses it downloads again every hour,
# and it says nothing. The requirement comes from the 2.3.6 that is on GitHub, which is downloaded once (182 MB).
#
#   port/tools/macos/check-upgrade.sh native/target/KnoxCoder-<version>-darwin-arm64-from-2.x.zip
#
set -euo pipefail
[[ $# == 1 && -f $1 ]] || { echo "Usage: port/tools/macos/check-upgrade.sh <KnoxCoder-…-from-2.x.zip>" >&2; exit 2; }
zip=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
source "$(dirname "$0")/lib.sh"

OLD=2.3.6
OLD_SHA256=9cac0ca402f91f0b873188f38bf28df81aa2aa58a00874d1ab42a5d9a887312b
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT

known=$WORK/signature-of-$OLD
if [[ ! -s $known ]]; then
  echo "Download KnoxCoder $OLD to see what its updater accepts"
  curl -fL --retry 3 --progress-bar -o "$temp/old.zip" "https://github.com/knoxchat/knoxcoder/releases/download/v$OLD/KnoxCoder-$OLD-darwin-arm64.zip"
  [[ $(shasum -a 256 "$temp/old.zip" | cut -d ' ' -f 1) == "$OLD_SHA256" ]] || die "That is not the published KnoxCoder $OLD."
  ditto -x -k "$temp/old.zip" "$temp/old"
  {
    plutil -extract CFBundleIdentifier raw "$temp/old/KnoxCoder.app/Contents/Info.plist"
    codesign -d -r- "$temp/old/KnoxCoder.app" 2>/dev/null | sed -n 's/^\(# \)\{0,1\}designated => //p'
  } > "$temp/known"
  [[ $(wc -l < "$temp/known") -eq 2 ]] || die "The signature of KnoxCoder $OLD could not be read."
  rm -rf "$temp/old" "$temp/old.zip"
  mv "$temp/known" "$known"
fi
id=$(sed -n 1p "$known")
requirement=$(sed -n 2p "$known")

ditto -x -k "$zip" "$temp/new"
app=$temp/new/KnoxCoder.app
[[ $(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist") == "$id" ]] || die "KnoxCoder $OLD would refuse $(basename "$zip"): its bundle id is not $id."
codesign --verify --deep --strict --all-architectures -R "=$requirement" "$app" ||
  die "KnoxCoder $OLD would refuse $(basename "$zip"): it is not signed by the team that signed $OLD."
echo "KnoxCoder $OLD accepts $(basename "$zip")."
