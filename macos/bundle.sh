#!/bin/zsh
# Builds Downstroke.app for Apple Silicon (arm64) into target/release/Downstroke.app.
# Usage: macos/bundle.sh [--install]   (--install copies the app to /Applications)
set -euo pipefail
cd "$(dirname "$0")/.."

# Downstroke has its own version; the one in Cargo.toml is the Rabit release it is based on.
VERSION=$(<macos/VERSION)
TARGET=aarch64-apple-darwin
# Smaller, faster Mac release binary without changing Cargo.toml's shared release profile.
export CARGO_PROFILE_RELEASE_LTO=thin CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 CARGO_PROFILE_RELEASE_STRIP=true
if [[ "$(uname -m)" == "arm64" ]]; then
  cargo build --release
  BIN=target/release/rabit
else
  cargo build --release --target "$TARGET"
  BIN=target/$TARGET/release/rabit
fi

APP=target/release/Downstroke.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/downstroke"
sed "s/__VERSION__/$VERSION/g" macos/Info.plist > "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"
# The user guide lives in macos/ (the root USER_GUIDE.html is Rabit's original).
cp macos/USER_GUIDE.html "$APP/Contents/Resources/"
cp -R macos/screenshots "$APP/Contents/Resources/"

# Light/dark app icon, compiled by macos/icon/build-icon.sh
cp macos/icon/compiled/Assets.car macos/icon/compiled/AppIcon.icns "$APP/Contents/Resources/"
cp LICENSE "$APP/Contents/Resources/"

# Finder metadata (screenshots carry some) makes codesign fail.
xattr -cr "$APP"

# Ad-hoc signature by default (required to run on Apple Silicon). macos/release.sh
# sets SIGN_IDENTITY to a Developer ID certificate. Both use the hardened runtime,
# which notarization requires, so local builds behave like released ones.
SIGN_IDENTITY="${SIGN_IDENTITY:--}"
if [[ "$SIGN_IDENTITY" == "-" ]]; then
  codesign --force --options runtime --sign - "$APP"
else
  codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" "$APP"
fi

echo "Built $APP ($(lipo -archs "$APP/Contents/MacOS/downstroke"))"
if [[ "${1:-}" == "--install" ]]; then
  rm -rf /Applications/Downstroke.app
  cp -R "$APP" /Applications/
  echo "Installed to /Applications/Downstroke.app"
fi
