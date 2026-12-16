# meeting-router

Files meeting transcripts into the right notes vault.

A local transcriber such as [Meeting Transcriber](https://github.com/pasrom/meeting-transcriber) or
[Minutes](https://github.com/silverstein/minutes) records, transcribes and labels speakers, and writes each
conversation as a text file in its output folder. `meeting-router` reads those files, decides which vault each one
belongs to from its content, and copies it there. Transcripts it cannot place stay where they are.

## How it decides

Each vault in the rules file has a list of keywords. A transcript's score for a vault is the number of keyword
occurrences, with each keyword counted at most 5 times. Matching ignores case and accents and only matches whole
words, so `ion` does not match `nation`.

A transcript is filed when the best vault scores at least `min_score` and at least `min_margin` times the
runner-up. Otherwise it is left in place.

A vault entry without `dest` still competes in the scoring but files nothing. Use it for a kind of conversation
that shares vocabulary with a real vault and should stay out of it.

A file already present in the vault is never overwritten.

## Setup

```bash
cargo install --path .
mkdir -p ~/.config/meeting-router
cp rules.example.toml ~/.config/meeting-router/rules.toml
```

Edit `~/.config/meeting-router/rules.toml` with your vaults and keywords. Keep it outside the repository: it holds
the names of your projects and the people you talk to.

## Use

```bash
meeting-router --dry-run --scan ~/meetings      # show where everything would go
meeting-router --scan ~/meetings                # file everything that can be placed
meeting-router ~/meetings/2026-01-01-call.md    # one transcript
```

`--scan` can be given several times. It reads `*.md` and `*.txt` in each folder and in its `memos` subfolder,
skips files changed in the last 60 seconds, and ignores folders that do not exist.
Copies and errors are appended to `~/Library/Logs/meeting-router.log`.

## Run automatically (macOS)

Copy `launchd/local.meeting-router.plist.example` to `~/Library/LaunchAgents/local.meeting-router.plist`, replace
`/Users/you` with your home folder, then:

```bash
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/local.meeting-router.plist
```

The agent scans when one of the folders changes and every 2 minutes.

## Test

```bash
cargo test
```
