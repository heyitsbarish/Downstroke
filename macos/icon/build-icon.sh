#!/bin/zsh
# Rebuilds the compiled app icon from AppIcon.icon. Needs the full Xcode app.
# The results are committed, so building Downstroke itself doesn't need Xcode.
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p compiled
xcrun actool AppIcon.icon --compile compiled --platform macosx --target-device mac \
  --minimum-deployment-target 26.0 --app-icon AppIcon \
  --output-partial-info-plist "$(mktemp)" --errors --warnings --notices
# Dark version shown in Settings > About.
sips -s format png -z 512 512 about.svg --out about.png >/dev/null
ls -l compiled about.png
