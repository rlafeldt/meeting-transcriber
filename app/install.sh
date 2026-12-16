#!/bin/sh
set -eu
cd "$(dirname "$0")"
npx --yes @tauri-apps/cli@2 build
cargo build --release -p transcriber --bin transcriber-mcp --bin transcriber-cli
bundle=../target/release/bundle/macos/Transcriber.app
cp ../target/release/transcriber-mcp "$bundle/Contents/MacOS/"
./sign.sh "$bundle"
calls_in_progress=$(../target/release/transcriber-cli --calls-in-progress)
if [ "$calls_in_progress" != 0 ]; then
  echo "A call is being recorded, so the app was not replaced. Run this again after the call." >&2
  exit 1
fi
osascript -e 'tell application id "local.transcriber" to quit' 2>/dev/null || true
sleep 1
rm -rf /Applications/Transcriber.app
cp -R "$bundle" /Applications/Transcriber.app
echo "Installed /Applications/Transcriber.app"
