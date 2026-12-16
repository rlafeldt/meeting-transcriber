#!/bin/sh
set -eu
cd "$(dirname "$0")"
npx --yes @tauri-apps/cli@2 build
cargo build --release -p transcriber --bin transcriber-mcp
bundle=../target/release/bundle/macos/Transcriber.app
cp ../target/release/transcriber-mcp "$bundle/Contents/MacOS/"
./sign.sh "$bundle"
osascript -e 'tell application id "local.transcriber" to quit' 2>/dev/null || true
sleep 1
rm -rf /Applications/Transcriber.app
cp -R "$bundle" /Applications/Transcriber.app
echo "Installed /Applications/Transcriber.app"
