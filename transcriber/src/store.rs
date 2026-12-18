use chrono::{DateTime, Local};
use std::fmt::Write;
use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::Track;

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Line {
    pub id: String,
    pub track: Track,
    pub start_s: f32,
    pub speaker: String,
    pub text: String,
    pub speech_s: f32,
}

#[derive(Debug, Clone)]
pub struct CallPaths {
    pub stem: String,
    pub live: PathBuf,
    pub transcript: PathBuf,
    pub recordings: PathBuf,
}

impl CallPaths {
    pub fn new(meetings_dir: &Path, started: DateTime<Local>) -> Self {
        let stem = format!("{}-call", started.format("%Y-%m-%d-%H%M%S"));
        Self {
            live: meetings_dir.join("live").join(format!("{stem}.md")),
            transcript: meetings_dir.join(format!("{stem}.md")),
            recordings: meetings_dir.join("recordings"),
            stem,
        }
    }

    pub fn audio(&self, track: Track) -> PathBuf {
        self.recordings.join(self.audio_name(track))
    }

    fn audio_name(&self, track: Track) -> String {
        format!("{}.{}.wav", self.stem, track.file_tag())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Status {
    Recording,
    Complete,
}

pub struct Header<'a> {
    pub started: DateTime<Local>,
    pub duration_s: f32,
    pub status: Status,
    pub paths: &'a CallPaths,
    pub recorded: &'a [Track],
    pub names_pending: bool,
}

pub fn clock(seconds: f32) -> String {
    let total = seconds.max(0.0) as u64;
    let (h, m, s) = (total / 3600, (total / 60) % 60, total % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m:02}:{s:02}") }
}

pub fn seconds_by_name<'a>(said: impl Iterator<Item = (&'a str, f32)>) -> Vec<(&'a str, f32)> {
    let mut seconds: Vec<(&str, f32)> = Vec::new();
    for (name, speech_s) in said {
        match seconds.iter_mut().find(|(known, _)| *known == name) {
            Some((_, total)) => *total += speech_s,
            None => seconds.push((name, speech_s)),
        }
    }
    seconds
}

fn seconds_by_speaker<'a>(lines: &[&'a Line]) -> Vec<(&'a str, f32)> {
    seconds_by_name(lines.iter().map(|line| (line.speaker.as_str(), line.speech_s)))
}

pub fn talk_shares<'a>(lines: &[&'a Line]) -> Vec<(&'a str, u32)> {
    let mut seconds = seconds_by_speaker(lines);
    let total: f32 = seconds.iter().map(|(_, s)| s).sum();
    if total <= 0.0 {
        return Vec::new();
    }
    seconds.sort_by(|a, b| b.1.total_cmp(&a.1));
    seconds.into_iter().map(|(speaker, s)| (speaker, (s / total * 100.0).round() as u32)).collect()
}

fn title(started: DateTime<Local>) -> String {
    format!("Call {}", started.format("%Y-%m-%d %H:%M"))
}

fn spoken(lines: &[&Line]) -> String {
    lines.iter().map(|line| format!("[{}] {}: {}\n", clock(line.start_s), line.speaker, line.text)).collect()
}

pub fn plain_text(started: DateTime<Local>, duration_s: f32, status: Status, lines: &[&Line]) -> Option<String> {
    if lines.is_empty() {
        return None;
    }
    let duration = match status {
        Status::Recording => "Duration so far",
        Status::Complete => "Duration",
    };
    let speakers: Vec<&str> = seconds_by_speaker(lines).into_iter().map(|(name, _)| name).collect();
    Some(format!("{}\n{duration}: {}\nSpeakers: {}\n\n{}", title(started), clock(duration_s), speakers.join("; "), spoken(lines)))
}

pub fn render(header: &Header, lines: &[&Line]) -> String {
    let status = match header.status {
        Status::Recording => "recording",
        Status::Complete => "complete",
    };
    let mut out = format!(
        "---\ntitle: {}\ndate: {}\nduration: {}\nstatus: {status}\naudio:\n",
        title(header.started),
        header.started.to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        clock(header.duration_s),
    );
    for track in header.recorded {
        let _ = writeln!(out, "  - recordings/{}", header.paths.audio_name(*track));
    }
    let shares = talk_shares(lines);
    if shares.len() > 1 {
        out.push_str("talk:\n");
        for (speaker, percent) in shares {
            let _ = writeln!(out, "  - \"{speaker}: {percent}%\"");
        }
    }
    if header.names_pending {
        out.push_str(meeting_router::NAMES_PENDING);
        out.push('\n');
    }
    out.push_str("---\n\n");
    out.push_str(&spoken(lines));
    out
}

const ONLY_ME_DIR: u32 = 0o700;
const ONLY_ME_FILE: u32 = 0o600;

pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    DirBuilder::new().recursive(true).mode(ONLY_ME_DIR).create(dir)?;
    std::fs::set_permissions(dir, Permissions::from_mode(ONLY_ME_DIR))
}

pub fn private_file(path: &Path) -> std::io::Result<File> {
    let file = OpenOptions::new().write(true).create(true).truncate(true).mode(ONLY_ME_FILE).open(path)?;
    file.set_permissions(Permissions::from_mode(ONLY_ME_FILE))?;
    Ok(file)
}

pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        DirBuilder::new().recursive(true).mode(ONLY_ME_DIR).create(parent)?;
    }
    let tmp = path.with_extension("tmp");
    std::io::Write::write_all(&mut private_file(&tmp)?, text.as_bytes())?;
    std::fs::rename(&tmp, path)
}

pub fn recover_interrupted(meetings_dir: &Path) -> Vec<PathBuf> {
    let mut recovered = Vec::new();
    let Ok(entries) = std::fs::read_dir(meetings_dir.join("live")) else { return recovered };
    for entry in entries.flatten() {
        let live = entry.path();
        let Some(name) = live.file_name() else { continue };
        let target = meetings_dir.join(name);
        if live.extension().and_then(|e| e.to_str()) != Some("md") || target.exists() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&live) else { continue };
        if meeting_router::front_matter_and_body(&text).1.trim().is_empty() {
            let _ = std::fs::remove_file(&live);
            continue;
        }
        let text = text.replacen("\nstatus: recording\n", "\nstatus: interrupted\n", 1);
        if write_atomic(&target, &text).is_ok() && std::fs::remove_file(&live).is_ok() {
            recovered.push(target);
        }
    }
    recovered
}

#[derive(Debug, Clone, PartialEq)]
pub struct CallEntry {
    pub name: String,
    pub path: PathBuf,
    pub modified: SystemTime,
    pub in_progress: bool,
}

pub fn list_calls(meetings_dir: &Path) -> Vec<CallEntry> {
    let mut calls = Vec::new();
    for (dir, in_progress) in [(meetings_dir.join("live"), true), (meetings_dir.to_path_buf(), false)] {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_transcript = matches!(path.extension().and_then(|e| e.to_str()), Some("md" | "txt"));
            let Some(name) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            let Ok(meta) = entry.metadata() else { continue };
            if !is_transcript || !meta.is_file() {
                continue;
            }
            calls.push(CallEntry {
                name: name.to_string(),
                modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                path,
                in_progress,
            });
        }
    }
    calls.sort_by(|a, b| b.in_progress.cmp(&a.in_progress).then(b.modified.cmp(&a.modified)));
    calls
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn started() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 3, 9, 14, 5, 7).unwrap()
    }

    #[test]
    fn paths_share_one_stem() {
        let paths = CallPaths::new(Path::new("/m"), started());
        assert_eq!(paths.transcript, Path::new("/m/2026-03-09-140507-call.md"));
        assert_eq!(paths.live, Path::new("/m/live/2026-03-09-140507-call.md"));
        assert_eq!(paths.audio(Track::System), Path::new("/m/recordings/2026-03-09-140507-call.system.wav"));
    }

    #[test]
    fn clock_switches_to_hours_after_sixty_minutes() {
        assert_eq!(clock(0.4), "00:00");
        assert_eq!(clock(125.9), "02:05");
        assert_eq!(clock(3725.0), "1:02:05");
    }

    #[test]
    fn transcript_has_front_matter_and_one_line_per_turn() {
        let paths = CallPaths::new(Path::new("/m"), started());
        let header = Header {
            started: started(),
            duration_s: 75.0,
            status: Status::Complete,
            paths: &paths,
            recorded: &Track::ALL,
            names_pending: false,
        };
        let lines = [
            Line { id: "mic-1".into(), track: Track::Mic, start_s: 0.0, speaker: "Ana".into(), text: "Bom dia.".into(), speech_s: 3.0 },
            Line { id: "system-1".into(), track: Track::System, start_s: 61.0, speaker: "Other side".into(), text: "Good morning.".into(), speech_s: 1.0 },
        ];
        let lines: Vec<&Line> = lines.iter().collect();
        let text = render(&header, &lines);
        assert!(text.starts_with("---\ntitle: Call 2026-03-09 14:05\ndate: 2026-03-09T14:05:07"));
        assert!(text.contains("duration: 01:15\nstatus: complete\n"));
        assert!(text.contains("  - recordings/2026-03-09-140507-call.mic.wav\n"));
        assert!(text.contains("talk:\n  - \"Ana: 75%\"\n  - \"Other side: 25%\"\n"));
        assert!(text.ends_with("---\n\n[00:00] Ana: Bom dia.\n[01:01] Other side: Good morning.\n"));
        assert!(!text.contains(meeting_router::NAMES_PENDING));
        let unnamed = render(&Header { names_pending: true, ..header }, &lines);
        assert!(unnamed.contains(&format!("\n{}\n---\n\n[00:00]", meeting_router::NAMES_PENDING)));
        let only_mic = render(&Header { recorded: &[Track::Mic], ..header }, &lines);
        assert!(only_mic.contains("call.mic.wav") && !only_mic.contains("call.system.wav"));
    }

    #[test]
    fn a_call_cut_short_is_moved_out_of_live_and_marked() {
        let dir = std::env::temp_dir().join(format!("transcriber-recover-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("live")).unwrap();
        std::fs::write(dir.join("live/a.md"), "---\nstatus: recording\n---\n\n[00:00] Ana: Oi.\n").unwrap();
        std::fs::write(dir.join("live/empty.md"), "---\nstatus: recording\n---\n\n").unwrap();
        std::fs::write(dir.join("live/dashes.md"), "---\nstatus: recording\n---\n\n[00:00] Ana: ---\n").unwrap();
        let recovered = recover_interrupted(&dir);
        assert_eq!(recovered.len(), 2);
        assert!(dir.join("dashes.md").exists());
        assert!(!dir.join("live/a.md").exists());
        assert!(!dir.join("live/empty.md").exists());
        let text = std::fs::read_to_string(dir.join("a.md")).unwrap();
        assert_eq!(text, "---\nstatus: interrupted\n---\n\n[00:00] Ana: Oi.\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_is_saved_can_only_be_read_by_its_owner() {
        let dir = std::env::temp_dir().join(format!("transcriber-private-{}", std::process::id()));
        let file = dir.join("calls/a.md");
        write_atomic(&file, "x").unwrap();
        write_atomic(&file, "y").unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&file), mode(&dir.join("calls"))), (0o600, 0o700));
        std::fs::set_permissions(dir.join("calls"), Permissions::from_mode(0o755)).unwrap();
        private_dir(&dir.join("calls")).unwrap();
        assert_eq!(mode(&dir.join("calls")), 0o700);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn calls_in_progress_are_listed_first() {
        let dir = std::env::temp_dir().join(format!("transcriber-store-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("live")).unwrap();
        std::fs::create_dir_all(dir.join("recordings")).unwrap();
        std::fs::write(dir.join("old.md"), "x").unwrap();
        std::fs::write(dir.join("notes.wav"), "x").unwrap();
        std::fs::write(dir.join("live/now.md"), "x").unwrap();
        let calls = list_calls(&dir);
        let names: Vec<_> = calls.iter().map(|c| (c.name.as_str(), c.in_progress)).collect();
        assert_eq!(names, [("now", true), ("old", false)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
