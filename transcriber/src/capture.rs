use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::Track;

pub enum Captured {
    Audio { samples: Vec<f32>, rate: u32, at: Instant },
    Restarted,
    Failed(String),
}

pub fn spawn(track: Track, tx: Sender<Captured>, stop: Arc<AtomicBool>) -> JoinHandle<()> {
    std::thread::Builder::new()
        .name(format!("capture-{}", track.file_tag()))
        .spawn(move || run(track, tx, stop))
        .expect("capture thread")
}

pub fn replay(file: PathBuf, tx: Sender<Captured>, stop: Arc<AtomicBool>) -> JoinHandle<()> {
    std::thread::Builder::new()
        .name("replay".into())
        .spawn(move || {
            if let Err(failure) = play_file(&file, &tx, &stop) {
                let _ = tx.send(Captured::Failed(format!("{}: {failure}", file.display())));
            }
        })
        .expect("replay thread")
}

pub fn wav_seconds(file: &std::path::Path) -> Result<f32, String> {
    let reader = hound::WavReader::open(file).map_err(|e| e.to_string())?;
    Ok(reader.duration() as f32 / reader.spec().sample_rate as f32)
}

fn play_file(file: &PathBuf, tx: &Sender<Captured>, stop: &AtomicBool) -> Result<(), String> {
    let reader = hound::WavReader::open(file).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.into_samples::<f32>().collect::<Result<_, _>>(),
        hound::SampleFormat::Int => {
            let scale = (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader.into_samples::<i32>().map(|s| s.map(|v| v as f32 / scale)).collect()
        }
    }
    .map_err(|e| e.to_string())?;
    let channels = spec.channels as usize;
    let mono: Vec<f32> = interleaved
        .chunks(channels)
        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
        .collect();
    let frames_per_chunk = (spec.sample_rate / 100).max(1) as usize;
    let chunk_time = Duration::from_secs_f64(frames_per_chunk as f64 / spec.sample_rate as f64);
    let _ = tx.send(Captured::Restarted);
    let began = Instant::now();
    for (n, chunk) in mono.chunks(frames_per_chunk).enumerate() {
        let due = began + chunk_time * (n as u32 + 1);
        while Instant::now() < due {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let _ = tx.send(Captured::Audio {
            samples: chunk.to_vec(),
            rate: spec.sample_rate,
            at: Instant::now(),
        });
    }
    Ok(())
}

fn run(track: Track, tx: Sender<Captured>, stop: Arc<AtomicBool>) {
    let host = cpal::default_host();
    let mut last_failure = String::new();
    while !stop.load(Ordering::Relaxed) {
        let broken = Arc::new(AtomicBool::new(false));
        let opened = default_device(&host, track)
            .ok_or_else(|| format!("no {} device", describe(track)))
            .and_then(|device| {
                let id = device.id().ok();
                open(&device, tx.clone(), broken.clone()).map(|stream| (stream, id))
            });
        let (stream, id) = match opened {
            Ok(opened) => opened,
            Err(failure) => {
                if failure != last_failure {
                    let _ = tx.send(Captured::Failed(failure.clone()));
                    last_failure = failure;
                }
                pause(&stop, Duration::from_secs(1));
                continue;
            }
        };
        last_failure.clear();
        let mut checked = Instant::now();
        while !stop.load(Ordering::Relaxed) && !broken.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(100));
            if checked.elapsed() >= Duration::from_secs(2) {
                checked = Instant::now();
                if default_device(&host, track).and_then(|d| d.id().ok()) != id {
                    break;
                }
            }
        }
        drop(stream);
    }
}

fn describe(track: Track) -> &'static str {
    match track {
        Track::Mic => "microphone",
        Track::System => "sound output",
    }
}

fn default_device(host: &cpal::Host, track: Track) -> Option<cpal::Device> {
    match track {
        Track::Mic => host.default_input_device(),
        Track::System => host.default_output_device(),
    }
}

fn open(
    device: &cpal::Device,
    tx: Sender<Captured>,
    broken: Arc<AtomicBool>,
) -> Result<cpal::Stream, String> {
    let config = if device.supports_input() {
        device.default_input_config()
    } else {
        device.default_output_config()
    }
    .map_err(|e| format!("audio device configuration: {e}"))?;
    let channels = config.channels() as usize;
    let rate = config.sample_rate();
    let _ = tx.send(Captured::Restarted);
    let stream = device
        .build_input_stream(
            config.into(),
            move |data: &[f32], _: &cpal::InputCallbackInfo| {
                let samples = data
                    .chunks(channels)
                    .map(|frame| frame.iter().sum::<f32>() / channels as f32)
                    .collect();
                let _ = tx.send(Captured::Audio { samples, rate, at: Instant::now() });
            },
            move |error: cpal::Error| {
                if !matches!(error.kind(), cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied) {
                    broken.store(true, Ordering::Relaxed);
                }
            },
            None,
        )
        .map_err(|e| format!("could not open the audio stream: {e}"))?;
    stream.play().map_err(|e| format!("could not start the audio stream: {e}"))?;
    Ok(stream)
}

fn pause(stop: &AtomicBool, total: Duration) {
    let until = Instant::now() + total;
    while Instant::now() < until && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(50));
    }
}
