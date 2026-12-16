# Transcriber

A macOS app that records calls, shows the text of each side live, and keeps the audio and the transcript on your Mac.
Speech recognition runs locally (Whisper large-v3 on the GPU). Written in Rust, with a small web view for the window.

- A global shortcut opens the window and starts recording.
- The microphone and the Mac's sound output are recorded as separate tracks, so you and the other side are never mixed
  up. Use headphones: on speakers, the microphone also hears the other side.
- The language is chosen per sentence among the ones you list (Portuguese and English by default).
- Claude desktop can read the call in progress and search past calls through the bundled MCP server.

Everything is saved under `~/meetings`: transcripts at the top, audio in `recordings/`, the call in progress in `live/`.

## Install

Needs macOS 14.6+ on Apple silicon, Rust, Node and CMake.

```bash
mkdir -p ~/Library/Application\ Support/Transcriber/models
cd ~/Library/Application\ Support/Transcriber/models
curl -LO https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3.bin
curl -LO https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin
cd - && ./app/install.sh
```

The first start after each install takes up to a minute to load the speech model. Recording works meanwhile and the
text catches up.

Optional settings in `~/.config/transcriber/config.toml`:

```toml
my_name = "Ana"
other_name = "Other side"
languages = ["pt", "en"]
shortcut = "Ctrl+Alt+R"
meetings_dir = "~/meetings"
```

## Claude desktop

Add to `~/Library/Application Support/Claude/claude_desktop_config.json` and restart Claude:

```json
{ "mcpServers": { "transcriber": { "command": "/Applications/Transcriber.app/Contents/MacOS/transcriber-mcp" } } }
```

Then ask about "my current call". The text Claude reads is sent to Anthropic like any other message.

## Code

- `transcriber/`: capture, speech detection, Whisper, storage, MCP server
- `app/`: the window
- `src/`: `meeting-router`, below

`cargo run --release -p transcriber --bin transcriber-cli -- --replay mic.wav system.wav` runs recorded files through
the live pipeline.

## meeting-router

Files meeting transcripts into the right notes vault.

A local transcriber such as [Meeting Transcriber](https://github.com/pasrom/meeting-transcriber) or
[Minutes](https://github.com/silverstein/minutes) records, transcribes and labels speakers, and writes each
conversation as a text file in its output folder. `meeting-router` reads those files, decides which vault each one
belongs to from its content, and copies it there. Transcripts it cannot place stay where they are.

### How it decides

Each vault in the rules file has a list of keywords. A transcript's score for a vault is the number of keyword
occurrences, with each keyword counted at most 5 times. Matching ignores case and accents and only matches whole
words, so `ion` does not match `nation`.

A transcript is filed when the best vault scores at least `min_score` and at least `min_margin` times the
runner-up. Otherwise it is left in place.

A vault entry without `dest` still competes in the scoring but files nothing. Use it for a kind of conversation
that shares vocabulary with a real vault and should stay out of it.

A file already present in the vault is never overwritten.

### Setup

```bash
cargo install --path .
mkdir -p ~/.config/meeting-router
cp rules.example.toml ~/.config/meeting-router/rules.toml
```

Edit `~/.config/meeting-router/rules.toml` with your vaults and keywords. Keep it outside the repository: it holds
the names of your projects and the people you talk to.

### Use

```bash
meeting-router --dry-run --scan ~/meetings      # show where everything would go
meeting-router --scan ~/meetings                # file everything that can be placed
meeting-router ~/meetings/2026-01-01-call.md    # one transcript
```

`--scan` can be given several times. It reads `*.md` and `*.txt` in each folder and in its `memos` subfolder,
skips files changed in the last 60 seconds, and ignores folders that do not exist.
Copies and errors are appended to `~/Library/Logs/meeting-router.log`.

### Run automatically (macOS)

Copy `launchd/local.meeting-router.plist.example` to `~/Library/LaunchAgents/local.meeting-router.plist`, replace
`/Users/you` with your home folder, then:

```bash
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/local.meeting-router.plist
```

The agent scans when one of the folders changes and every 2 minutes.

### Test

```bash
cargo test
```
