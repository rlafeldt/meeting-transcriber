use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use whisper_rs::{WhisperVadContext, WhisperVadContextParams, WhisperVadParams};

use crate::asr::{Heard, Job, JobQueue, LazyEngine, fits_in};
use crate::capture::{self, Captured};
use crate::config::Config;
use crate::resample::Resampler;
use crate::segmenter::{Speech, Tuning, decide};
use crate::store::{self, CallPaths, Header, Line, Status};
use crate::{SAMPLE_RATE, Track};

const RATE: f32 = SAMPLE_RATE as f32;
const SENTENCE_PADDING: f32 = 0.15;
const ANALYSIS_INTERVAL: Duration = Duration::from_millis(400);
const PREVIEW_INTERVAL: Duration = Duration::from_millis(2500);
const LEVEL_INTERVAL: Duration = Duration::from_millis(150);
const HEADER_FLUSH_INTERVAL: Duration = Duration::from_secs(5);
const SOUND_CHECK_AFTER: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Line { id: String, track: Track, speaker: String, start_s: f32, text: String, partial: bool },
    Level { track: Track, level: f32 },
    Notice { message: String },
}

pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

#[derive(Debug, Clone, serde::Serialize)]
pub struct Summary {
    pub transcript: Option<PathBuf>,
    pub audio: Vec<PathBuf>,
    pub duration_s: f32,
    pub lines: usize,
}

struct Shared {
    config: Config,
    paths: CallPaths,
    started: DateTime<Local>,
    t0: Instant,
    lines: Mutex<Vec<Line>>,
    sink: Sink,
}

impl Shared {
    fn speaker(&self, track: Track) -> &str {
        match track {
            Track::Mic => &self.config.my_name,
            Track::System => &self.config.other_name,
        }
    }

    fn notice(&self, message: String) {
        (self.sink)(Event::Notice { message });
    }

    fn text(&self, status: Status, lines: &[Line]) -> String {
        let header = Header {
            started: self.started,
            duration_s: self.t0.elapsed().as_secs_f32(),
            status,
            paths: &self.paths,
        };
        store::render(&header, lines)
    }

    fn add_line(&self, line: Line) {
        let mut lines = self.lines.lock().unwrap();
        let at = lines.partition_point(|l| l.start_s <= line.start_s);
        lines.insert(at, line);
        if let Err(e) = store::write_atomic(&self.paths.live, &self.text(Status::Recording, &lines)) {
            self.notice(format!("could not save the live transcript: {e}"));
        }
    }
}

pub enum Input {
    Devices,
    Files { mic: PathBuf, system: PathBuf },
}

pub struct Session {
    stop: Arc<AtomicBool>,
    queue: Arc<JobQueue>,
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
    transcribing: Option<JoinHandle<()>>,
}

impl Session {
    pub fn start(
        config: Config,
        engine: Arc<LazyEngine>,
        input: Input,
        sink: Sink,
    ) -> Result<Self, String> {
        whisper_rs::install_logging_hooks();
        let started = Local::now();
        let paths = CallPaths::new(&config.meetings_dir, started);
        std::fs::create_dir_all(&paths.recordings)
            .map_err(|e| format!("{}: {e}", paths.recordings.display()))?;
        let shared = Arc::new(Shared {
            config,
            paths,
            started,
            t0: Instant::now(),
            lines: Mutex::new(Vec::new()),
            sink,
        });
        store::write_atomic(&shared.paths.live, &shared.text(Status::Recording, &[]))
            .map_err(|e| format!("{}: {e}", shared.paths.live.display()))?;

        let stop = Arc::new(AtomicBool::new(false));
        let queue = Arc::new(JobQueue::default());
        let mut threads = Vec::new();
        for track in Track::ALL {
            let path = shared.paths.audio(track);
            let spec = hound::WavSpec {
                channels: 1,
                sample_rate: SAMPLE_RATE,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let wav = hound::WavWriter::create(&path, spec)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            let (tx, rx) = mpsc::channel();
            match &input {
                Input::Devices => capture::spawn(track, tx, stop.clone()),
                Input::Files { mic, system } => {
                    let file = if track == Track::Mic { mic } else { system };
                    capture::replay(file.clone(), tx, stop.clone())
                }
            };
            let worker = TrackWorker::new(track, shared.clone(), queue.clone(), wav, stop.clone());
            threads.push(
                std::thread::Builder::new()
                    .name(format!("track-{}", track.file_tag()))
                    .spawn(move || worker.run(rx))
                    .expect("track thread"),
            );
        }
        let transcribing = {
            let (shared, queue) = (shared.clone(), queue.clone());
            std::thread::Builder::new()
                .name("transcribe".into())
                .spawn(move || transcribe(shared, queue, engine))
                .expect("transcribe thread")
        };
        Ok(Self { stop, queue, shared, threads, transcribing: Some(transcribing) })
    }

    pub fn lines(&self) -> Vec<Line> {
        self.shared.lines.lock().unwrap().clone()
    }

    pub fn elapsed_s(&self) -> f32 {
        self.shared.t0.elapsed().as_secs_f32()
    }

    pub fn stop(mut self) -> Result<Summary, String> {
        let duration_s = self.elapsed_s();
        self.wind_down();
        let lines = self.shared.lines.lock().unwrap().clone();
        let paths = &self.shared.paths;
        let transcript = if lines.is_empty() {
            None
        } else {
            let header = Header {
                started: self.shared.started,
                duration_s,
                status: Status::Complete,
                paths,
            };
            store::write_atomic(&paths.transcript, &store::render(&header, &lines))
                .map_err(|e| format!("{}: {e}", paths.transcript.display()))?;
            Some(paths.transcript.clone())
        };
        let _ = std::fs::remove_file(&paths.live);
        Ok(Summary {
            transcript,
            audio: Track::ALL.iter().map(|t| paths.audio(*t)).filter(|p| keep_if_recorded(p)).collect(),
            duration_s,
            lines: lines.len(),
        })
    }

    fn wind_down(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
        self.queue.close();
        if let Some(thread) = self.transcribing.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.wind_down();
    }
}

fn transcribe(shared: Arc<Shared>, queue: Arc<JobQueue>, engine: Arc<LazyEngine>) {
    let mut transcriber = match engine.get().and_then(|e| e.transcriber(&shared.config)) {
        Ok(transcriber) => Some(transcriber),
        Err(e) => {
            shared.notice(format!("{e}. Audio is still being recorded."));
            None
        }
    };
    let mut language: [Option<String>; 2] = [None, None];
    while let Some(job) = queue.next() {
        let Some(transcriber) = transcriber.as_mut() else { continue };
        let track_language = language[job.track.index()].as_deref();
        let heard = match transcriber.hear(&job.samples, track_language, job.partial) {
            Ok(heard) if fits_in(&heard.text, job.speech_s) => heard,
            Ok(heard) => Heard { text: String::new(), ..heard },
            Err(e) => {
                shared.notice(e);
                continue;
            }
        };
        let speaker = shared.speaker(job.track).to_string();
        if !job.partial {
            language[job.track.index()] = Some(heard.language);
            if !heard.text.is_empty() {
                shared.add_line(Line {
                    start_s: job.start_s,
                    speaker: speaker.clone(),
                    text: heard.text.clone(),
                    speech_s: job.speech_s,
                });
            }
        }
        (shared.sink)(Event::Line {
            id: format!("{}-{}", job.track.file_tag(), job.id),
            track: job.track,
            speaker,
            start_s: job.start_s,
            text: heard.text,
            partial: job.partial,
        });
    }
}

fn keep_if_recorded(wav: &Path) -> bool {
    let recorded = capture::wav_seconds(wav).is_ok_and(|seconds| seconds > 0.0);
    if !recorded {
        let _ = std::fs::remove_file(wav);
    }
    recorded
}

fn sound_problem(track: Track, receiving: bool, heard_signal: bool) -> Option<&'static str> {
    match (track, receiving, heard_signal) {
        (Track::Mic, false, _) => Some("Your microphone is not being recorded yet. If macOS is asking for access, choose Allow."),
        (Track::System, false, _) => Some("The call is not being recorded yet. If macOS is asking for access, choose Allow."),
        (Track::Mic, true, false) => Some("Your microphone is sending silence. Unmute it, or allow Transcriber in System Settings > Privacy & Security > Microphone."),
        _ => None,
    }
}

struct TrackWorker {
    track: Track,
    shared: Arc<Shared>,
    queue: Arc<JobQueue>,
    wav: Option<hound::WavWriter<BufWriter<File>>>,
    stop: Arc<AtomicBool>,
    sound_check: Option<Instant>,
    heard_signal: bool,
    resampler: Option<(u32, Resampler)>,
    vad: Option<WhisperVadContext>,
    written: u64,
    pending: Vec<f32>,
    pending_start: u64,
    analysed: usize,
    next_id: u64,
    realign: bool,
    last_analysis: Instant,
    last_preview: Instant,
    last_level: Instant,
    last_header_flush: Instant,
}

impl TrackWorker {
    fn new(
        track: Track,
        shared: Arc<Shared>,
        queue: Arc<JobQueue>,
        wav: hound::WavWriter<BufWriter<File>>,
        stop: Arc<AtomicBool>,
    ) -> Self {
        let now = Instant::now();
        Self {
            track,
            shared,
            queue,
            wav: Some(wav),
            stop,
            sound_check: Some(now + SOUND_CHECK_AFTER),
            heard_signal: false,
            resampler: None,
            vad: None,
            written: 0,
            pending: Vec::new(),
            pending_start: 0,
            analysed: 0,
            next_id: 1,
            realign: true,
            last_analysis: now,
            last_preview: now,
            last_level: now,
            last_header_flush: now,
        }
    }

    fn run(mut self, rx: Receiver<Captured>) {
        self.vad = self.load_vad();
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Captured::Audio { samples, rate, at }) => self.take(&samples, rate, at),
                Ok(Captured::Restarted) => {
                    self.finish_pending();
                    self.resampler = None;
                    self.realign = true;
                }
                Ok(Captured::Failed(message)) => self.shared.notice(message),
                Err(RecvTimeoutError::Timeout) if self.stop.load(Ordering::Relaxed) => break,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.check_sound();
            self.analyse();
        }
        self.finish_pending();
        if let Some(wav) = self.wav.take()
            && let Err(e) = wav.finalize()
        {
            self.shared.notice(format!("could not finish the {} recording: {e}", self.track.file_tag()));
        }
    }

    fn check_sound(&mut self) {
        if self.sound_check.is_none_or(|due| Instant::now() < due) {
            return;
        }
        self.sound_check = None;
        if let Some(problem) = sound_problem(self.track, self.written > 0, self.heard_signal) {
            self.shared.notice(problem.into());
        }
    }

    fn load_vad(&self) -> Option<WhisperVadContext> {
        let path = self.shared.config.vad_model.to_str()?;
        let mut params = WhisperVadContextParams::default();
        params.set_n_threads(1);
        params.set_use_gpu(false);
        match WhisperVadContext::new(path, params) {
            Ok(vad) => Some(vad),
            Err(e) => {
                self.shared.notice(format!("speech detection model failed to load ({e}); no live text for {}", self.track.file_tag()));
                None
            }
        }
    }

    fn take(&mut self, samples: &[f32], rate: u32, at: Instant) {
        self.heard_signal |= samples.iter().any(|x| *x != 0.0);
        if self.realign {
            self.realign = false;
            let chunk_s = samples.len() as f64 / rate as f64;
            let begun_s = at.saturating_duration_since(self.shared.t0).as_secs_f64() - chunk_s;
            let expected = (begun_s.max(0.0) * SAMPLE_RATE as f64) as u64;
            if expected > self.written {
                self.write(&vec![0.0; (expected - self.written) as usize]);
            }
            self.pending_start = self.written;
        }
        if self.resampler.as_ref().map(|(from, _)| *from) != Some(rate) {
            self.resampler = Some((rate, Resampler::new(rate, SAMPLE_RATE)));
        }
        let mut resampled = Vec::with_capacity(samples.len() * SAMPLE_RATE as usize / rate as usize + 2);
        if let Some((_, resampler)) = self.resampler.as_mut() {
            resampler.process(samples, &mut resampled);
        }
        if resampled.is_empty() {
            return;
        }
        self.write(&resampled);
        self.pending.extend_from_slice(&resampled);
        if self.last_level.elapsed() >= LEVEL_INTERVAL {
            self.last_level = Instant::now();
            let level = (resampled.iter().map(|x| x * x).sum::<f32>() / resampled.len() as f32).sqrt();
            (self.shared.sink)(Event::Level { track: self.track, level });
        }
    }

    fn write(&mut self, samples: &[f32]) {
        self.written += samples.len() as u64;
        let Some(wav) = self.wav.as_mut() else { return };
        let mut result = samples
            .iter()
            .try_for_each(|x| wav.write_sample((x.clamp(-1.0, 1.0) * 32767.0) as i16));
        if result.is_ok() && self.last_header_flush.elapsed() >= HEADER_FLUSH_INTERVAL {
            self.last_header_flush = Instant::now();
            result = wav.flush();
        }
        if let Err(e) = result {
            self.wav = None;
            self.shared.notice(format!("the {} recording stopped: {e}", self.track.file_tag()));
        }
    }

    fn analyse(&mut self) {
        if self.last_analysis.elapsed() < ANALYSIS_INTERVAL || self.pending.len() == self.analysed {
            return;
        }
        self.last_analysis = Instant::now();
        let buffered = self.pending.len() as f32 / RATE;
        let speech = self.detect();
        let decision = decide(&speech, buffered, &Tuning::default());
        for turn in &decision.finalize {
            self.submit(turn.start, turn.end, false);
            self.next_id += 1;
        }
        if let Some(from) = decision.ongoing_from
            && self.last_preview.elapsed() >= PREVIEW_INTERVAL
        {
            self.last_preview = Instant::now();
            self.submit(from, buffered, true);
        }
        self.drop_front((decision.drop_before * RATE) as usize);
        self.analysed = self.pending.len();
    }

    fn finish_pending(&mut self) {
        let speech = self.detect();
        let everything_ended = Tuning { end_silence: 0.0, ..Tuning::default() };
        for turn in decide(&speech, self.pending.len() as f32 / RATE, &everything_ended).finalize {
            self.submit(turn.start, turn.end, false);
            self.next_id += 1;
        }
        self.drop_front(self.pending.len());
        self.analysed = 0;
    }

    fn detect(&mut self) -> Vec<Speech> {
        let Some(vad) = self.vad.as_mut() else { return Vec::new() };
        if self.pending.len() < SAMPLE_RATE as usize / 4 {
            return Vec::new();
        }
        let mut params = WhisperVadParams::new();
        params.set_min_silence_duration(400);
        params.set_max_speech_duration(12.0);
        params.set_speech_pad(100);
        match vad.segments_from_samples(params, &self.pending) {
            Ok(segments) => segments.map(|s| Speech { start: s.start / 100.0, end: s.end / 100.0 }).collect(),
            Err(_) => Vec::new(),
        }
    }

    fn submit(&self, start: f32, end: f32, partial: bool) {
        let from = ((start - SENTENCE_PADDING).max(0.0) * RATE) as usize;
        let to = (((end + SENTENCE_PADDING) * RATE) as usize).min(self.pending.len());
        if to <= from {
            return;
        }
        self.queue.push(Job {
            track: self.track,
            id: self.next_id,
            start_s: (self.pending_start + from as u64) as f32 / RATE,
            speech_s: end - start,
            samples: self.pending[from..to].to_vec(),
            partial,
        });
    }

    fn drop_front(&mut self, count: usize) {
        let count = count.min(self.pending.len());
        self.pending.drain(..count);
        self.pending_start += count as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_call_is_normal_but_a_silent_microphone_is_reported() {
        assert_eq!(sound_problem(Track::System, true, false), None);
        assert_eq!(sound_problem(Track::Mic, true, true), None);
        assert!(sound_problem(Track::Mic, true, false).unwrap().contains("silence"));
        assert!(sound_problem(Track::Mic, false, false).unwrap().contains("Allow"));
        assert!(sound_problem(Track::System, false, false).unwrap().contains("Allow"));
    }
}
