# Transcriber

A macOS app that records calls, shows the text of each side live, and keeps the audio and the transcript on your Mac.
Speech recognition runs locally (Whisper large-v3 on the GPU). Written in Rust, with a small web view for the window.

- A global shortcut opens the window and starts recording.
- The microphone and the Mac's sound output are recorded as separate tracks, so you and the other side are never mixed
  up. On speakers the microphone also hears the other side: once the app notices this, it leaves the call's sound out of
  your text, after a few seconds of the other person talking. What you say over them is then mostly lost, short replies
  above all; use headphones to keep it. The recording keeps everything.
- People on the other side are told apart by voice. Click a name in the transcript to change it; the name applies to
  everything that person said and is recognised on later calls. Your own voice is learned from your calls.
- The language is followed through the call among the ones you list (Portuguese and English by default). Once a sentence
  of 1.5 seconds or more has set it, shorter replies are written in that language, unless that side of the call last
  spoke another one, and a switch is noticed at the next sentence that long. List your usual language first.
- A sound shorter than 1.5 seconds that the model could only guess at is left out of the transcript. The audio keeps it.
- So is a reply that short, in the call's language, whose first word hardly ever follows what was just said: a
  "Tchau." made up from noise. The audio keeps it.
- "Copy transcript" puts the whole call on the clipboard, during the call or after it, ready to paste into an AI chat.
- Claude desktop can read the call in progress and search past calls through the bundled MCP server.

Everything is saved under `~/meetings`: transcripts at the top, audio in `recordings/`, the call in progress in `live/`.

## Install

Needs macOS 14.6+ on Apple silicon, Rust, Node and CMake.

```bash
mkdir -p ~/Library/Application\ Support/Transcriber/models
cd ~/Library/Application\ Support/Transcriber/models
curl -LO https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3.bin
curl -LO https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin
curl -LO https://github.com/thewh1teagle/pyannote-rs/releases/download/v0.1.0/segmentation-3.0.onnx
curl -LO https://github.com/thewh1teagle/pyannote-rs/releases/download/v0.1.0/wespeaker_en_voxceleb_CAM++.onnx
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

## Speakers

Speech is cut where the speaker changes, each piece gets a voice print, and pieces that sound alike are grouped. The
grouping is redone after every sentence, so an early mistake can correct itself while the call goes on.

Measured on public recordings with known speakers, 97.5% of single-speaker time goes to the right person in six
four-person meetings (AMI) and 95.7% in 43 debate and interview clips (VoxConverse). Very short replies and people
talking at once are the usual mistakes.

Voice prints of the people you name, and your own, are kept in
`~/Library/Application Support/Transcriber/voices.json` on this Mac. Delete the file to forget them.

During a Zoom meeting the names of the participants are offered when you name a speaker. In a meeting with exactly
one other person, that person is shown under their Zoom name without asking; a name you type or a voice you saved
earlier wins. Zoom shows how many people are in the meeting only while its meeting controls or its participants list
are on screen, so turn on "Always show meeting controls" in Zoom for this to work on every call. People choose their own Zoom name, so it labels that call only: a voice is remembered only under
a name you typed. This needs Transcriber allowed under System Settings > Privacy & Security > Accessibility (macOS
asks the first time). It was tested with Zoom in English. Without the permission nothing else changes.

Google Meet in Safari or Chrome is read the same way, but only while Meet's People panel is open: that list is where
Meet says which participant is you and how many people are in the call. Opening the panel once during a call is
enough. The call has to be the tab in front in its window. In Chrome, while a window titled like a Meet call is open
during a recording, Transcriber asks Chrome to describe its pages the way it does for a screen reader, and turns that
off again when that window closes or the recording stops. It was tested in English with two people in the call.

Microsoft Teams (the desktop app) works like Meet: names are read while the Participants pane is open, people waiting
in the lobby are left out, and Teams is asked to describe its windows the way Chrome is while it has a second window
open (a call opens in its own). Which participant is you comes from your own video tile, which Teams labels in English
only. It was tested with a call in its own window, two people in it and a third waiting in the lobby.

## Claude desktop

Add to `~/Library/Application Support/Claude/claude_desktop_config.json` and restart Claude:

```json
{ "mcpServers": { "transcriber": { "command": "/Applications/Transcriber.app/Contents/MacOS/transcriber-mcp" } } }
```

Then ask about "my current call". The text Claude reads is sent to Anthropic like any other message.

## Code

- `transcriber/`: capture, speech detection, Whisper, speakers, storage, MCP server
- `app/`: the window
- `src/`: `meeting-router`, below

`cargo run --release -p transcriber --bin transcriber-cli -- --replay mic.wav system.wav` runs recorded files through
the live pipeline. `transcriber-cli --meeting-names` prints what is read from a running meeting, and
`transcriber-cli --windows <bundle id> [depth]` prints the window outline the names are read from, for when a
meeting app changes its layout.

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

A file already present in the vault is never overwritten. For that reason a Transcriber call whose speakers still need
names waits: it is filed a minute after the last one is named, or an hour after the call.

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
