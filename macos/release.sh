#!/bin/zsh
# Builds, signs, notarizes and zips Downstroke for distribution.
# Output: target/release/Downstroke-<version>-arm64.zip
#
# One-time setup:
#   1. Create a "Developer ID Application" certificate
#      (Xcode > Settings > Accounts > Manage Certificates).
#   2. Save notarization credentials in the keychain:
#      xcrun notarytool store-credentials downstroke-notary
#
# Optional environment: SIGN_IDENTITY (certificate name or hash), NOTARY_PROFILE.
set -euo pipefail
cd "$(dirname "$0")/.."

NOTARY_PROFILE="${NOTARY_PROFILE:-downstroke-notary}"
if [[ -z "${SIGN_IDENTITY:-}" ]]; then
  ids=(${(f)"$(security find-identity -v -p codesigning | awk '/"Developer ID Application:/ {print $2}')"})
  if (( ${#ids} != 1 )); then
    echo "Expected one Developer ID Application certificate, found ${#ids}. Create one, or set SIGN_IDENTITY." >&2
    exit 1
  fi
  SIGN_IDENTITY=$ids[1]
fi
export SIGN_IDENTITY
if ! xcrun notarytool history --keychain-profile "$NOTARY_PROFILE" >/dev/null; then
  echo "Can't use notarization credentials. Run: xcrun notarytool store-credentials $NOTARY_PROFILE" >&2
  exit 1
fi

macos/bundle.sh
APP=target/release/Downstroke.app
ZIP="target/release/Downstroke-$(<macos/VERSION)-arm64.zip"
codesign --verify --strict --verbose=2 "$APP"

rm -f "$ZIP"
ditto -c -k --keepParent "$APP" "$ZIP"
RESULT=$(xcrun notarytool submit "$ZIP" --keychain-profile "$NOTARY_PROFILE" --wait --timeout 30m --output-format json) || true
echo "$RESULT"
if [[ "$(plutil -extract status raw -o - - <<< "$RESULT" 2>/dev/null)" != "Accepted" ]]; then
  rm -f "$ZIP"
  echo "Notarization was not accepted. For details: xcrun notarytool log <id> --keychain-profile $NOTARY_PROFILE" >&2
  exit 1
fi

# Attach the ticket so the app opens offline, then zip the stapled app.
xcrun stapler staple "$APP"
xcrun stapler validate "$APP"
spctl --assess --type execute --verbose=2 "$APP"
rm -f "$ZIP"
ditto -c -k --keepParent "$APP" "$ZIP"
echo "Ready: $ZIP"
