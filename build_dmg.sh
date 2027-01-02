#!/bin/bash
#
# macOS production build of KnoxCoder 3: compile, sign, notarize, and create the DMG and the zip of the updater.
# Apple Silicon (darwin-arm64) only. Run port/tools/macos/setup.sh once before.
#
# The signing configuration is .env.signing in the root of the repository, the same file as for 2.x: APPLE_SIGNING_IDENTITY,
# NOTARIZE, BUNDLE_ID, APPLE_ID, APPLE_PASSWORD and APPLE_TEAM_ID. Git ignores it.
#
# Usage:
#   ./build_dmg.sh                    # full production build + sign + notarize + DMG
#   ./build_dmg.sh --skip-sign        # a build for tests on this Mac, without .env.signing
#   ./build_dmg.sh --skip-notarize    # build and sign only
#   ./build_dmg.sh --skip-build       # package the binary that is already compiled
#   ./build_dmg.sh --dmg-only         # sign, notarize and create the DMG again, from the app that is already packaged
#   ./build_dmg.sh --app-zip <zip>    # the same with an app that another Mac built; needs no setup.sh and no sources
#
# Output, in native/target:
#   KnoxCoder.app
#   KnoxCoder-darwin-arm64.dmg                       for people
#   KnoxCoder-<version>-darwin-arm64.zip             for the updater, with latest-macos-arm64*.json
#   KnoxCoder-<version>-darwin-arm64-from-2.x.zip    for the updater of 2.x, with latest-darwin-arm64.json
#   SHA256SUMS                                       the sums of these three packages
# The log is .build/macos/logs/build_dmg.log.
#
set -euo pipefail
SKIP_BUILD=false SKIP_SIGN=false SKIP_NOTARIZE=false DMG_ONLY=false APP_ZIP=
while [[ $# -gt 0 ]]; do
  case $1 in
    --skip-build) SKIP_BUILD=true ;;
    --skip-sign) SKIP_SIGN=true ;;
    --skip-notarize) SKIP_NOTARIZE=true ;;
    --dmg-only) DMG_ONLY=true ;;
    --app-zip)
      [[ $# -ge 2 && -f $2 ]] || { echo "--app-zip needs the zip of an app" >&2; exit 2; }
      APP_ZIP=$(cd "$(dirname "$2")" && pwd)/$(basename "$2")
      shift
      ;;
    -h | --help) sed -n '3,25s/^# \{0,1\}//p' "$0"; exit 0 ;;
    *) echo "Unknown option: $1 (try --help)" >&2; exit 2 ;;
  esac
  shift
done
source "$(dirname "$0")/port/tools/macos/lib.sh"
log_to build_dmg

has bun || die "Bun is missing. Run port/tools/macos/setup.sh first."
has uvx || die "The disk image needs uv: brew install uv"
if [[ $SKIP_SIGN == true ]]; then
  export IDENTITY=- NOTARIZE=0
elif [[ ! -f .env.signing && -z ${IDENTITY:-} ]]; then
  die "There is no .env.signing in $ROOT. Copy the one of 2.x here, or use --skip-sign for a build that only runs on this Mac."
fi
[[ $SKIP_NOTARIZE == false ]] || export NOTARIZE=0

MIN_FREE_GB=5
[[ -n $APP_ZIP || $DMG_ONLY == true || $SKIP_BUILD == true ]] || MIN_FREE_GB=30
free_gb=$(($(df -k "$ROOT" | awk 'NR == 2 { print $4 }') / 1048576))
((free_gb >= MIN_FREE_GB)) || die "Need at least $MIN_FREE_GB GB of free disk space (found $free_gb GB)."

VERSION=$(bun -p 'require("./port/product.json").knoxcoderVersion')$([[ ${PRERELEASE:-} != 1 ]] || echo -insider)
NAME=KnoxCoder-$VERSION-darwin-arm64
OUTPUT=$ROOT/native/target
IMAGE=$OUTPUT/KnoxCoder-darwin-arm64.dmg
if [[ $DMG_ONLY == true ]]; then
  # package-app writes a zip of this name again: it gets a copy.
  [[ -f $OUTPUT/$NAME.zip ]] || die "There is no packaged app at $OUTPUT/$NAME.zip"
  APP_ZIP=$WORK/$NAME.zip
  cp "$OUTPUT/$NAME.zip" "$APP_ZIP"
fi

if [[ -z $APP_ZIP ]]; then
  need_setup
  # A pull can bring other sources of the extension host or other built-in extensions.
  port/tools/macos/setup.sh
  if [[ $SKIP_BUILD == false ]]; then
    # The full LTO link of the app takes 30 GB, the thin one 11 GB. With less memory the Mac swaps for hours.
    if [[ -z ${CARGO_PROFILE_RELEASE_LTO:-} && $(sysctl -n hw.memsize) -lt 38654705664 ]]; then
      export CARGO_PROFILE_RELEASE_LTO=thin
      echo "This Mac has less than 36 GB of memory: thin LTO, which makes the app about 9 % larger."
    fi
    step "Compile the release build (30 minutes or more the first time)"
    run_cargo build --release -p app --locked
  fi
  [[ -x $OUTPUT/release/knoxcoder ]] || die "There is no $OUTPUT/release/knoxcoder. Run it without --skip-build."
fi

step "Package and sign"
status=0
REF=$VSCODE_SRC DMG=1 APP_ZIP=$APP_ZIP port/tools/macos/package-app || status=$?
# 3: signed well, but Gatekeeper is switched off on this Mac and could not judge it.
[[ $status == 0 || $status == 3 ]] || exit "$status"

step "Check the disk image"
hdiutil verify -quiet "$IMAGE"
volume=$(mktemp -d)
trap 'hdiutil detach -quiet "$volume" 2>/dev/null || true; rmdir "$volume" 2>/dev/null || true' EXIT
hdiutil attach -quiet -readonly -nobrowse -mountpoint "$volume" "$IMAGE"
codesign --verify --deep --strict "$volume/KnoxCoder.app"
if xcrun stapler validate -q "$IMAGE" 2>/dev/null; then
  xcrun stapler validate -q "$volume/KnoxCoder.app"
  notarized=yes
else
  notarized=no
fi
if [[ ${IDENTITY:-} != - && ${PRERELEASE:-} != 1 ]]; then
  step "Check the update of an installed 2.x"
  port/tools/macos/check-upgrade.sh "$OUTPUT/$NAME-from-2.x.zip"
fi

# What the release lists has to be what was just made.
(cd "$OUTPUT" && shasum -a 256 -c SHA256SUMS >/dev/null) || die "$OUTPUT/SHA256SUMS does not fit the packages beside it."

cat <<EOF

=== Build complete ===
  App:        $OUTPUT/KnoxCoder.app
  DMG:        $IMAGE
  ZIP:        $OUTPUT/$NAME.zip (and $NAME-from-2.x.zip)
  Sums:       $OUTPUT/SHA256SUMS
  Notarized:  $notarized

Test it:      port/tools/macos/test.sh app
Install it:   ditto "$OUTPUT/KnoxCoder.app" /Applications/KnoxCoder.app
Add it to the draft release on GitHub:
              port/tools/release/draft-release.ts .build/release-$VERSION "$OUTPUT"
Or upload these files of $OUTPUT to the draft by hand:
              KnoxCoder-darwin-arm64.dmg
              $NAME.zip, $NAME-from-2.x.zip
              latest-macos-arm64.json, latest-darwin-arm64.json
              Leave the draft's SHA256SUMS: when you publish, GitHub adds the sums of these files to it.
EOF
