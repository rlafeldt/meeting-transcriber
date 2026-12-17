use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, OnceLock};

use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
};

use crate::language::{CallLanguage, LineLanguages};
use crate::{RATE, SAMPLE_RATE, Track, config::Config};

const SHORTEST_INPUT: usize = (SAMPLE_RATE as usize * 11) / 10;
const THREADS: usize = 4;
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
            return Err(format!(
                "The speech model is missing at {}. Download it as the README's Install section shows.",
                model.display()
            ));
        }
        let path = model.to_str().ok_or("The speech model's path is not valid UTF-8.")?;
        let mut params = WhisperContextParameters::default();
        params.use_gpu(true);
        params.flash_attn(true);
        WhisperContext::new_with_params(path, params)
            .map(|ctx| Self { ctx })
            .map_err(|e| format!("The speech model could not be loaded ({e})."))
    }

    pub fn transcriber(&self, config: &Config) -> Result<Transcriber, String> {
        let state = self.ctx.create_state().map_err(|e| format!("The speech model could not start ({e})."))?;
        Ok(Transcriber {
            state,
            languages: config.languages.clone(),
            call_language: CallLanguage::new(config.languages.len()),
            previewed_lines: LineLanguages::default(),
        })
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

    pub fn loaded(&self) -> Option<bool> {
        self.cell.get().map(Result::is_ok)
    }
}

pub struct Transcriber {
    state: WhisperState,
    languages: Vec<String>,
    call_language: CallLanguage,
    previewed_lines: LineLanguages,
}

impl Transcriber {
    pub fn hear(&mut self, samples: &[f32], preview_of: Option<(Track, u64)>) -> Result<String, String> {
        let mut padded;
        let audio = if samples.len() < SHORTEST_INPUT {
            padded = samples.to_vec();
            padded.resize(SHORTEST_INPUT, 0.0);
            &padded[..]
        } else {
            samples
        };
        let speech_s = samples.len() as f32 / RATE;
        let chosen = match preview_of {
            _ if self.languages.len() == 1 => 0,
            Some((track, line)) => match self.previewed_lines.kept(track, line) {
                Some(language) => language,
                None => {
                    let sounds_like = self.sounds_like(audio)?;
                    let language = self.call_language.choose(&sounds_like, speech_s, true);
                    self.previewed_lines.heard(track, line, language, speech_s);
                    language
                }
            },
            None => {
                let sounds_like = self.sounds_like(audio)?;
                self.call_language.choose(&sounds_like, speech_s, false)
            }
        };
        let language = self.languages[chosen].clone();
        self.run(audio, &language)
    }

    fn sounds_like(&mut self, audio: &[f32]) -> Result<Vec<f32>, String> {
        let (_, likelihood) = self
            .state
            .pcm_to_mel(audio, THREADS)
            .and_then(|_| self.state.lang_detect(0, THREADS))
            .map_err(|e| format!("One sentence was skipped: its language could not be identified ({e})."))?;
        let score = |language: &String| {
            whisper_rs::get_lang_id(language).and_then(|id| likelihood.get(id as usize).copied()).unwrap_or(0.0)
        };
        Ok(self.languages.iter().map(score).collect())
    }

    fn run(&mut self, audio: &[f32], language: &str) -> Result<String, String> {
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(Some(language));
        params.set_no_context(true);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        self.state.full(params, audio).map_err(|e| format!("One sentence was skipped: transcription failed ({e})."))?;
        let mut text = String::new();
        for segment in self.state.as_iter() {
            if segment.no_speech_probability() > INVENTED_ON_SILENCE {
                continue;
            }
            text.push_str(&segment.to_str_lossy().map_err(|e| format!("One sentence was skipped: its text could not be read ({e})."))?);
        }
        Ok(text.trim().to_string())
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
    next_preview_track: usize,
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
            let first = waiting.next_preview_track;
            if let Some(job) = [first, 1 - first].into_iter().find_map(|slot| waiting.previews[slot].take()) {
                waiting.next_preview_track = 1 - job.track.index();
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
    fn a_track_gets_its_preview_while_the_other_keeps_sending_newer_ones() {
        let queue = JobQueue::default();
        queue.push(job(Track::Mic, 1, true));
        queue.push(job(Track::System, 1, true));
        assert_eq!(queue.next().map(|j| (j.track, j.id)), Some((Track::Mic, 1)));
        queue.push(job(Track::Mic, 2, true));
        assert_eq!(queue.next().map(|j| (j.track, j.id)), Some((Track::System, 1)));
        assert_eq!(queue.next().map(|j| (j.track, j.id)), Some((Track::Mic, 2)));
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
