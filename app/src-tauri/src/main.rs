#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};

use transcriber::asr::LazyEngine;
use transcriber::config::Config;
use transcriber::session::{Input, RecordedCall, Session, Sink, Summary};
use transcriber::store::{self, Line};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

struct Recorder {
    config: Config,
    engine: Arc<LazyEngine>,
    session: Mutex<Option<Session>>,
    saving: Mutex<()>,
    last_call: Mutex<Option<RecordedCall>>,
    problems: Mutex<Vec<String>>,
}

#[derive(serde::Serialize)]
struct Snapshot {
    recording: bool,
    elapsed_s: f32,
    lines: Vec<Line>,
    my_name: String,
    shortcut: String,
    model_loaded: Option<bool>,
    problems: Vec<String>,
}

#[tauri::command]
fn snapshot(recorder: tauri::State<Recorder>) -> Snapshot {
    let session = recorder.session.lock().unwrap();
    Snapshot {
        recording: session.is_some(),
        elapsed_s: session.as_ref().map_or(0.0, Session::elapsed_s),
        lines: session.as_ref().map(Session::lines).unwrap_or_default(),
        my_name: recorder.config.my_name.clone(),
        shortcut: recorder.config.shortcut.clone(),
        model_loaded: recorder.engine.loaded(),
        problems: recorder.problems.lock().unwrap().clone(),
    }
}

#[tauri::command]
fn start(handle: AppHandle) -> Result<(), String> {
    start_recording(&handle)
}

#[tauri::command(async)]
fn stop(handle: AppHandle) -> Result<Option<Summary>, String> {
    stop_recording(&handle)
}

#[tauri::command]
fn open_last_call(recorder: tauri::State<Recorder>, reveal: bool) -> Result<(), String> {
    let Some(summary) = recorder.last_call.lock().unwrap().as_ref().map(RecordedCall::summary) else { return Ok(()) };
    let Some(path) = summary.transcript.or_else(|| summary.audio.into_iter().next()) else { return Ok(()) };
    let mut command = std::process::Command::new("open");
    if reveal {
        command.arg("-R");
    }
    command.arg(path).status().map(|_| ()).map_err(|e| e.to_string())
}

#[tauri::command]
fn rename_speaker(recorder: tauri::State<Recorder>, line: String, to: String) -> Result<(), String> {
    let _not_saving = not_saving(&recorder)?;
    if let Some(session) = recorder.session.lock().unwrap().as_ref() {
        session.rename(&line, &to);
        return Ok(());
    }
    recorder.last_call.lock().unwrap().as_mut().map_or(Ok(()), |call| call.rename(&line, &to))
}

#[tauri::command]
fn known_names(recorder: tauri::State<Recorder>) -> Vec<String> {
    if let Some(session) = recorder.session.lock().unwrap().as_ref() {
        return session.known_names();
    }
    recorder.last_call.lock().unwrap().as_ref().map(RecordedCall::known_names).unwrap_or_default()
}

const STILL_SAVING: &str = "The call that just ended is still being saved. Try again in a moment.";

fn not_saving(recorder: &Recorder) -> Result<MutexGuard<'_, ()>, String> {
    match recorder.saving.try_lock() {
        Ok(free) => Ok(free),
        Err(TryLockError::Poisoned(after_a_failed_save)) => Ok(after_a_failed_save.into_inner()),
        Err(TryLockError::WouldBlock) => Err(STILL_SAVING.into()),
    }
}

fn start_recording(handle: &AppHandle) -> Result<(), String> {
    let recorder = handle.state::<Recorder>();
    let _not_saving = not_saving(&recorder)?;
    let mut session = recorder.session.lock().unwrap();
    if session.is_some() {
        return Ok(());
    }
    let events = handle.clone();
    let sink: Sink = Arc::new(move |event| {
        let _ = events.emit("session", event);
    });
    *session = Some(Session::start(
        recorder.config.clone(),
        recorder.engine.clone(),
        input_from_environment(),
        sink,
    )?);
    let _ = handle.emit("started", ());
    Ok(())
}

fn input_from_environment() -> Input {
    match std::env::var("TRANSCRIBER_REPLAY").ok().as_deref().and_then(|files| files.split_once(':')) {
        Some((mic, system)) => Input::Files { mic: mic.into(), system: system.into() },
        None => Input::Devices,
    }
}

fn stop_recording(handle: &AppHandle) -> Result<Option<Summary>, String> {
    let recorder = handle.state::<Recorder>();
    let _saving = recorder.saving.lock().unwrap_or_else(PoisonError::into_inner);
    let session = recorder.session.lock().unwrap().take();
    let Some(call) = session.map(Session::stop).transpose()? else { return Ok(None) };
    let summary = call.summary();
    *recorder.last_call.lock().unwrap() = Some(call);
    Ok(Some(summary))
}

/// whisper.cpp aborts when its Metal device is destroyed at exit while a model is still loaded:
/// https://github.com/ggml-org/llama.cpp/pull/17869
fn exit_without_native_destructors() -> ! {
    unsafe { libc::_exit(0) }
}

fn show_window(handle: &AppHandle) {
    if let Some(window) = handle.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn main() {
    let mut problems = Vec::new();
    let config = Config::load().unwrap_or_else(|e| {
        problems.push(format!("Settings file ignored: {e}"));
        Config::default()
    });
    store::recover_interrupted(&config.meetings_dir);
    let engine = Arc::new(LazyEngine::new(config.model.clone()));
    let shortcut = config.shortcut.clone();

    let app = tauri::Builder::default()
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|handle, _shortcut, event| {
                    if event.state == ShortcutState::Pressed {
                        show_window(handle);
                        if let Err(e) = start_recording(handle) {
                            let _ = handle.emit("problem", e);
                        }
                    }
                })
                .build(),
        )
        .manage(Recorder {
            config,
            engine: engine.clone(),
            session: Mutex::new(None),
            saving: Mutex::new(()),
            last_call: Mutex::new(None),
            problems: Mutex::new(problems),
        })
        .invoke_handler(tauri::generate_handler![snapshot, start, stop, open_last_call, rename_speaker, known_names])
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .setup(move |app| {
            if let Err(e) = app.global_shortcut().register(shortcut.as_str()) {
                let problem = format!("Shortcut {shortcut} is not available: {e}");
                app.state::<Recorder>().problems.lock().unwrap().push(problem);
            }
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                if let Err(e) = engine.get() {
                    handle.state::<Recorder>().problems.lock().unwrap().push(e.clone());
                    let _ = handle.emit("problem", e);
                }
                let _ = handle.emit("model-loaded", engine.loaded() == Some(true));
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("could not start Transcriber");

    app.run(|handle, event| match event {
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => show_window(handle),
        RunEvent::Exit => {
            let _ = stop_recording(handle);
            exit_without_native_destructors();
        }
        _ => {}
    });
}
