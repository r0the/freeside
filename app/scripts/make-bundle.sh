#!/bin/sh
# Assemble a local, unsigned Freeside.app from a release SwiftPM build.
# Requires Xcode (SwiftUI macro plugins are not in CommandLineTools).
# Signing/notarization is a later phase (see app/README.md).
set -eu
cd "$(dirname "$0")/.."

VERSION="${1:-0.1.0}"
APP_DIR="build/Freeside.app"

swift build -c release --product Freeside
cargo build --release --manifest-path ../Cargo.toml

rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
cp ".build/release/Freeside" "$APP_DIR/Contents/MacOS/Freeside"
# Embedded server binary (installed by the app's first-run setup) and
# the config template it is seeded from.
cp ../target/release/freeside "$APP_DIR/Contents/Resources/freeside"
cp ../config.example.json "$APP_DIR/Contents/Resources/config.example.json"
# App icon (regenerate with scripts/make-icon.sh from ../app-icon.svg).
cp Resources/Freeside.icns "$APP_DIR/Contents/Resources/Freeside.icns"
sed -e "s/\$(MARKETING_VERSION)/$VERSION/" \
    -e "s/\$(CURRENT_PROJECT_VERSION)/$VERSION/" \
    -e "s/\$(DEVELOPMENT_LANGUAGE)/en/" \
    Resources/Info.plist > "$APP_DIR/Contents/Info.plist"
plutil -lint "$APP_DIR/Contents/Info.plist"
echo "Built $APP_DIR (version $VERSION, unsigned)"
