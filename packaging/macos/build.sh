#!/bin/sh
# Build Glasses.app and Glasses-<version>.dmg.
#   GLASSES_SIGN_ID   codesign identity: "Developer ID Application: ..." or "Glasses Local Signing" (default: ad-hoc "-")
#   NOTARY_PROFILE    notarytool keychain profile: submit and staple the dmg (needs a Developer ID identity)
#   OUT               output directory (default: dist/macos)
set -eu
cd "$(dirname "$0")/../.."
ROOT=$(pwd)
OUT=${OUT:-dist/macos}
ID=${GLASSES_SIGN_ID:--}
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
BUILD=$(git rev-parse --short HEAD 2>/dev/null || echo dev)
APP="$OUT/Glasses.app"

cargo build --release -p glasses-compositor -p glassesd -p glassesctl -p glasses-sim
rm -rf "$APP" "$OUT/staging"; mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/bin" "$OUT"
cp target/release/glasses-compositor "$APP/Contents/MacOS/Glasses"
for b in glassesd glassesd-guard glassesctl glasses-sim; do cp "target/release/$b" "$APP/Contents/Resources/bin/$b"; done
cp -R packaging/macos/agent "$APP/Contents/Resources/agent"
cp glassesd.example.toml "$APP/Contents/Resources/"
sed -e "s/@VERSION@/$VERSION/" -e "s/@BUILD@/$BUILD/" packaging/macos/Info.plist.in > "$APP/Contents/Info.plist"

# icon
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
python3 packaging/macos/make-icon.py "$T/icon.png"
mkdir "$T/Glasses.iconset"
for s in 16 32 64 128 256 512; do
  sips -z $s $s "$T/icon.png" --out "$T/Glasses.iconset/icon_${s}x${s}.png" >/dev/null
  sips -z $((s*2)) $((s*2)) "$T/icon.png" --out "$T/Glasses.iconset/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$T/Glasses.iconset" -o "$APP/Contents/Resources/Glasses.icns"

# sign inside out (helpers first), with the hardened runtime
SIGN="codesign --force --timestamp=none --options runtime --entitlements packaging/macos/entitlements.plist -s $ID"
[ "$ID" = "-" ] || SIGN="codesign --force --timestamp --options runtime --entitlements packaging/macos/entitlements.plist -s \"$ID\""
for b in "$APP"/Contents/Resources/bin/*; do eval "$SIGN \"$b\""; done
eval "$SIGN \"$APP\""
codesign --verify --strict --verbose=2 "$APP"
echo "signed with: $(codesign -dv "$APP" 2>&1 | sed -n 's/^Authority=//p;s/^Signature=//p' | head -2 | tr '\n' ' ')"

# dmg
mkdir -p "$OUT/staging"; cp -R "$APP" "$OUT/staging/"; ln -s /Applications "$OUT/staging/Applications"
DMG="$OUT/Glasses-$VERSION.dmg"
rm -f "$DMG"; hdiutil create -quiet -volname "Glasses" -srcfolder "$OUT/staging" -ov -format UDZO "$DMG"
rm -rf "$OUT/staging"
if [ -n "${NOTARY_PROFILE:-}" ]; then
  xcrun notarytool submit "$DMG" --keychain-profile "$NOTARY_PROFILE" --wait
  xcrun stapler staple "$DMG"
fi
echo "built $APP and $DMG"
