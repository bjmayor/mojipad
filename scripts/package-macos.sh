#!/usr/bin/env bash
# Build the macOS universal app (Apple silicon + Intel): $DIST/Mojipad.app and
# $DIST/Mojipad-<version>-macos-universal.dmg. Used locally and by CI.
# Needs: rustup target add aarch64-apple-darwin x86_64-apple-darwin
#
# Signing: uses a "Developer ID Application" identity from the keychain
#   (or SIGN_IDENTITY); without one the app is only ad-hoc signed.
# Notarization: set NOTARY_KEY (path to an App Store Connect API .p8),
#   NOTARY_KEY_ID and NOTARY_ISSUER; NOTARIZE=0 skips it.
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
APP_NAME="Mojipad"
DIST="${DIST:-dist}"          # emptied first
APP="$DIST/$APP_NAME.app"

for target in aarch64-apple-darwin x86_64-apple-darwin; do
  cargo build --release --target "$target"
done

rm -rf "$DIST"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
lipo -create -output "$APP/Contents/MacOS/mojipad" \
  target/aarch64-apple-darwin/release/mojipad \
  target/x86_64-apple-darwin/release/mojipad

# CI runners have little disk left after two release builds: drop the
# intermediate files (the binaries are copied into the app already).
if [ -n "${CI:-}" ]; then
  for t in aarch64-apple-darwin x86_64-apple-darwin; do
    rm -rf "target/$t/release/deps" "target/$t/release/build" "target/$t/release/incremental"
  done
  df -h . | tail -1
fi

ICONSET="$(mktemp -d)/AppIcon.iconset"
mkdir -p "$ICONSET"
for s in 16 32 128 256 512; do
  sips -z "$s" "$s" assets/icon.png --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
  sips -z $((s * 2)) $((s * 2)) assets/icon.png --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/AppIcon.icns"

# Command-line launcher (the Homebrew cask links it as `mojipad`): opens the
# files in the running app and returns, instead of tying up the terminal.
cat > "$APP/Contents/Resources/mojipad" <<'SH'
#!/bin/sh
# Usage: mojipad [FILE...]   |   mojipad project ...
if [ "$1" = "project" ]; then
  # The command line runs here, without a window.
  # Homebrew links this script; find the app it's in.
  p="$0"
  while [ -h "$p" ]; do
    l="$(readlink "$p")"
    case "$l" in /*) p="$l" ;; *) p="$(dirname "$p")/$l" ;; esac
  done
  exec "$(cd "$(dirname "$p")" && pwd -P)/../MacOS/mojipad" "$@"
fi
exec open -b io.github.bjmayor.mojipad "$@"
SH
chmod +x "$APP/Contents/Resources/mojipad"

# Document types: shows up in Finder's "Open With" for any text file, and
# (rank Alternate) for files macOS doesn't know are text (.log, .conf …).
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$APP_NAME</string>
  <key>CFBundleDisplayName</key><string>$APP_NAME</string>
  <key>CFBundleIdentifier</key><string>io.github.bjmayor.mojipad</string>
  <key>CFBundleExecutable</key><string>mojipad</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleLocalizations</key><array><string>en</string><string>zh-Hans</string><string>zh-Hant</string></array>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSHumanReadableCopyright</key><string>MIT License</string>
  <key>CFBundleDocumentTypes</key>
  <array>
    <dict>
      <key>CFBundleTypeName</key><string>Text</string>
      <key>CFBundleTypeRole</key><string>Editor</string>
      <key>LSHandlerRank</key><string>Default</string>
      <key>LSItemContentTypes</key>
      <array>
        <string>public.plain-text</string>
        <string>public.text</string>
        <string>public.source-code</string>
        <string>public.script</string>
        <string>public.json</string>
        <string>public.xml</string>
        <string>public.comma-separated-values-text</string>
        <string>public.log</string>
      </array>
    </dict>
    <dict>
      <key>CFBundleTypeName</key><string>Any File</string>
      <key>CFBundleTypeRole</key><string>Editor</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>LSItemContentTypes</key><array><string>public.data</string></array>
    </dict>
    <dict>
      <key>CFBundleTypeName</key><string>Folder</string>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>LSItemContentTypes</key><array><string>public.folder</string></array>
    </dict>
  </array>
</dict>
</plist>
PLIST

# Run a command; kill it after $1 seconds (macOS has no timeout(1)).
with_timeout() {
  local secs=$1; shift
  "$@" &
  local pid=$!
  ( sleep "$secs" && kill "$pid" 2>/dev/null ) &
  local watcher=$!
  local rc=0
  wait "$pid" || rc=$?
  kill "$watcher" 2>/dev/null || true
  return "$rc"
}

DMG="$DIST/Mojipad-$VERSION-macos-universal.dmg"
IDENTITY="${SIGN_IDENTITY:-$(security find-identity -v -p codesigning | sed -n 's/.*"\(Developer ID Application: [^"]*\)".*/\1/p' | head -1)}"

if [ -n "$IDENTITY" ]; then
  echo "Signing: $IDENTITY"
  codesign --force --timestamp --options runtime --sign "$IDENTITY" "$APP"
  codesign --verify --strict --deep "$APP"
else
  echo "No Developer ID identity: ad-hoc signing only"
  codesign --force --deep --sign - "$APP"
fi

# DMG with an Applications shortcut: drag the app onto it.
STAGE="$(mktemp -d)"
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
# hdiutil's own size guess is sometimes too small ("No space left on
# device"): give it room, and retry (it also fails now and then when the
# disk is busy).
SIZE_MB=$(( $(du -sm "$STAGE" | cut -f1) * 2 + 40 ))
for attempt in 1 2 3; do
  if hdiutil create -volname "$APP_NAME" -srcfolder "$STAGE" -size "${SIZE_MB}m" -fs HFS+ -ov -format UDZO "$DMG" >/dev/null; then
    break
  fi
  [ "$attempt" = 3 ] && exit 1
  echo "hdiutil failed, retrying…"
  sleep 10
done
rm -rf "$STAGE"

if [ -n "$IDENTITY" ]; then
  codesign --force --timestamp --sign "$IDENTITY" "$DMG"
  if [ -n "${NOTARY_KEY:-}" ] && [ "${NOTARIZE:-1}" != 0 ]; then
    # Uploads occasionally hang (seen for 45 min on GitHub's macOS runners):
    # no S3 acceleration, give up after 20 minutes, up to 3 attempts.
    for attempt in 1 2 3; do
      echo "Notarizing (attempt $attempt, usually a few minutes)…"
      rc=0
      with_timeout 1200 xcrun notarytool submit "$DMG" --key "$NOTARY_KEY" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER" \
        --no-s3-acceleration --wait --timeout 15m > "$DIST/notary.log" 2>&1 || rc=$?
      cat "$DIST/notary.log"
      if grep -q "status: Accepted" "$DIST/notary.log"; then break; fi
      if grep -q "status: Invalid" "$DIST/notary.log"; then break; fi
      echo "(not accepted, exit code $rc)"
    done
    grep -q "status: Accepted" "$DIST/notary.log" || { echo "Notarization failed, see $DIST/notary.log"; exit 1; }
    xcrun stapler staple "$DMG"
    xcrun stapler staple "$APP"
    spctl --assess --type open --context context:primary-signature -v "$DMG"
    spctl --assess --type execute -v "$APP"
  else
    echo "(NOTARY_KEY not set: not notarized)"
  fi
fi
echo "Built $DMG"
