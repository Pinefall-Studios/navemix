#!/bin/bash
# Build a local test image without Finder automation or a signing account.
set -euo pipefail
cd "$(dirname "$0")/../.."
target="${CARGO_TARGET_DIR:-desktop/src-tauri/target}"
app="$target/universal-apple-darwin/release/bundle/macos/NaveMix.app"
version=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Contents/Info.plist")
archs=$(lipo -archs "$app/Contents/MacOS/navemix-desktop")
[[ " $archs " == *" arm64 "* && " $archs " == *" x86_64 "* ]] || { echo "Unexpected architectures: $archs" >&2; exit 1; }

staging=$(mktemp -d)
trap 'rm -rf "$staging"' EXIT
ditto "$app" "$staging/NaveMix.app"
if [[ -z "${APPLE_SIGNING_IDENTITY:-}" ]]; then
  codesign --force --sign - --timestamp=none "$staging/NaveMix.app"
fi
codesign --verify --deep --strict "$staging/NaveMix.app"
ln -s /Applications "$staging/Applications"
mkdir -p desktop/artifacts
image="desktop/artifacts/NaveMix_${version}_universal.dmg"
hdiutil create -volname NaveMix -srcfolder "$staging" -format UDZO -ov "$image"
hdiutil verify "$image"
