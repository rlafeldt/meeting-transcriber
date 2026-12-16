#!/bin/sh
set -eu
cd "$(dirname "$0")"
npx --yes @tauri-apps/cli@2 build
cargo build --release -p transcriber --bin transcriber-mcp
osascript -e 'tell application id "local.transcriber" to quit' 2>/dev/null || true
sleep 1
rm -rf /Applications/Transcriber.app
cp -R ../target/release/bundle/macos/Transcriber.app /Applications/Transcriber.app
cp ../target/release/transcriber-mcp /Applications/Transcriber.app/Contents/MacOS/
codesign --force --deep -s "$(./signing-identity.sh)" --keychain "$HOME/Library/Application Support/Transcriber/signing/transcriber.keychain-db" /Applications/Transcriber.app
echo "Installed /Applications/Transcriber.app"
