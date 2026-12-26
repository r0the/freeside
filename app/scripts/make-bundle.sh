#!/bin/sh
# Assemble a local, unsigned Freeside.app from a release SwiftPM build.
# Requires Xcode (SwiftUI macro plugins are not in CommandLineTools).
# Signing/notarization is a later phase (see app/README.md).
set -eu
cd "$(dirname "$0")/.."

VERSION="${1:-0.1.0}"
APP_DIR="build/Freeside.app"

swift build -c release --product Freeside

rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
cp ".build/release/Freeside" "$APP_DIR/Contents/MacOS/Freeside"
sed -e "s/\$(MARKETING_VERSION)/$VERSION/" \
    -e "s/\$(CURRENT_PROJECT_VERSION)/$VERSION/" \
    -e "s/\$(DEVELOPMENT_LANGUAGE)/en/" \
    Resources/Info.plist > "$APP_DIR/Contents/Info.plist"
plutil -lint "$APP_DIR/Contents/Info.plist"
echo "Built $APP_DIR (version $VERSION, unsigned)"
