use std::sync::Arc;

use transcriber::asr::LazyEngine;
use transcriber::config::Config;
use transcriber::{capture, meeting, windows};
use transcriber::session::{Event, Input, Session, Sink};
use transcriber::store::clock;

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
            [_] => println!("{:#?}", meeting::read(&Config::load()?.my_name)),
            [_, app, depth @ ..] => {
                let depth = depth.first().and_then(|depth| depth.parse().ok()).unwrap_or(8);
                let read = windows::of_app(app, |_| depth);
                read.windows.iter().for_each(|window| print!("{}", window.outline()));
                if read.cut_short {
                    eprintln!("The windows were too large or too slow to read whole; this is the first part.");
                }
            }
            [] => unreachable!(),
        }
        return Ok(());
    }
    let (input, seconds) = match args.as_slice() {
        [flag, mic, system] if flag == "--replay" => {
            let longest = capture::wav_seconds(mic.as_ref())?.max(capture::wav_seconds(system.as_ref())?);
            (Input::Files { mic: mic.into(), system: system.into() }, Some(longest as u64 + 2))
        }
        [seconds] => (Input::Devices, Some(seconds.parse().map_err(|_| "usage: transcriber-cli [seconds | --replay mic.wav system.wav]")?)),
        _ => (Input::Devices, None),
    };
    let config = Config::load()?;
    let engine = Arc::new(LazyEngine::new(config.model.clone()));
    let sink: Sink = Arc::new(|event| match event {
        Event::Line { speaker, start_s, text, partial: false, .. } if !text.is_empty() => {
            println!("[{}] {speaker}: {text}", clock(start_s))
        }
        Event::Line { speaker, text, partial: true, .. } => eprintln!("    … {speaker}: {text}"),
        Event::Notice { message } => eprintln!("notice: {message}"),
        _ => {}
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
    println!("{}", serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())?);
    Ok(())
}
