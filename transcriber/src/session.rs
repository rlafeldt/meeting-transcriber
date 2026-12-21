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

use crate::agreement::Agreement;
use crate::asr::{Job, JobQueue, LazyEngine, Outcome, fits_in};
use crate::capture::{self, Captured};
use crate::config::Config;
use crate::conversation::{Conversation, Relabel};
use crate::loudspeakers::Loudspeakers;
use crate::meeting::{Meetings, Roster};
use crate::resample::Resampler;
use crate::segmenter::{Speech, Tuning, decide};
use crate::store::{self, CallPaths, Header, Line, Status};
use crate::unthrottled::Unthrottled;
use crate::voice::{Turn, TurnReader, cut};
use crate::voices::Voices;
use crate::{RATE, SAMPLE_RATE, Track, rms};

pub const SENTENCE_PADDING: f32 = 0.15;
pub(crate) const ANALYSIS_INTERVAL: Duration = Duration::from_millis(400);
const PREVIEW_INTERVAL: Duration = Duration::from_millis(1000);
const LEVEL_INTERVAL: Duration = Duration::from_millis(150);
const HEADER_FLUSH_INTERVAL: Duration = Duration::from_secs(5);
const SOUND_CHECK_AFTER: Duration = Duration::from_secs(4);
const MEETING_CHECK_INTERVAL: Duration = Duration::from_secs(2);
const REST_PER_TIME_SPENT_READING: u32 = 10;
const LONGEST_REST_BETWEEN_MEETING_CHECKS: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Line { id: String, track: Track, speaker: String, start_s: f32, end_s: f32, text: String, partial: bool },
    Heard { id: String, track: Track, partial: bool, start_s: f32, draft: String, calls: usize, waited_s: f32, busy_s: f32, stopped: bool },
    DraftHeld { id: String, track: Track },
    Speakers { relabels: Vec<Relabel>, unnamed: Vec<String> },
    Level { track: Track, level: f32 },
    Notice { message: String },
}

pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

#[derive(Debug, Clone, serde::Serialize)]
pub struct Summary {
    pub transcript: Option<PathBuf>,
    pub audio: Vec<PathBuf>,
    pub duration_s: f32,
    pub line_count: usize,
    pub unnamed: Vec<String>,
}

struct Shared {
    config: Config,
    paths: CallPaths,
    started: DateTime<Local>,
    t0: Instant,
    conversation: Mutex<Conversation>,
    loudspeakers: Mutex<Loudspeakers>,
    voices_readable: bool,
    sink: Sink,
}

impl Shared {
    fn notice(&self, message: String) {
        (self.sink)(Event::Notice { message });
    }

    fn text(&self, status: Status, duration_s: f32, recorded: &[Track], conversation: &Conversation) -> String {
        let header = Header {
            started: self.started,
            duration_s,
            status,
            paths: &self.paths,
            recorded,
            names_pending: status == Status::Complete && !conversation.unnamed().is_empty(),
        };
        store::render(&header, &conversation.lines())
    }

    fn plain_text(&self, status: Status, duration_s: f32) -> Option<String> {
        store::plain_text(self.started, duration_s, status, &self.conversation.lock().unwrap().lines())
    }

    fn save_live(&self, conversation: &Conversation) {
        let text = self.text(Status::Recording, self.t0.elapsed().as_secs_f32(), &Track::ALL, conversation);
        if let Err(e) = store::write_atomic(&self.paths.live, &text) {
            self.notice(format!("The live transcript could not be updated, so Claude desktop will not see new lines. The call is still being recorded. ({e})"));
        }
    }

    fn announce(&self, relabels: Vec<Relabel>, conversation: &Conversation) {
        (self.sink)(Event::Speakers { relabels, unnamed: conversation.unnamed().to_vec() });
    }

    fn show_preview(&self, job: &Job, text: String) {
        let speaker = self.conversation.lock().unwrap().latest_speaker(job.track);
        (self.sink)(Event::Line {
            id: line_id(job, 0),
            track: job.track,
            speaker,
            start_s: job.start_s,
            end_s: job.start_s + job.samples.len() as f32 / RATE,
            text,
            partial: true,
        });
    }

    fn show_draft(&self, agreement: &mut Agreement, job: &Job, heard: Result<Outcome, String>) -> Outcome {
        match heard {
            Ok(Outcome::Said(text)) => {
                let (shown, _) = agreement.show(job.id, job.start_s, &text);
                self.show_preview(job, shown);
                Outcome::Said(text)
            }
            Ok(Outcome::StoppedForAFinal) => Outcome::StoppedForAFinal,
            Err(e) => {
                self.notice(e);
                Outcome::Said(String::new())
            }
        }
    }

    fn show_turn(&self, job: &Job, n: usize, turn: Turn, speech_s: f32, text: String) {
        let id = line_id(job, n);
        let start_s = job.start_s + turn.speech.start;
        let end_s = job.start_s + turn.speech.end;
        let mut speaker = String::new();
        if !text.is_empty() {
            let mut conversation = self.conversation.lock().unwrap();
            let line = Line { id: id.clone(), track: job.track, start_s, speaker: String::new(), text: text.clone(), speech_s };
            let changes;
            (speaker, changes) = conversation.add(line, turn.print);
            self.save_live(&conversation);
            self.announce(changes, &conversation);
        }
        (self.sink)(Event::Line { id, track: job.track, speaker, start_s, end_s, text, partial: false });
    }

    fn remember_voices(&self, conversation: &Conversation) {
        if !self.voices_readable {
            return;
        }
        if let Err(e) = conversation.voices_learned().save(&self.config.voices_file) {
            self.notice(format!("The voices from this call could not be saved, so its names will not be recognised next time. ({e})"));
        }
    }
}

fn line_id(job: &Job, turn: usize) -> String {
    match turn {
        0 => format!("{}-{}", job.track.file_tag(), job.id),
        _ => format!("{}-{}-{turn}", job.track.file_tag(), job.id),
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
        let unthrottled = Unthrottled::during("Transcribing a call");
        whisper_rs::install_logging_hooks();
        let started = Local::now();
        let paths = CallPaths::new(&config.meetings_dir, started);
        for dir in [config.meetings_dir.as_path(), &config.meetings_dir.join("live"), &paths.recordings] {
            store::private_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: SAMPLE_RATE,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut recordings = Vec::new();
        for track in Track::ALL {
            let path = paths.audio(track);
            let wav = store::private_file(&path)
                .map_err(hound::Error::IoError)
                .and_then(|file| hound::WavWriter::new(BufWriter::new(file), spec))
                .map_err(|e| format!("{}: {e}", path.display()))
                .inspect_err(|_| discard_recordings(&paths))?;
            recordings.push((track, wav));
        }
        let saved_voices = Voices::load(&config.voices_file);
        let voices_readable = saved_voices.is_ok();
        if let Err(e) = &saved_voices {
            sink(Event::Notice { message: format!("Saved voices could not be read, so nobody is recognised on this call: {e}") });
        }
        let conversation = Conversation::new(&config.my_name, &config.other_name, saved_voices.unwrap_or_default());
        let shared = Arc::new(Shared {
            config,
            paths,
            started,
            t0: Instant::now(),
            conversation: Mutex::new(conversation),
            loudspeakers: Mutex::default(),
            voices_readable,
            sink,
        });
        let empty = shared.text(Status::Recording, 0.0, &Track::ALL, &shared.conversation.lock().unwrap());
        store::write_atomic(&shared.paths.live, &empty)
            .map_err(|e| format!("{}: {e}", shared.paths.live.display()))
            .inspect_err(|_| discard_recordings(&shared.paths))?;

        let stop = Arc::new(AtomicBool::new(false));
        let queue = Arc::new(JobQueue::default());
        let mut threads = Vec::new();
        for (track, wav) in recordings {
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
        if matches!(input, Input::Devices) {
            let (shared, stop) = (shared.clone(), stop.clone());
            threads.push(
                std::thread::Builder::new()
                    .name("meeting-names".into())
                    .spawn(move || follow_meeting(shared, stop))
                    .expect("meeting names thread"),
            );
        }
        let transcribing = {
            let (shared, queue) = (shared.clone(), queue.clone());
            std::thread::Builder::new()
                .name("transcribe".into())
                .spawn(move || {
                    transcribe(shared, queue, engine);
                    drop(unthrottled);
                })
                .expect("transcribe thread")
        };
        Ok(Self { stop, queue, shared, threads, transcribing: Some(transcribing) })
    }

    pub fn lines(&self) -> Vec<Line> {
        self.shared.conversation.lock().unwrap().lines().into_iter().cloned().collect()
    }

    pub fn known_names(&self) -> Vec<String> {
        self.shared.conversation.lock().unwrap().known_names()
    }

    pub fn rename(&self, line_id: &str, to: &str) {
        let mut conversation = self.shared.conversation.lock().unwrap();
        let changes = conversation.rename(line_id, to);
        self.shared.save_live(&conversation);
        self.shared.announce(changes, &conversation);
    }

    pub fn plain_text(&self) -> Option<String> {
        self.shared.plain_text(Status::Recording, self.elapsed_s())
    }

    pub fn elapsed_s(&self) -> f32 {
        self.shared.t0.elapsed().as_secs_f32()
    }

    pub fn stop(mut self) -> Result<RecordedCall, String> {
        let duration_s = self.elapsed_s();
        self.wind_down();
        let recorded = Track::ALL.into_iter().filter(|t| keep_if_recorded(&self.shared.paths.audio(*t))).collect();
        let mut call = RecordedCall { shared: self.shared.clone(), duration_s, recorded, saved_text: None };
        call.save()?;
        let _ = std::fs::remove_file(&self.shared.paths.live);
        Ok(call)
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

pub struct RecordedCall {
    shared: Arc<Shared>,
    duration_s: f32,
    recorded: Vec<Track>,
    saved_text: Option<String>,
}

impl RecordedCall {
    pub fn summary(&self) -> Summary {
        let conversation = self.shared.conversation.lock().unwrap();
        Summary {
            transcript: self.saved_text.is_some().then(|| self.shared.paths.transcript.clone()),
            audio: self.recorded.iter().map(|t| self.shared.paths.audio(*t)).collect(),
            duration_s: self.duration_s,
            line_count: conversation.len(),
            unnamed: conversation.unnamed().to_vec(),
        }
    }

    pub fn known_names(&self) -> Vec<String> {
        self.shared.conversation.lock().unwrap().known_names()
    }

    pub fn plain_text(&self) -> Option<String> {
        self.shared.plain_text(Status::Complete, self.duration_s)
    }

    pub fn rename(&mut self, line_id: &str, to: &str) -> Result<(), String> {
        let on_disk = std::fs::read_to_string(&self.shared.paths.transcript).ok();
        if on_disk != self.saved_text {
            return Err("The transcript file was changed or moved, so the name was not saved there. Edit the file directly.".into());
        }
        let shared = self.shared.clone();
        let mut conversation = shared.conversation.lock().unwrap();
        let mut renamed = conversation.clone();
        let changes = renamed.rename(line_id, to);
        self.write(&renamed).map_err(|e| format!("The name was not saved: {e}"))?;
        *conversation = renamed;
        shared.announce(changes, &conversation);
        Ok(())
    }

    fn save(&mut self) -> Result<(), String> {
        let shared = self.shared.clone();
        let conversation = shared.conversation.lock().unwrap();
        self.write(&conversation)
    }

    fn write(&mut self, conversation: &Conversation) -> Result<(), String> {
        if conversation.is_empty() {
            return Ok(());
        }
        let path = &self.shared.paths.transcript;
        let text = self.shared.text(Status::Complete, self.duration_s, &self.recorded, conversation);
        store::write_atomic(path, &text).map_err(|e| format!("{}: {e}", path.display()))?;
        self.saved_text = Some(text);
        self.shared.remember_voices(conversation);
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.wind_down();
    }
}

fn transcribe(shared: Arc<Shared>, queue: Arc<JobQueue>, engine: Arc<LazyEngine>) {
    let mut transcriber = match engine.get().and_then(|e| e.transcriber(&shared.config, queue.final_waiting())) {
        Ok(transcriber) => Some(transcriber),
        Err(e) => {
            shared.notice(format!("{e} Audio is still being recorded."));
            None
        }
    };
    let mut agreements: [Agreement; 2] = Default::default();
    let mut reader = TurnReader::load(&shared.config.turn_model, &shared.config.voice_model)
        .map_err(|e| shared.notice(format!("Speakers are not told apart: {e}")))
        .ok();
    while let Some(job) = queue.next() {
        let Some(transcriber) = transcriber.as_mut() else { continue };
        let began = Instant::now();
        let mut calls = 0;
        let mut draft = Outcome::Said(String::new());
        let stoppable = stoppable(&job, &agreements[job.track.index()]);
        let mut hear = |samples: &[f32], speech_s: f32| {
            calls += 1;
            Ok::<_, String>(match transcriber.hear(samples, job.track, job.partial, stoppable)? {
                Outcome::Said(text) if !fits_in(&text, speech_s) => {
                    if !job.partial {
                        transcriber.forget_last_line();
                    }
                    Outcome::Said(String::new())
                }
                outcome => outcome,
            })
        };
        if job.partial {
            draft = shared.show_draft(&mut agreements[job.track.index()], &job, hear(&job.samples, job.speech_s));
        } else {
            for (n, turn) in turns_in(&job, reader.as_mut(), &shared).into_iter().enumerate() {
                let speech_s = (turn.speech.end - turn.speech.start).min(job.speech_s);
                match hear(cut(&job.samples, turn.speech), speech_s) {
                    Ok(Outcome::Said(text)) => shared.show_turn(&job, n, turn, speech_s, text),
                    Ok(Outcome::StoppedForAFinal) => unreachable!("only drafts are stopped for a final"),
                    Err(e) => shared.notice(e),
                }
            }
        }
        let stopped = draft == Outcome::StoppedForAFinal;
        let draft = match draft {
            Outcome::Said(text) => text,
            Outcome::StoppedForAFinal => String::new(),
        };
        (shared.sink)(Event::Heard {
            id: line_id(&job, 0),
            track: job.track,
            partial: job.partial,
            start_s: job.start_s,
            draft,
            calls,
            waited_s: began.duration_since(job.asked).as_secs_f32(),
            busy_s: began.elapsed().as_secs_f32(),
            stopped,
        });
    }
}

fn stoppable(job: &Job, agreement: &Agreement) -> bool {
    job.partial && agreement.shows_text(job.id, job.start_s)
}

fn follow_meeting(shared: Arc<Shared>, stop: Arc<AtomicBool>) {
    let mut roster = Roster::default();
    let mut meetings = Meetings::default();
    let mut due = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if Instant::now() >= due {
            let asked = Instant::now();
            let reading = meetings.read(&shared.config.my_name);
            due = Instant::now() + (asked.elapsed() * REST_PER_TIME_SPENT_READING).clamp(MEETING_CHECK_INTERVAL, LONGEST_REST_BETWEEN_MEETING_CHECKS);
            if let Some(reading) = reading
                && roster.saw(&reading)
            {
                let mut conversation = shared.conversation.lock().unwrap();
                let changes = conversation.in_meeting(roster.names(), roster.only_other());
                if !changes.is_empty() {
                    shared.save_live(&conversation);
                    shared.announce(changes, &conversation);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn turns_in(job: &Job, reader: Option<&mut TurnReader>, shared: &Shared) -> Vec<Turn> {
    let whole = Turn { speech: Speech { start: 0.0, end: job.samples.len() as f32 / RATE }, print: None };
    let Some(reader) = reader else { return vec![whole] };
    reader.read(&job.samples).unwrap_or_else(|e| {
        shared.notice(e);
        vec![whole]
    })
}

fn discard_recordings(paths: &CallPaths) {
    for track in Track::ALL {
        let _ = std::fs::remove_file(paths.audio(track));
    }
}

fn keep_if_recorded(wav: &Path) -> bool {
    let recorded = capture::wav_seconds(wav).is_ok_and(|seconds| seconds > 0.0);
    if !recorded {
        let _ = std::fs::remove_file(wav);
    }
    recorded
}

fn preview_due(last: Option<(u64, Instant)>, line: u64, now: Instant) -> bool {
    last.is_none_or(|(previewed, at)| previewed != line || now.duration_since(at) >= PREVIEW_INTERVAL)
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
    last_preview: Option<(u64, Instant)>,
    last_held: Option<(u64, Instant)>,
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
            last_preview: None,
            last_held: None,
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
                    self.shared.loudspeakers.lock().unwrap().restarted();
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
            self.shared.notice(format!("The recording of {} was not closed properly and may be cut short. ({e})", self.track.in_words()));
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
                self.shared.notice(format!(
                    "Speech detection could not start, so there is no text for {}. Audio is still being recorded. Check the file {}. ({e})",
                    self.track.in_words(),
                    path
                ));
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
            let level = rms(&resampled);
            (self.shared.sink)(Event::Level { track: self.track, level });
        }
    }

    fn write(&mut self, samples: &[f32]) {
        self.written += samples.len() as u64;
        self.shared.loudspeakers.lock().unwrap().hear(self.track, samples);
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
            self.shared.notice(format!("The recording of {} stopped, so the rest of it will be missing. Check the free disk space. ({e})", self.track.in_words()));
        }
    }

    fn analyse(&mut self) {
        if self.last_analysis.elapsed() < ANALYSIS_INTERVAL || self.pending.len() == self.analysed {
            return;
        }
        self.last_analysis = Instant::now();
        let heard = self.heard();
        let buffered = heard.len() as f32 / RATE;
        let speech = self.detect(&heard);
        let tuning = Tuning::default();
        let decision = decide(&speech, buffered, &tuning);
        let draft_held = decision.ongoing_from.is_none()
            && decide(&speech, buffered, &Tuning { open_segment_gap: f32::INFINITY, ..tuning }).ongoing_from.is_some();
        self.submit_finished(&heard, &decision.finalize);
        let due = preview_due(self.last_preview, self.next_id, Instant::now());
        if let Some(from) = decision.ongoing_from
            && due
        {
            self.last_preview = Some((self.next_id, Instant::now()));
            self.submit(&heard, from, buffered, true);
        } else if draft_held && preview_due([self.last_preview, self.last_held].into_iter().flatten().max_by_key(|(_, at)| *at), self.next_id, Instant::now()) {
            self.last_held = Some((self.next_id, Instant::now()));
            (self.shared.sink)(Event::DraftHeld { id: format!("{}-{}", self.track.file_tag(), self.next_id), track: self.track });
        }
        self.drop_front((decision.drop_before * RATE) as usize);
        self.analysed = self.pending.len();
    }

    fn finish_pending(&mut self) {
        let heard = self.heard();
        let speech = self.detect(&heard);
        self.submit_finished(&heard, &decide(&speech, heard.len() as f32 / RATE, &Tuning::nothing_more_will_come()).finalize);
        self.drop_front(self.pending.len());
        self.analysed = 0;
    }

    fn heard(&self) -> Vec<f32> {
        let mut heard = self.pending.clone();
        if self.track == Track::Mic {
            self.shared.loudspeakers.lock().unwrap().leave_out(&mut heard, self.pending_start);
        }
        heard
    }

    fn detect(&mut self, heard: &[f32]) -> Vec<Speech> {
        let Some(vad) = self.vad.as_mut() else { return Vec::new() };
        if heard.len() < SAMPLE_RATE as usize / 4 {
            return Vec::new();
        }
        let mut params = WhisperVadParams::new();
        params.set_min_silence_duration(400);
        params.set_max_speech_duration(12.0);
        params.set_speech_pad(100);
        match vad.segments_from_samples(params, heard) {
            Ok(segments) => {
                let buffered = heard.len() as f32 / RATE;
                segments.map(|s| Speech { start: s.start / 100.0, end: (s.end / 100.0).min(buffered) }).collect()
            }
            Err(_) => Vec::new(),
        }
    }

    fn submit_finished(&mut self, heard: &[f32], sentences: &[Speech]) {
        for sentence in sentences {
            self.submit(heard, sentence.start, sentence.end, false);
            self.next_id += 1;
        }
    }

    fn submit(&self, heard: &[f32], start: f32, end: f32, partial: bool) {
        let from = ((start - SENTENCE_PADDING).max(0.0) * RATE) as usize;
        let to = (((end + SENTENCE_PADDING) * RATE) as usize).min(heard.len());
        if to <= from {
            return;
        }
        self.queue.push(Job {
            track: self.track,
            id: self.next_id,
            start_s: (self.pending_start + from as u64) as f32 / RATE,
            speech_s: end - start,
            samples: heard[from..to].to_vec(),
            partial,
            asked: Instant::now(),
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

    #[test]
    fn a_new_sentence_gets_its_first_preview_without_waiting_for_the_last_ones_timer() {
        let shown = Instant::now();
        assert!(!preview_due(Some((3, shown)), 3, shown + PREVIEW_INTERVAL / 2));
        assert!(preview_due(Some((3, shown)), 3, shown + PREVIEW_INTERVAL));
        assert!(preview_due(Some((3, shown)), 4, shown + PREVIEW_INTERVAL / 2));
        assert!(preview_due(None, 1, shown));
    }

    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn shared(folder: &Folder, conversation: Conversation, sink: Sink) -> Shared {
        let config = Config {
            my_name: "Me".into(),
            meetings_dir: folder.0.clone(),
            voices_file: folder.0.join("voices.json"),
            ..Config::default()
        };
        let started = Local::now();
        Shared {
            paths: CallPaths::new(&config.meetings_dir, started),
            config,
            started,
            t0: Instant::now(),
            conversation: Mutex::new(conversation),
            loudspeakers: Mutex::default(),
            voices_readable: true,
            sink,
        }
    }

    fn recorded_call(folder: &Folder) -> RecordedCall {
        let mut conversation = Conversation::new("Me", "Other side", Voices::default());
        conversation.add(Line { speech_s: 9.0, ..said("system-1", Track::System, 1.0, "Bom dia.") }, Some(vec![1.0, 0.0]));
        let shared = shared(folder, conversation, Arc::new(|_| {}));
        let mut call = RecordedCall { shared: Arc::new(shared), duration_s: 10.0, recorded: Vec::new(), saved_text: None };
        call.save().unwrap();
        call
    }

    fn said(id: &str, track: Track, start_s: f32, text: &str) -> Line {
        Line { id: id.into(), track, start_s, speaker: String::new(), text: text.into(), speech_s: 5.0 }
    }

    fn call_between_me_and_one_other(folder: &Folder) -> Shared {
        let mut conversation = Conversation::new("Ana Lima", "Other side", Voices::default());
        conversation.add(said("mic-1", Track::Mic, 0.0, "Bom dia."), Some(vec![0.0, 1.0]));
        conversation.add(said("system-1", Track::System, 65.0, "Good morning."), Some(vec![1.0, 0.0]));
        let started = chrono::TimeZone::with_ymd_and_hms(&Local, 2026, 3, 9, 14, 5, 7).unwrap();
        Shared { started, ..shared(folder, conversation, Arc::new(|_| {})) }
    }

    fn in_progress(shared: Shared) -> Session {
        Session { stop: Arc::default(), queue: Arc::default(), shared: Arc::new(shared), threads: Vec::new(), transcribing: None }
    }

    fn ended(shared: Shared) -> RecordedCall {
        RecordedCall { shared: Arc::new(shared), duration_s: 754.0, recorded: Track::ALL.to_vec(), saved_text: None }
    }

    fn assert_other_side_is_copied_as_rui(text: &str) {
        assert!(text.contains("\nSpeakers: Ana Lima; Rui Sá\n") && text.contains("\n[01:05] Rui Sá: Good morning.\n"));
        assert!(!text.contains("Other side"));
    }

    #[test]
    fn a_finished_call_is_copied_whole_without_front_matter_or_audio_paths() {
        let folder = folder("copy-finished");
        assert_eq!(
            ended(call_between_me_and_one_other(&folder)).plain_text().unwrap(),
            "Call 2026-03-09 14:05\nDuration: 12:34\nSpeakers: Ana Lima; Other side\n\n[00:00] Ana Lima: Bom dia.\n[01:05] Other side: Good morning.\n"
        );
    }

    #[test]
    fn a_call_in_progress_is_copied_up_to_now_and_says_it_is_not_over() {
        let folder = folder("copy-in-progress");
        let mut shared = call_between_me_and_one_other(&folder);
        shared.t0 = Instant::now() - Duration::from_secs(90);
        assert_eq!(
            in_progress(shared).plain_text().unwrap(),
            "Call 2026-03-09 14:05\nDuration so far: 01:30\nSpeakers: Ana Lima; Other side\n\n[00:00] Ana Lima: Bom dia.\n[01:05] Other side: Good morning.\n"
        );
    }

    #[test]
    fn a_speaker_renamed_during_the_call_is_copied_under_the_new_name() {
        let folder = folder("copy-renamed-during");
        let session = in_progress(call_between_me_and_one_other(&folder));
        session.rename("system-1", "Rui Sá");
        assert_other_side_is_copied_as_rui(&session.plain_text().unwrap());
    }

    #[test]
    fn a_speaker_renamed_after_the_call_is_copied_under_the_new_name() {
        let folder = folder("copy-renamed-after");
        let mut call = ended(call_between_me_and_one_other(&folder));
        call.save().unwrap();
        call.rename("system-1", "Rui Sá").unwrap();
        assert_other_side_is_copied_as_rui(&call.plain_text().unwrap());
    }

    #[test]
    fn a_sentence_still_being_spoken_is_not_copied() {
        let folder = folder("copy-draft");
        let session = in_progress(call_between_me_and_one_other(&folder));
        session.shared.show_draft(&mut Agreement::default(), &draft_job(), Ok(Outcome::Said("Half a sentence".into())));
        assert!(!session.plain_text().unwrap().contains("Half a sentence"));
    }

    #[test]
    fn a_call_where_nobody_has_spoken_gives_nothing_to_copy() {
        let folder = folder("copy-empty");
        let nobody = || shared(&folder, Conversation::new("Ana Lima", "Other side", Voices::default()), Arc::new(|_| {}));
        assert_eq!(in_progress(nobody()).plain_text(), None);
        assert_eq!(ended(nobody()).plain_text(), None);
    }

    fn folder(tag: &str) -> Folder {
        Folder(std::env::temp_dir().join(format!("transcriber-session-{tag}-{}", std::process::id())))
    }

    fn drafts_shown_to(events: Arc<Mutex<Vec<Event>>>) -> Shared {
        let conversation = Conversation::new("Me", "Other side", Voices::default());
        shared(&folder("drafts"), conversation, Arc::new(move |event| events.lock().unwrap().push(event)))
    }

    fn draft_job() -> Job {
        Job { track: Track::System, id: 1, start_s: 1.0, speech_s: 2.0, samples: vec![0.0; 32_000], partial: true, asked: Instant::now() }
    }

    #[test]
    fn a_draft_stopped_for_a_final_shows_nothing_and_leaves_the_settled_words_as_they_were() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let shared = drafts_shown_to(events.clone());
        let mut agreement = Agreement::default();
        for text in ["Bom dia Ana", "Bom dia Ana Lima"] {
            shared.show_draft(&mut agreement, &draft_job(), Ok(Outcome::Said(text.into())));
        }
        let (settled, shown) = (format!("{agreement:?}"), events.lock().unwrap().len());
        assert_eq!(shared.show_draft(&mut agreement, &draft_job(), Ok(Outcome::StoppedForAFinal)), Outcome::StoppedForAFinal);
        assert_eq!(format!("{agreement:?}"), settled);
        assert_eq!(events.lock().unwrap().len(), shown);
    }

    fn draft_of(id: u64, start_s: f32) -> Job {
        Job { id, start_s, ..draft_job() }
    }

    #[test]
    fn a_draft_becomes_stoppable_only_once_its_line_shows_text() {
        let shared = drafts_shown_to(Arc::new(Mutex::new(Vec::new())));
        let mut agreement = Agreement::default();
        assert!(!stoppable(&draft_of(1, 1.0), &agreement));
        shared.show_draft(&mut agreement, &draft_of(1, 1.0), Ok(Outcome::Said("Bom dia".into())));
        assert!(stoppable(&draft_of(1, 1.0), &agreement));
    }

    #[test]
    fn a_new_lines_first_draft_is_again_not_stopped() {
        let shared = drafts_shown_to(Arc::new(Mutex::new(Vec::new())));
        let mut agreement = Agreement::default();
        shared.show_draft(&mut agreement, &draft_of(1, 1.0), Ok(Outcome::Said("Bom dia".into())));
        assert!(!stoppable(&draft_of(2, 4.0), &agreement));
        assert!(!stoppable(&draft_of(1, 2.0), &agreement));
    }

    #[test]
    fn a_first_draft_that_came_back_empty_leaves_the_next_one_unstoppable_too() {
        let shared = drafts_shown_to(Arc::new(Mutex::new(Vec::new())));
        let mut agreement = Agreement::default();
        shared.show_draft(&mut agreement, &draft_of(1, 1.0), Ok(Outcome::Said(String::new())));
        assert!(!stoppable(&draft_of(1, 1.0), &agreement));
        shared.show_draft(&mut agreement, &draft_of(1, 1.0), Ok(Outcome::Said(String::new())));
        assert!(!stoppable(&draft_of(1, 1.0), &agreement));
    }

    #[test]
    fn an_empty_draft_that_clears_its_line_makes_the_next_draft_unstoppable_again() {
        let shared = drafts_shown_to(Arc::new(Mutex::new(Vec::new())));
        let mut agreement = Agreement::default();
        shared.show_draft(&mut agreement, &draft_of(1, 1.0), Ok(Outcome::Said("Bom dia".into())));
        shared.show_draft(&mut agreement, &draft_of(1, 1.0), Ok(Outcome::Said(String::new())));
        assert!(!stoppable(&draft_of(1, 1.0), &agreement));
    }

    #[test]
    fn an_empty_draft_after_settled_words_leaves_them_on_screen_and_the_next_draft_stoppable() {
        let shared = drafts_shown_to(Arc::new(Mutex::new(Vec::new())));
        let mut agreement = Agreement::default();
        for text in ["Bom dia Ana", "Bom dia Ana Lima", ""] {
            shared.show_draft(&mut agreement, &draft_of(1, 1.0), Ok(Outcome::Said(text.into())));
        }
        assert!(stoppable(&draft_of(1, 1.0), &agreement));
    }

    #[test]
    fn a_final_is_never_stopped() {
        let shared = drafts_shown_to(Arc::new(Mutex::new(Vec::new())));
        let mut agreement = Agreement::default();
        shared.show_draft(&mut agreement, &draft_of(1, 1.0), Ok(Outcome::Said("Bom dia".into())));
        assert!(!stoppable(&Job { partial: false, ..draft_of(1, 1.0) }, &agreement));
    }

    #[test]
    fn a_stopped_draft_never_reaches_the_person_as_an_error_but_a_failed_one_does() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let shared = drafts_shown_to(events.clone());
        let notices = || events.lock().unwrap().iter().filter(|event| matches!(event, Event::Notice { .. })).count();
        shared.show_draft(&mut Agreement::default(), &draft_job(), Ok(Outcome::StoppedForAFinal));
        assert_eq!(notices(), 0);
        shared.show_draft(&mut Agreement::default(), &draft_job(), Err("One sentence was skipped.".into()));
        assert_eq!(notices(), 1);
    }

    #[test]
    fn the_recording_keeps_the_sound_the_text_leaves_out() {
        use crate::loudspeakers::tests::{ANALYSIS_STEP, played_back, talk};
        let folder = folder("recording-keeps-echo");
        store::private_dir(&folder.0).unwrap();
        let shared = Arc::new(shared(&folder, Conversation::new("Me", "Other side", Voices::default()), Arc::new(|_| {})));
        let spec = hound::WavSpec { channels: 1, sample_rate: SAMPLE_RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let recording = folder.0.join("mic.wav");
        let wav = hound::WavWriter::create(&recording, spec).unwrap();
        let mut mic = TrackWorker::new(Track::Mic, shared.clone(), Arc::default(), wav, Arc::default());
        let call = talk(30.0, 1, 0.05);
        shared.loudspeakers.lock().unwrap().hear(Track::System, &call);
        for chunk in played_back(&call, 17.0, 0.3).chunks(ANALYSIS_STEP) {
            mic.take(chunk, SAMPLE_RATE, shared.t0);
        }
        let heard = mic.heard();
        mic.wav.take().unwrap().finalize().unwrap();
        let recorded: Vec<i16> = hound::WavReader::open(&recording).unwrap().samples::<i16>().map(Result::unwrap).collect();
        assert_eq!(recorded, mic.pending.iter().map(|x| (x.clamp(-1.0, 1.0) * 32767.0) as i16).collect::<Vec<_>>());
        let left_out = (0..heard.len()).filter(|i| heard[*i] == 0.0 && recorded[*i] != 0).count();
        assert!(left_out as f32 > 0.3 * heard.len() as f32);
    }

    #[test]
    fn naming_the_only_unnamed_speaker_updates_the_file_and_remembers_the_voice() {
        let folder = folder("name");
        let mut call = recorded_call(&folder);
        let saved = |call: &RecordedCall| std::fs::read_to_string(&call.shared.paths.transcript).unwrap();
        assert!(saved(&call).contains(meeting_router::NAMES_PENDING));
        call.rename("system-1", "Ana").unwrap();
        assert!(saved(&call).contains("] Ana: Bom dia."));
        assert!(!saved(&call).contains(meeting_router::NAMES_PENDING));
        assert_eq!(Voices::load(&folder.0.join("voices.json")).unwrap().names(), ["Ana"]);
    }

    #[test]
    fn a_rename_that_cannot_be_saved_leaves_the_old_name_in_the_copy_the_file_and_the_voices_until_it_can() {
        let folder = folder("rename-not-saved");
        let mut call = recorded_call(&folder);
        let saved = |call: &RecordedCall| std::fs::read_to_string(&call.shared.paths.transcript).unwrap();
        let (copied_before, saved_before) = (call.plain_text(), saved(&call));
        let only_readable = |mode| std::fs::set_permissions(&folder.0, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
        only_readable(0o500);
        assert!(call.rename("system-1", "Ana").unwrap_err().starts_with("The name was not saved: "));
        assert_eq!(saved(&call), saved_before);
        assert_eq!(call.plain_text(), copied_before);
        assert_eq!(call.summary().unnamed, ["Other side"]);
        assert!(Voices::load(&folder.0.join("voices.json")).unwrap().names().is_empty());
        only_readable(0o700);
        call.rename("system-1", "Ana").unwrap();
        assert!(saved(&call).contains("] Ana: Bom dia.") && call.plain_text().unwrap().contains("] Ana: Bom dia."));
    }

    #[test]
    fn naming_never_overwrites_a_transcript_edited_by_hand() {
        let folder = folder("edited");
        let mut call = recorded_call(&folder);
        std::fs::write(&call.shared.paths.transcript, "my notes").unwrap();
        assert!(call.rename("system-1", "Ana").is_err());
        assert_eq!(std::fs::read_to_string(&call.shared.paths.transcript).unwrap(), "my notes");
    }
}
