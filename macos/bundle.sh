#!/bin/zsh
# Builds Rabit.app for Apple Silicon (arm64) into target/release/Rabit.app.
# Usage: macos/bundle.sh [--install]   (--install copies the app to /Applications)
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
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

APP=target/release/Rabit.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/rabit"
sed "s/__VERSION__/$VERSION/g" macos/Info.plist > "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"
# The Mac user guide lives in macos/ (the root USER_GUIDE.html is the Windows one).
sed 's#src="../screenshots/#src="screenshots/#g' macos/USER_GUIDE.html > "$APP/Contents/Resources/USER_GUIDE.html"
[[ -d screenshots ]] && cp -R screenshots "$APP/Contents/Resources/"

# App icon from assets/logo.png
ICONSET=$(mktemp -d)/Rabit.iconset
mkdir -p "$ICONSET"
for size in 16 32 128 256 512; do
  sips -z $size $size assets/logo.png --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
  sips -z $((size*2)) $((size*2)) assets/logo.png --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/Rabit.icns"

# Ad-hoc signature (required to run on Apple Silicon); replace "-" with a
# Developer ID identity to distribute.
codesign --force --deep --sign - "$APP"

echo "Built $APP ($(lipo -archs "$APP/Contents/MacOS/rabit"))"
if [[ "${1:-}" == "--install" ]]; then
  rm -rf /Applications/Rabit.app
  cp -R "$APP" /Applications/
  echo "Installed to /Applications/Rabit.app"
fi
