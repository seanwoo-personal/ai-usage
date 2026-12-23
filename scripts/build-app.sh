#!/usr/bin/env bash
# Builds a universal (Apple Silicon + Intel) "AI Usage.app" and a distributable DMG in ./dist
#
# Optional environment variables:
#   VERSION          app version (default 1.0.0)
#   SIGN_IDENTITY    "Developer ID Application: Name (TEAMID)" — omit for ad-hoc signing
#   LOCAL_SIGNING    folder with the fixed local certificate (default ~/.config/ai_usage_signing); ad-hoc if absent
#   NOTARY_PROFILE   keychain profile created with `xcrun notarytool store-credentials` — enables notarization
set -euo pipefail
cd "$(dirname "$0")/.."

APP="AI Usage"          # display / bundle name
EXE=AIUsage             # executable (Rust product)
AUTHOR="Sean"
VERSION="${VERSION:-2.0.0}"
# The bundle ID is the app's identity: settings, the Keychain/WebKit data and the login item all hang
# off it. It is fixed on purpose — an earlier build shipped as com.usagebar.app and left a second
# identity (orphaned preferences, caches and a login item) behind.
APP_BUNDLE_ID="com.sean.aiusage"
if [[ -n "${BUNDLE_ID:-}" && "${BUNDLE_ID}" != "$APP_BUNDLE_ID" ]]; then
  echo "✗ BUNDLE_ID=$BUNDLE_ID 는 쓸 수 없어요. 번들 ID는 $APP_BUNDLE_ID 로 고정돼 있어요." >&2
  echo "  (다른 ID로 빌드하면 설정·로그인 정보·로그인 항목이 따로 생겨 고아 파일이 남아요.)" >&2
  exit 1
fi
BUNDLE_ID="$APP_BUNDLE_ID"
LOCAL_SIGNING="${LOCAL_SIGNING:-$HOME/.config/ai_usage_signing}"
DIST=dist
APPDIR="$DIST/$APP.app"
SLUG="AI-Usage"

export MACOSX_DEPLOYMENT_TARGET=13.0 AIUSAGE_BUILD_VERSION="$VERSION"
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || exit 2
if [[ "${LOCAL_PREVIEW:-0}" == 1 ]]; then
  DIST=target/preview
  APPDIR="$DIST/$APP.app"
  cargo build --release --locked
  mkdir -p "$APPDIR/Contents/MacOS" "$APPDIR/Contents/Resources"
  cp target/release/AIUsage "$APPDIR/Contents/MacOS/$EXE"
else
  for arch in aarch64 x86_64; do
    cargo build --release --locked --target "$arch-apple-darwin"
  done
  mkdir -p "$APPDIR/Contents/MacOS" "$APPDIR/Contents/Resources"
  lipo -create -output "$APPDIR/Contents/MacOS/$EXE" \
    "target/aarch64-apple-darwin/release/$EXE" "target/x86_64-apple-darwin/release/$EXE"
fi

echo "▸ Icon…"
ICONSET="$(mktemp -d)/AppIcon.iconset"; mkdir -p "$ICONSET"
cp docs/images/icon.png "$ICONSET/icon_512x512@2x.png"
for s in 16 32 128 256 512; do
  sips -z $s $s "$ICONSET/icon_512x512@2x.png" --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
  sips -z $((s*2)) $((s*2)) "$ICONSET/icon_512x512@2x.png" --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APPDIR/Contents/Resources/AppIcon.icns"

cat > "$APPDIR/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>$APP</string>
  <key>CFBundleDisplayName</key><string>$APP</string>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
  <key>CFBundleExecutable</key><string>$EXE</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>CFBundleURLTypes</key><array><dict><key>CFBundleURLName</key><string>com.goqual.quicktranslate</string><key>CFBundleURLSchemes</key><array><string>quicktranslate</string></array></dict></array>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSHumanReadableCopyright</key><string>© $(date +%Y) $AUTHOR</string>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleLocalizations</key><array><string>en</string><string>ko</string></array>
</dict></plist>
PLIST

# The in-app updater runs the same installer (same checks, same rollback) from inside the bundle.
cp scripts/install.sh "$APPDIR/Contents/Resources/install.sh"

echo "▸ Signing…"
if [[ -n "${SIGN_IDENTITY:-}" ]]; then
  codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" "$APPDIR"
elif [[ -f "$LOCAL_SIGNING/cert.pem" ]]; then
  # A fixed self-signed certificate keeps the app's identity across builds, so macOS keeps
  # its privacy permissions after an update. It proves nothing about the developer.
  KEYCHAIN="$LOCAL_SIGNING/ai_usage_signing.keychain-db"
  security unlock-keychain -p "$(cat "$LOCAL_SIGNING/keychain_password")" "$KEYCHAIN"
  LEAF="$(openssl x509 -in "$LOCAL_SIGNING/cert.pem" -noout -fingerprint -sha1 | sed 's/.*=//;s/://g')"
  codesign --force --options runtime --keychain "$KEYCHAIN" --sign "$LEAF" "$APPDIR"
  echo "  (고정 자체 서명: 빌드마다 앱 신원이 같아요. 개발자 신원은 증명되지 않아요.)"
else
  codesign --force --options runtime --sign - "$APPDIR"   # hardened runtime even without a certificate
  echo "  (임시 서명 + 강화된 런타임: 파일 무결성만 확인되고 개발자 신원은 증명되지 않아요. SIGN_IDENTITY 로 Developer ID 서명 가능)"
fi
codesign --verify --strict "$APPDIR"
if [[ "${LOCAL_PREVIEW:-0}" == 1 ]]; then exit 0; fi

# With a Developer ID: notarize the app itself and staple the ticket to it first, so the copy
# inside the ZIP (which the installer uses) carries the ticket too. Not exercised yet (no account).
if [[ -n "${SIGN_IDENTITY:-}" && -n "${NOTARY_PROFILE:-}" ]]; then
  echo "▸ Notarizing app…"
  NZIP="$(mktemp -d)/app-for-notary.zip"
  ditto -c -k --keepParent "$APPDIR" "$NZIP"
  xcrun notarytool submit "$NZIP" --keychain-profile "$NOTARY_PROFILE" --wait
  xcrun stapler staple "$APPDIR"
fi

echo "▸ ZIP…"
(cd "$DIST" && ditto -c -k --keepParent "$APP.app" "$SLUG-$VERSION.zip")
cp "$DIST/$SLUG-$VERSION.zip" "$DIST/$SLUG.zip"   # stable name the installer downloads from a pinned release
(cd "$DIST" && shasum -a 256 "$SLUG.zip" > "$SLUG.zip.sha256")

echo "▸ DMG…"
STAGE="$(mktemp -d)"; cp -R "$APPDIR" "$STAGE/"; ln -s /Applications "$STAGE/Applications"
cp Resources/*.txt "$STAGE/" 2>/dev/null || true   # first-launch guide
DMG="$DIST/$SLUG-$VERSION.dmg"
hdiutil create -volname "$APP" -srcfolder "$STAGE" -ov -format UDZO "$DMG" >/dev/null
[[ -n "${SIGN_IDENTITY:-}" ]] && codesign --force --sign "$SIGN_IDENTITY" "$DMG"
if [[ -n "${SIGN_IDENTITY:-}" && -n "${NOTARY_PROFILE:-}" ]]; then
  echo "▸ Notarizing DMG…"
  xcrun notarytool submit "$DMG" --keychain-profile "$NOTARY_PROFILE" --wait
  xcrun stapler staple "$DMG"
fi

echo "✓ $APPDIR"
echo "✓ $DMG"
echo "✓ $DIST/$SLUG-$VERSION.zip"
echo "✓ $DIST/$SLUG.zip + $SLUG.zip.sha256"
