use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, OnceLock};

use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
};

use crate::{SAMPLE_RATE, Track, config::Config};

const SHORTEST_INPUT: usize = (SAMPLE_RATE as usize * 11) / 10;
const THREADS: usize = 4;
const LANGUAGE_NEEDS_SAMPLES: usize = (SAMPLE_RATE as usize * 3) / 2;
const INVENTED_ON_SILENCE: f32 = 0.6;
const MOST_CHARS_PER_SECOND: f32 = 30.0;
const CHARS_FOR_A_BLIP: f32 = 20.0;

pub struct Engine {
    ctx: WhisperContext,
}

impl Engine {
    pub fn load(model: &Path) -> Result<Self, String> {
        whisper_rs::install_logging_hooks();
        if !model.exists() {
            return Err(format!("speech model not found at {}", model.display()));
        }
        let path = model.to_str().ok_or("speech model path is not valid UTF-8")?;
        let mut params = WhisperContextParameters::default();
        params.use_gpu(true);
        params.flash_attn(true);
        WhisperContext::new_with_params(path, params)
            .map(|ctx| Self { ctx })
            .map_err(|e| format!("could not load the speech model: {e}"))
    }

    pub fn transcriber(&self, config: &Config) -> Result<Transcriber, String> {
        let state = self.ctx.create_state().map_err(|e| format!("speech model state: {e}"))?;
        Ok(Transcriber { state, languages: config.languages.clone() })
    }
}

pub struct LazyEngine {
    model: PathBuf,
    cell: OnceLock<Result<Engine, String>>,
}

impl LazyEngine {
    pub fn new(model: PathBuf) -> Self {
        Self { model, cell: OnceLock::new() }
    }

    pub fn get(&self) -> Result<&Engine, String> {
        self.cell.get_or_init(|| Engine::load(&self.model)).as_ref().map_err(Clone::clone)
    }

    pub fn is_loaded(&self) -> bool {
        self.cell.get().is_some()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Heard {
    pub text: String,
    pub language: String,
}

pub struct Transcriber {
    state: WhisperState,
    languages: Vec<String>,
}

impl Transcriber {
    pub fn hear(
        &mut self,
        samples: &[f32],
        track_language: Option<&str>,
        preview: bool,
    ) -> Result<Heard, String> {
        let mut padded;
        let audio = if samples.len() < SHORTEST_INPUT {
            padded = samples.to_vec();
            padded.resize(SHORTEST_INPUT, 0.0);
            &padded[..]
        } else {
            samples
        };
        let too_short_to_identify = samples.len() < LANGUAGE_NEEDS_SAMPLES;
        let language = match (self.languages.as_slice(), track_language) {
            ([only], _) => only.clone(),
            (_, Some(known)) if preview || too_short_to_identify => known.to_string(),
            _ => self.identify(audio)?,
        };
        self.run(audio, &language)
    }

    fn identify(&mut self, audio: &[f32]) -> Result<String, String> {
        self.state
            .pcm_to_mel(audio, THREADS)
            .and_then(|_| self.state.lang_detect(0, THREADS))
            .map(|(_, likelihood)| {
                let score = |language: &String| {
                    whisper_rs::get_lang_id(language)
                        .and_then(|id| likelihood.get(id as usize).copied())
                        .unwrap_or(0.0)
                };
                self.languages
                    .iter()
                    .max_by(|a, b| score(a).total_cmp(&score(b)))
                    .cloned()
                    .unwrap_or_else(|| "auto".into())
            })
            .map_err(|e| format!("language identification failed: {e}"))
    }

    fn run(&mut self, audio: &[f32], language: &str) -> Result<Heard, String> {
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(Some(language));
        params.set_no_context(true);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        self.state.full(params, audio).map_err(|e| format!("transcription failed: {e}"))?;
        let mut text = String::new();
        for segment in self.state.as_iter() {
            if segment.no_speech_probability() > INVENTED_ON_SILENCE {
                continue;
            }
            text.push_str(&segment.to_str_lossy().map_err(|e| format!("transcription text: {e}"))?);
        }
        Ok(Heard { text: text.trim().to_string(), language: language.to_string() })
    }
}

pub fn fits_in(text: &str, speech_s: f32) -> bool {
    text.chars().count() as f32 <= speech_s * MOST_CHARS_PER_SECOND + CHARS_FOR_A_BLIP
}

#[derive(Debug)]
pub struct Job {
    pub track: Track,
    pub id: u64,
    pub start_s: f32,
    pub speech_s: f32,
    pub samples: Vec<f32>,
    pub partial: bool,
}

#[derive(Default)]
struct Waiting {
    finals: VecDeque<Job>,
    previews: [Option<Job>; 2],
    closed: bool,
}

#[derive(Default)]
pub struct JobQueue {
    waiting: Mutex<Waiting>,
    wake: Condvar,
}

impl JobQueue {
    pub fn push(&self, job: Job) {
        let mut waiting = self.waiting.lock().unwrap();
        let slot = job.track.index();
        if job.partial {
            waiting.previews[slot] = Some(job);
        } else {
            waiting.previews[slot] = None;
            waiting.finals.push_back(job);
        }
        self.wake.notify_one();
    }

    pub fn close(&self) {
        self.waiting.lock().unwrap().closed = true;
        self.wake.notify_all();
    }

    pub fn next(&self) -> Option<Job> {
        let mut waiting = self.waiting.lock().unwrap();
        loop {
            if let Some(job) = waiting.finals.pop_front() {
                return Some(job);
            }
            if waiting.closed {
                return None;
            }
            if let Some(job) = waiting.previews.iter_mut().find_map(Option::take) {
                return Some(job);
            }
            waiting = self.wake.wait(waiting).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(track: Track, id: u64, partial: bool) -> Job {
        Job { track, id, start_s: 0.0, speech_s: 0.0, samples: Vec::new(), partial }
    }

    fn order(queue: &JobQueue) -> Vec<(Track, u64, bool)> {
        std::iter::from_fn(|| queue.next()).map(|j| (j.track, j.id, j.partial)).collect()
    }

    #[test]
    fn a_sentence_cannot_come_out_of_a_blip() {
        assert!(fits_in("Oi, tudo bem?", 0.3));
        assert!(fits_in("Vamos começar pela planilha de custos.", 2.5));
        assert!(!fits_in("bom dia, podemos começar a reunião agora?", 0.34));
    }

    #[test]
    fn finished_sentences_go_before_previews() {
        let queue = JobQueue::default();
        queue.push(job(Track::System, 1, true));
        queue.push(job(Track::Mic, 1, false));
        assert_eq!(queue.next().map(|j| (j.track, j.partial)), Some((Track::Mic, false)));
        assert_eq!(queue.next().map(|j| (j.track, j.partial)), Some((Track::System, true)));
    }

    #[test]
    fn a_newer_preview_replaces_the_waiting_one() {
        let queue = JobQueue::default();
        queue.push(job(Track::Mic, 1, true));
        queue.push(job(Track::Mic, 2, true));
        assert_eq!(queue.next().map(|j| j.id), Some(2));
    }

    #[test]
    fn a_finished_sentence_cancels_its_track_preview() {
        let queue = JobQueue::default();
        queue.push(job(Track::Mic, 1, true));
        queue.push(job(Track::Mic, 1, false));
        queue.close();
        assert_eq!(order(&queue), [(Track::Mic, 1, false)]);
    }

    #[test]
    fn closing_still_delivers_finished_sentences_but_drops_previews() {
        let queue = JobQueue::default();
        queue.push(job(Track::Mic, 1, false));
        queue.push(job(Track::System, 4, false));
        queue.push(job(Track::System, 5, true));
        queue.close();
        assert_eq!(order(&queue), [(Track::Mic, 1, false), (Track::System, 4, false)]);
    }
}
