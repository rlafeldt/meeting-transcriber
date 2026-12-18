use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use transcriber::asr::LazyEngine;
use transcriber::config::Config;
use transcriber::{capture, meeting, timing, windows};
use transcriber::session::{Event, Input, Session, Sink};
use transcriber::store::{clock, private_file};

const USAGE: &str = "usage: transcriber-cli [seconds | --replay mic.wav system.wav [--timeline out.jsonl] | --report timeline.jsonl...]";
const BROWSER_SHOWS_A_PAGE_AFTER: std::time::Duration = std::time::Duration::from_secs(2);

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args == ["--calls-in-progress"] {
        let calls = transcriber::store::list_calls(&Config::load()?.meetings_dir);
        println!("{}", calls.iter().filter(|call| call.in_progress).count());
        return Ok(());
    }
    if matches!(args.first().map(String::as_str), Some("--meeting-names" | "--windows")) {
        if !windows::may_read(true) {
            return Err("This terminal may not read other apps' windows. Allow it in System Settings > Privacy & Security > Accessibility.".into());
        }
        match args.as_slice() {
            [_] => {
                let my_name = Config::load()?.my_name;
                let mut meetings = meeting::Meetings::default();
                let mut reading = meetings.read(&my_name);
                if meetings.is_waiting_for_a_page() {
                    std::thread::sleep(BROWSER_SHOWS_A_PAGE_AFTER);
                    reading = meetings.read(&my_name);
                }
                println!("{reading:#?}");
            }
            [_, app, depth @ ..] => {
                let depth = depth.first().and_then(|depth| depth.parse().ok()).unwrap_or(8);
                let mut web = windows::WebContent::default();
                if meeting::shows_pages_only_when_asked(app) && web.show(app) {
                    std::thread::sleep(BROWSER_SHOWS_A_PAGE_AFTER);
                }
                let read = windows::of_app(app, windows::Identifiers::AlsoOfItsPages, windows::deadline(), |_| depth);
                read.windows.iter().for_each(|window| print!("{}", window.outline()));
                if read.cut_short {
                    eprintln!("The windows were too large or too slow to read whole; this is the first part.");
                }
            }
            [] => unreachable!(),
        }
        return Ok(());
    }
    if let [flag, timelines @ ..] = args.as_slice()
        && flag == "--report"
    {
        let mut pooled = timing::Timing::default();
        for path in timelines {
            let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
            pooled = pooled.measure(&timing::read(&text).map_err(|e| format!("{path}: {e}"))?);
        }
        print!("{}", timing::report(&pooled));
        return Ok(());
    }
    let (input, seconds, timeline) = match args.as_slice() {
        [flag, mic, system, rest @ ..] if flag == "--replay" => {
            let timeline = match rest {
                [] => None,
                [flag, path] if flag == "--timeline" => Some(private_file(path.as_ref()).map_err(|e| format!("{path}: {e}"))?),
                _ => return Err(USAGE.into()),
            };
            let longest = capture::wav_seconds(mic.as_ref())?.max(capture::wav_seconds(system.as_ref())?);
            (Input::Files { mic: mic.into(), system: system.into() }, Some(longest as u64 + 2), timeline)
        }
        [seconds] => (Input::Devices, Some(seconds.parse().map_err(|_| USAGE)?), None),
        _ => (Input::Devices, None, None),
    };
    let config = Config::load()?;
    let engine = Arc::new(LazyEngine::new(config.model.clone()));
    let timeline = timeline.map(|file| Arc::new(Timeline { began: Instant::now(), file: Mutex::new(file) }));
    let stamped = timeline.clone();
    let sink: Sink = Arc::new(move |event| {
        if let Some(timeline) = &stamped
            && matches!(event, Event::Line { .. } | Event::Heard { .. } | Event::DraftHeld { .. })
        {
            timeline.write(&event);
        }
        match event {
            Event::Line { speaker, start_s, text, partial: false, .. } if !text.is_empty() => {
                println!("[{}] {speaker}: {text}", clock(start_s))
            }
            Event::Line { speaker, text, partial: true, .. } => eprintln!("    … {speaker}: {text}"),
            Event::Notice { message } => eprintln!("notice: {message}"),
            _ => {}
        }
    });
    let session = Session::start(config, engine, input, sink)?;
    match seconds {
        Some(seconds) => std::thread::sleep(std::time::Duration::from_secs(seconds)),
        None => {
            eprintln!("recording; press Enter to stop");
            let _ = std::io::stdin().read_line(&mut String::new());
        }
    }
    let summary = session.stop()?.summary();
    if let Some(timeline) = &timeline {
        timeline.write(&serde_json::json!({ "type": "stopped" }));
    }
    println!("{}", serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())?);
    Ok(())
}

struct Timeline {
    began: Instant,
    file: Mutex<std::fs::File>,
}

impl Timeline {
    fn write(&self, record: &impl serde::Serialize) {
        let stamped = Stamped { at: self.began.elapsed().as_secs_f32(), record };
        if let Ok(line) = serde_json::to_string(&stamped)
            && let Err(e) = writeln!(self.file.lock().unwrap(), "{line}")
        {
            eprintln!("notice: the timeline could not be written ({e})");
        }
    }
}

#[derive(serde::Serialize)]
struct Stamped<'a, T> {
    at: f32,
    #[serde(flatten)]
    record: &'a T,
}
