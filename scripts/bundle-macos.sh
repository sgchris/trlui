#!/usr/bin/env bash
# Build, assemble and ad-hoc sign Trlui.app (Spec §12.1).
set -euo pipefail

[[ "$(uname -s)" == "Darwin" ]] || { echo "bundle-macos.sh must run on macOS" >&2; exit 1; }
cargo bundle --help >/dev/null 2>&1 || {
  echo "cargo-bundle is missing. Run: cargo install cargo-bundle --version '^0.12' --locked" >&2; exit 1; }

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
export CARGO_TARGET_DIR="$ROOT/target"
export MACOSX_DEPLOYMENT_TARGET=13.0
APP="$CARGO_TARGET_DIR/release/bundle/osx/Trlui.app"
PLIST="$APP/Contents/Info.plist"

cargo build --release -p trlui-app -p trlui-cli
# cargo-bundle resolves icon paths from the working directory.
(cd crates/trlui-app && cargo bundle --release)

# cargo-bundle names the executable after the bin target; the spec wants "Trlui".
mv "$APP/Contents/MacOS/trlui-app" "$APP/Contents/MacOS/Trlui"
/usr/libexec/PlistBuddy -c "Set :CFBundleExecutable Trlui" "$PLIST"

mkdir -p "$APP/Contents/Resources/bin"
cp "$CARGO_TARGET_DIR/release/trlui" "$APP/Contents/Resources/bin/trlui"
chmod +x "$APP/Contents/Resources/bin/trlui"

expect() {
  local got; got="$(/usr/libexec/PlistBuddy -c "Print :$1" "$PLIST")"
  [[ "$got" == "$2" ]] || { echo "Info.plist $1 is '$got', expected '$2'" >&2; exit 1; }
}
expect CFBundleIdentifier dev.trlui.Trlui
expect LSMinimumSystemVersion 13.0

codesign --force --deep -s - "$APP"
codesign --verify --deep --strict "$APP"

echo "Built $APP"
echo "Install: rm -rf /Applications/Trlui.app && cp -R \"$APP\" /Applications/"
