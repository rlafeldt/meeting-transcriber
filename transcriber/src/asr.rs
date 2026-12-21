use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Instant;

use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperSegment, WhisperState,
    WhisperSysContext, WhisperSysState, WhisperTokenId,
};

use crate::language::{CallLanguage, TrackLanguages, enough_to_judge};
use crate::{RATE, SAMPLE_RATE, Track, config::Config};

const SHORTEST_INPUT: usize = (SAMPLE_RATE as usize * 11) / 10;
const THREADS: usize = 4;
const INVENTED_ON_SILENCE: f32 = 0.6;
const MOST_CHARS_PER_SECOND: f32 = 30.0;
const CHARS_FOR_A_BLIP: f32 = 20.0;
const LEAST_SURE_WORD: f32 = 0.15;
const NEVER_RETRY_BY_SAMPLING: f32 = 0.0;
const LINES_REMEMBERED: usize = 4;
const LEAST_LIKELY_FIRST_WORD: f32 = 0.02;
const MOST_PROMPT_TOKENS: usize = 223;
const WHISPER_NEVER_DROPS_FOR_SILENCE: f32 = 2.0;

pub struct Engine {
    ctx: Arc<WhisperContext>,
    word_of_token: Arc<[String]>,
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
        let ctx = WhisperContext::new_with_params(path, params)
            .map_err(|e| format!("The speech model could not be loaded ({e})."))?;
        let word = |token| ctx.token_to_str_lossy(token).map(|text| text.trim().to_lowercase()).unwrap_or_default();
        let word_of_token = (0..ctx.token_eot()).map(word).collect();
        Ok(Self { ctx: Arc::new(ctx), word_of_token })
    }

    pub fn transcriber(&self, config: &Config, final_waiting: Arc<AtomicBool>) -> Result<Transcriber, String> {
        let state = self.ctx.create_state().map_err(|e| format!("The speech model could not start ({e})."))?;
        Ok(Transcriber {
            state,
            ctx: self.ctx.clone(),
            word_of_token: self.word_of_token.clone(),
            last_lines: LastLines::default(),
            first_token_that_is_no_word: self.ctx.token_eot(),
            start_token: self.ctx.token_sot(),
            no_speech_token: self.ctx.token_nosp(),
            language_tokens: (0..=whisper_rs::get_lang_max_id()).map(|id| self.ctx.token_lang(id)).collect(),
            final_waiting,
            languages: config.languages.clone(),
            call_language: CallLanguage::new(config.languages.len()),
            track_languages: TrackLanguages::default(),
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

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Said(String),
    StoppedForAFinal,
}

unsafe extern "C" fn a_final_is_waiting(final_waiting: *mut c_void) -> bool {
    unsafe { (*final_waiting.cast::<AtomicBool>()).load(Ordering::Relaxed) }
}

unsafe extern "C" fn count_window(_: *mut WhisperSysContext, _: *mut WhisperSysState, windows: *mut c_void) -> bool {
    unsafe { *windows.cast::<u32>() += 1 };
    true
}

pub struct Transcriber {
    state: WhisperState,
    ctx: Arc<WhisperContext>,
    word_of_token: Arc<[String]>,
    last_lines: LastLines,
    first_token_that_is_no_word: WhisperTokenId,
    start_token: WhisperTokenId,
    no_speech_token: WhisperTokenId,
    language_tokens: Vec<WhisperTokenId>,
    final_waiting: Arc<AtomicBool>,
    languages: Vec<String>,
    call_language: CallLanguage,
    track_languages: TrackLanguages,
}

impl Transcriber {
    pub fn hear(&mut self, samples: &[f32], track: Track, preview: bool, stoppable: bool) -> Result<Outcome, String> {
        let mut padded;
        let audio = if samples.len() < SHORTEST_INPUT {
            padded = samples.to_vec();
            padded.resize(SHORTEST_INPUT, 0.0);
            &padded[..]
        } else {
            samples
        };
        let speech_s = samples.len() as f32 / RATE;
        if !preview && self.languages.len() > 1 {
            return self.hear_final(audio, track, speech_s, stoppable);
        }
        self.hear_language_first(audio, track, speech_s, preview, stoppable)
    }

    pub fn forget_last_line(&mut self) {
        self.last_lines.forget_last();
    }

    fn hear_language_first(
        &mut self,
        audio: &[f32],
        track: Track,
        speech_s: f32,
        preview: bool,
        stoppable: bool,
    ) -> Result<Outcome, String> {
        let tracks_own = self.track_languages.judged(track);
        let (chosen, no_speech_known) = match tracks_own {
            _ if self.languages.len() == 1 => (0, false),
            Some(language) if preview => (language, false),
            _ => {
                let sounds_like = self.sounds_like(audio)?;
                let language = self.call_language.choose(&sounds_like, speech_s, preview, tracks_own);
                self.track_languages.heard(track, language, speech_s);
                (language, true)
            }
        };
        self.hear_in(audio, chosen, speech_s, preview, stoppable, no_speech_known)
    }

    fn hear_in(
        &mut self,
        audio: &[f32],
        chosen: usize,
        speech_s: f32,
        preview: bool,
        stoppable: bool,
        no_speech_known: bool,
    ) -> Result<Outcome, String> {
        let language = self.languages[chosen].clone();
        let (heard, _) = self.run(audio, &language, stoppable, no_speech_known)?;
        if guessed(&self.word_probabilities(no_speech_known), speech_s, preview) {
            return Ok(Outcome::Said(String::new()));
        }
        match heard {
            Outcome::Said(text) if !preview => Ok(self.keep_if_it_fits(text, speech_s, chosen, no_speech_known)),
            heard => Ok(heard),
        }
    }

    fn hear_final(&mut self, audio: &[f32], track: Track, speech_s: f32, stoppable: bool) -> Result<Outcome, String> {
        let tracks_own = self.track_languages.judged(track);
        let expected = self.call_language.expected(tracks_own);
        let language = self.languages[expected].clone();
        let (heard, windows) = self.run(audio, &language, stoppable, false)?;
        let Outcome::Said(text) = heard else {
            return Ok(heard);
        };
        if windows != 1 {
            return self.hear_language_first(audio, track, speech_s, false, stoppable);
        }
        let words = self.word_probabilities(false);
        let (sounds_like, no_speech) = self.read_first_window()?;
        let chosen = self.call_language.choose(&sounds_like, speech_s, false, tracks_own);
        self.track_languages.heard(track, chosen, speech_s);
        if chosen != expected {
            return self.hear_in(audio, chosen, speech_s, false, stoppable, true);
        }
        if no_speech > INVENTED_ON_SILENCE || guessed(&words, speech_s, false) {
            return Ok(Outcome::Said(String::new()));
        }
        Ok(self.keep_if_it_fits(text, speech_s, chosen, false))
    }

    fn keep_if_it_fits(&mut self, text: String, speech_s: f32, chosen: usize, no_speech_known: bool) -> Outcome {
        let fits = !worth_checking(&text, speech_s, chosen, self.call_language.expected(None))
            || self.last_lines.joined().is_none_or(|before| self.first_word_fits_after(&before, chosen, no_speech_known));
        Outcome::Said(self.last_lines.keep(text, fits))
    }

    fn read_first_window(&mut self) -> Result<(Vec<f32>, f32), String> {
        let logits = self
            .state
            .decode(&[self.start_token], 0, THREADS)
            .and_then(|_| self.state.get_logits())
            .map_err(|e| format!("One sentence was skipped: its language could not be identified ({e})."))?;
        let likelihood = language_likelihood(logits, &self.language_tokens);
        Ok((self.scores(&likelihood), probability(logits, self.no_speech_token)))
    }

    fn word_probabilities(&self, no_speech_known: bool) -> Vec<f32> {
        let mut probabilities = Vec::new();
        for segment in self.spoken_segments(no_speech_known) {
            let tokens = (0..segment.n_tokens()).filter_map(|n| segment.get_token(n));
            let words = tokens.filter(|token| token.token_id() < self.first_token_that_is_no_word);
            probabilities.extend(words.map(|token| token.token_probability()));
        }
        probabilities
    }

    fn first_spoken_token(&self, no_speech_known: bool) -> Option<WhisperTokenId> {
        self.spoken_segments(no_speech_known).find_map(|segment| {
            let tokens = (0..segment.n_tokens()).filter_map(|n| segment.get_token(n));
            tokens.map(|token| token.token_id()).find(|id| *id < self.first_token_that_is_no_word)
        })
    }

    fn first_word_fits_after(&mut self, before: &str, chosen: usize, no_speech_known: bool) -> bool {
        let Some(first) = self.first_spoken_token(no_speech_known) else { return true };
        let Some(language) = whisper_rs::get_lang_id(&self.languages[chosen]) else { return true };
        let before = format!(" {before}");
        let Ok(said) = self.ctx.tokenize(&before, before.len() + 1) else { return true };
        let mut prompt = vec![self.ctx.token_prev()];
        prompt.extend(&said[said.len().saturating_sub(MOST_PROMPT_TOKENS)..]);
        prompt.extend([self.start_token, self.ctx.token_lang(language), self.ctx.token_transcribe()]);
        let logits = self
            .state
            .decode(&prompt, 0, THREADS)
            .and_then(|_| self.state.decode(&[self.ctx.token_beg()], prompt.len(), THREADS))
            .and_then(|_| self.state.get_logits());
        logits.map_or(true, |logits| fits_after(logits, &self.word_of_token, first))
    }

    fn spoken_segments(&self, no_speech_known: bool) -> impl Iterator<Item = WhisperSegment<'_>> {
        self.state.as_iter().filter(move |segment| !no_speech_known || segment.no_speech_probability() <= INVENTED_ON_SILENCE)
    }

    fn sounds_like(&mut self, audio: &[f32]) -> Result<Vec<f32>, String> {
        let (_, likelihood) = self
            .state
            .pcm_to_mel(audio, THREADS)
            .and_then(|_| self.state.lang_detect(0, THREADS))
            .map_err(|e| format!("One sentence was skipped: its language could not be identified ({e})."))?;
        Ok(self.scores(&likelihood))
    }

    fn scores(&self, likelihood: &[f32]) -> Vec<f32> {
        let score = |language: &String| {
            whisper_rs::get_lang_id(language).and_then(|id| likelihood.get(id as usize).copied()).unwrap_or(0.0)
        };
        self.languages.iter().map(score).collect()
    }

    fn run(&mut self, audio: &[f32], language: &str, stoppable: bool, no_speech_known: bool) -> Result<(Outcome, u32), String> {
        let stopped = || stoppable && self.final_waiting.load(Ordering::Relaxed);
        if stopped() {
            return Ok((Outcome::StoppedForAFinal, 0));
        }
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(Some(language));
        params.set_no_context(true);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_temperature_inc(NEVER_RETRY_BY_SAMPLING);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        if !no_speech_known {
            params.set_no_speech_thold(WHISPER_NEVER_DROPS_FOR_SILENCE);
        }
        let mut windows = 0u32;
        unsafe {
            params.set_start_encoder_callback(Some(count_window));
            params.set_start_encoder_callback_user_data((&raw mut windows).cast());
        }
        if stoppable {
            unsafe {
                params.set_abort_callback(Some(a_final_is_waiting));
                params.set_abort_callback_user_data(Arc::as_ptr(&self.final_waiting).cast_mut().cast());
            }
        }
        let ran = self.state.full(params, audio);
        if ran.is_err() && stopped() {
            return Ok((Outcome::StoppedForAFinal, windows));
        }
        ran.map_err(|e| format!("One sentence was skipped: transcription failed ({e})."))?;
        let mut text = String::new();
        for segment in self.spoken_segments(no_speech_known) {
            text.push_str(&segment.to_str_lossy().map_err(|e| format!("One sentence was skipped: its text could not be read ({e})."))?);
        }
        Ok((Outcome::Said(text.trim().to_string()), windows))
    }
}

#[derive(Default)]
struct LastLines(Vec<String>);

impl LastLines {
    fn keep(&mut self, text: String, fits: bool) -> String {
        if !fits {
            return String::new();
        }
        if !text.is_empty() {
            if self.0.len() == LINES_REMEMBERED {
                self.0.remove(0);
            }
            self.0.push(text.clone());
        }
        text
    }

    fn forget_last(&mut self) {
        self.0.pop();
    }

    fn joined(&self) -> Option<String> {
        (!self.0.is_empty()).then(|| self.0.join(" "))
    }
}

fn fits_after(logits: &[f32], word_of_token: &[String], first: WhisperTokenId) -> bool {
    let most = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let weight = |logit: &f32| (logit - most).exp();
    let total: f32 = logits.iter().map(weight).sum();
    let first_word = &word_of_token[first as usize];
    let as_first_word: f32 = logits.iter().zip(word_of_token).filter(|(_, word)| *word == first_word).map(|(logit, _)| weight(logit)).sum();
    let share = as_first_word / total;
    !share.is_finite() || share >= LEAST_LIKELY_FIRST_WORD
}

fn worth_checking(text: &str, speech_s: f32, language: usize, call_language: usize) -> bool {
    !text.is_empty() && !enough_to_judge(speech_s) && language == call_language
}

fn language_likelihood(logits: &[f32], language_tokens: &[WhisperTokenId]) -> Vec<f32> {
    let mut ranked: Vec<(f64, usize)> =
        language_tokens.iter().enumerate().map(|(id, token)| (f64::from(logits[*token as usize]), id)).collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let highest = ranked.first().map_or(0.0, |(logit, _)| *logit);
    ranked.iter_mut().for_each(|(logit, _)| *logit = (*logit - highest).exp());
    let total: f64 = ranked.iter().map(|(share, _)| share).sum();
    let mut likelihood = vec![0.0; language_tokens.len()];
    for (share, id) in ranked {
        likelihood[id] = (share / total) as f32;
    }
    likelihood
}

fn probability(logits: &[f32], token: WhisperTokenId) -> f32 {
    let highest = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let total: f32 = logits.iter().filter(|logit| **logit > f32::NEG_INFINITY).map(|logit| (logit - highest).exp()).sum();
    let log_total = total.ln() + highest;
    let logit = logits[token as usize];
    if logit > f32::NEG_INFINITY { (logit - log_total).exp() } else { 0.0 }
}

fn guessed(word_probabilities: &[f32], speech_s: f32, preview: bool) -> bool {
    !preview && !enough_to_judge(speech_s) && word_probabilities.iter().any(|p| *p < LEAST_SURE_WORD)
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
    pub asked: Instant,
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
    final_waiting: Arc<AtomicBool>,
}

impl JobQueue {
    pub fn final_waiting(&self) -> Arc<AtomicBool> {
        self.final_waiting.clone()
    }

    pub fn push(&self, job: Job) {
        let mut waiting = self.waiting.lock().unwrap();
        let slot = job.track.index();
        if job.partial {
            waiting.previews[slot] = Some(job);
        } else {
            waiting.previews[slot] = None;
            waiting.finals.push_back(job);
            self.final_waiting.store(true, Ordering::Relaxed);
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
                self.final_waiting.store(!waiting.finals.is_empty(), Ordering::Relaxed);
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
        Job { track, id, start_s: 0.0, speech_s: 0.0, samples: Vec::new(), partial, asked: Instant::now() }
    }

    #[test]
    fn a_short_piece_with_a_word_the_model_only_guessed_gives_no_line() {
        assert!(guessed(&[0.9, 0.12], 0.9, false));
        assert!(!guessed(&[0.9, 0.3], 0.9, false));
        assert!(!guessed(&[], 0.9, false));
    }

    #[test]
    fn a_longer_piece_keeps_its_text_whatever_its_least_likely_word() {
        assert!(!guessed(&[0.9, 0.02], 1.5, false));
    }

    #[test]
    fn a_draft_is_shown_even_when_one_of_its_words_is_a_guess() {
        assert!(!guessed(&[0.9, 0.02], 0.9, true));
    }

    #[test]
    fn a_short_final_whose_first_word_does_not_fit_what_was_just_said_gives_no_line() {
        let words: Vec<String> = ["tchau", "tchau", "sim", "obrigado"].map(String::from).into();
        let logits = |probabilities: [f32; 4]| probabilities.map(f32::ln);
        assert!(!fits_after(&logits([0.012, 0.007, 0.9, 0.081]), &words, 0));
        assert!(fits_after(&logits([0.012, 0.009, 0.9, 0.079]), &words, 1));
        assert!(fits_after(&logits([0.012, 0.007, 0.9, 0.081]), &words, 3));
        assert_eq!(LastLines::default().keep("Tchau.".into(), false), "");
    }

    #[test]
    fn a_first_word_whose_chance_cannot_be_read_keeps_its_line() {
        let words: Vec<String> = ["tchau", "sim", "obrigado"].map(String::from).into();
        assert!(fits_after(&[0.5f32.ln(), f32::NAN, 0.4f32.ln()], &words, 0));
        assert!(fits_after(&[f32::NEG_INFINITY; 3], &words, 0));
        assert!(fits_after(&[f32::INFINITY, 0.0, 0.0], &words, 0));
    }

    #[test]
    fn a_final_left_out_for_its_length_is_not_among_the_lines_the_next_is_judged_against() {
        let mut lines = LastLines::default();
        for text in ["um", "dois", "Legendas pela comunidade Amara.org Legendas pela comunidade"] {
            lines.keep(text.into(), true);
        }
        lines.forget_last();
        assert_eq!(lines.joined().as_deref(), Some("um dois"));
    }

    #[test]
    fn only_a_short_final_with_text_in_the_calls_own_language_is_checked() {
        assert!(worth_checking("Tchau.", 0.9, 0, 0));
        assert!(!worth_checking("Of course.", 0.9, 1, 0));
        assert!(!worth_checking("", 0.9, 0, 0));
        assert!(!worth_checking("Vamos ver a planilha.", 1.5, 0, 0));
    }

    #[test]
    fn only_the_last_four_lines_are_remembered_and_a_dropped_line_is_not_one_of_them() {
        let mut lines = LastLines::default();
        assert_eq!(lines.joined(), None);
        for (text, fits) in [("um", true), ("dois", true), ("tchau", false), ("", true), ("três", true), ("quatro", true), ("cinco", true)] {
            assert_eq!(lines.keep(text.into(), fits), if fits { text } else { "" });
        }
        assert_eq!(lines.joined().as_deref(), Some("dois três quatro cinco"));
    }

    fn humming(pitch: f32, swells_per_second: f32, seconds: f32) -> Vec<f32> {
        (0..(seconds * RATE) as usize)
            .map(|n| {
                let turn = std::f32::consts::TAU * n as f32 / RATE;
                let voice: f32 = (1..=8).map(|harmonic| (turn * pitch * harmonic as f32).sin() / harmonic as f32).sum();
                0.1 * voice * (turn * swells_per_second).sin().max(0.0)
            })
            .collect()
    }

    fn model() -> (Config, Engine) {
        let config = Config::default();
        let engine = Engine::load(&config.model).unwrap();
        (config, engine)
    }

    #[test]
    #[ignore = "needs the speech model; run with: cargo test --release -p transcriber -- --ignored"]
    fn an_unclear_sound_heard_again_in_the_same_session_gives_the_same_text() {
        let (config, engine) = model();
        let mut transcriber = engine.transcriber(&config, Arc::default()).unwrap();
        for sound in [humming(220.0, 1.5, 1.6), humming(140.0, 4.0, 3.0), humming(180.0, 4.0, 3.0)] {
            let texts: Vec<Outcome> = (0..6).map(|_| transcriber.hear(&sound, Track::Mic, false, false).unwrap()).collect();
            assert!(texts.iter().all(|text| *text == texts[0]), "{texts:?}");
        }
    }

    #[test]
    #[ignore = "needs the speech model; run with: cargo test --release -p transcriber -- --ignored"]
    fn a_short_silence_gives_no_line_once_the_call_has_settled_on_a_language() {
        let (config, engine) = model();
        let mut transcriber = engine.transcriber(&config, Arc::default()).unwrap();
        transcriber.call_language.choose(&[0.98, 0.01], 4.0, false, None);
        let silence = vec![0.0; RATE as usize];
        assert_eq!(transcriber.hear(&silence, Track::Mic, false, false).unwrap(), Outcome::Said(String::new()));
    }

    fn spoken(text: &str) -> Vec<f32> {
        static SAID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = SAID.fetch_add(1, Ordering::Relaxed);
        let file = std::env::temp_dir().join(format!("transcriber-spoken-{}-{n}.wav", std::process::id()));
        let said = std::process::Command::new("say")
            .args(["-v", "Luciana", "--data-format=LEI16@16000", "-o"])
            .arg(&file)
            .arg(text)
            .status()
            .unwrap();
        assert!(said.success());
        let samples = hound::WavReader::open(&file).unwrap().into_samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect();
        std::fs::remove_file(&file).unwrap();
        samples
    }

    const A_CALL_SO_FAR: [&str; 4] = [
        "Vamos revisar a planilha de custos do terceiro trimestre.",
        "O fornecedor mandou a proposta nova ontem à noite.",
        "Eu acho que o prazo de entrega ainda está apertado.",
        "Então precisamos confirmar os valores com o financeiro.",
    ];

    fn a_call_so_far(engine: &Engine, config: &Config) -> Transcriber {
        let mut call = engine.transcriber(config, Arc::default()).unwrap();
        for line in A_CALL_SO_FAR {
            assert_ne!(call.hear(&spoken(line), Track::System, false, false).unwrap(), Outcome::Said(String::new()));
        }
        call
    }

    #[test]
    #[ignore = "needs the speech model; run with: cargo test --release -p transcriber -- --ignored"]
    fn reading_the_first_window_after_a_decode_gives_the_text_language_and_silence_scores_a_detection_first_gives() {
        let (config, engine) = model();
        let mut transcriber = engine.transcriber(&config, Arc::default()).unwrap();
        let silence = vec![0.0; SHORTEST_INPUT];
        for sound in [silence, humming(220.0, 1.5, 1.6), humming(140.0, 4.0, 3.0), humming(180.0, 4.0, 8.0)] {
            let detected = transcriber.sounds_like(&sound).unwrap();
            let (text_after_detection, _) = transcriber.run(&sound, &config.languages[0], false, false).unwrap();
            let no_speech_after_detection: Vec<f32> = transcriber.state.as_iter().map(|s| s.no_speech_probability()).collect();
            let (text_decoded_first, windows) = transcriber.run(&sound, &config.languages[0], false, false).unwrap();
            let (read, no_speech) = transcriber.read_first_window().unwrap();
            assert_eq!(windows, 1);
            assert_eq!(text_decoded_first, text_after_detection);
            assert_eq!(read, detected);
            assert!(no_speech_after_detection.iter().all(|p| *p == no_speech), "{no_speech_after_detection:?} {no_speech}");
        }
    }

    #[test]
    #[ignore = "needs the speech model; run with: cargo test --release -p transcriber -- --ignored"]
    fn a_line_from_the_previous_call_never_counts_as_context_for_the_next() {
        let config = Config::default();
        let engine = Engine::load(&config.model).unwrap();
        let call = a_call_so_far(&engine, &config);
        assert_eq!(call.last_lines.0.len(), A_CALL_SO_FAR.len());
        let next_call = engine.transcriber(&config, Arc::default()).unwrap();
        assert_eq!(next_call.last_lines.joined(), None);
    }

    #[test]
    #[ignore = "needs the speech model; run with: cargo test --release -p transcriber -- --ignored"]
    fn a_piece_longer_than_one_window_is_heard_as_if_its_language_were_detected_first() {
        let (config, engine) = model();
        let sound = humming(160.0, 3.0, 40.0);
        let mut counting = engine.transcriber(&config, Arc::default()).unwrap();
        let (_, windows) = counting.run(&sound, &config.languages[0], false, false).unwrap();
        assert!(windows > 1, "{windows}");
        let mut decoding_first = engine.transcriber(&config, Arc::default()).unwrap();
        let mut detecting_first = engine.transcriber(&config, Arc::default()).unwrap();
        let speech_s = sound.len() as f32 / RATE;
        let heard = decoding_first.hear(&sound, Track::Mic, false, false).unwrap();
        let expected = detecting_first.hear_language_first(&sound, Track::Mic, speech_s, false, false).unwrap();
        assert_eq!(heard, expected);
        assert_eq!(decoding_first.call_language, detecting_first.call_language);
    }

    #[test]
    #[ignore = "needs the speech model; run with: cargo test --release -p transcriber -- --ignored"]
    fn a_draft_heard_right_after_a_checked_final_keeps_its_text() {
        let config = Config::default();
        let engine = Engine::load(&config.model).unwrap();
        let draft = spoken("Vamos começar pela planilha");
        let mut alone = engine.transcriber(&config, Arc::default()).unwrap();
        alone.track_languages.heard(Track::System, 0, 30.0);
        let text_alone = alone.hear(&draft, Track::System, true, false).unwrap();
        assert_ne!(text_alone, Outcome::Said(String::new()));
        let mut call = a_call_so_far(&engine, &config);
        for first_heard_in in [0, 1] {
            call.track_languages.heard(Track::Mic, first_heard_in, 30.0);
            for short in ["Tchau, tchau.", "Sim, claro."] {
                call.hear(&spoken(short), Track::Mic, false, false).unwrap();
                let after = call.hear(&draft, Track::System, true, false).unwrap();
                assert_eq!(after, text_alone, "after {short:?} first heard in {}", config.languages[first_heard_in]);
            }
        }
    }

    #[test]
    #[ignore = "needs the speech model; run with: cargo test --release -p transcriber -- --ignored"]
    fn a_draft_right_after_a_silent_final_keeps_its_text() {
        let (config, engine) = model();
        let mut transcriber = engine.transcriber(&config, Arc::default()).unwrap();
        let silence = vec![0.0; RATE as usize];
        for (pitch, swells) in [(140.0, 4.0), (180.0, 4.0), (110.0, 2.0)] {
            let sound = humming(pitch, swells, 3.0);
            transcriber.hear(&sound, Track::Mic, false, false).unwrap();
            let draft = transcriber.hear(&sound, Track::Mic, true, false).unwrap();
            assert_ne!(draft, Outcome::Said(String::new()));
            assert_eq!(transcriber.hear(&silence, Track::Mic, false, false).unwrap(), Outcome::Said(String::new()));
            assert_eq!(transcriber.hear(&sound, Track::Mic, true, false).unwrap(), draft);
        }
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
    fn a_running_draft_is_told_to_stop_from_the_moment_a_final_is_queued_until_the_last_one_is_taken() {
        let queue = JobQueue::default();
        let final_waiting = queue.final_waiting();
        queue.push(job(Track::Mic, 1, true));
        assert!(!final_waiting.load(Ordering::Relaxed));
        queue.push(job(Track::System, 1, false));
        queue.push(job(Track::Mic, 1, false));
        assert!(final_waiting.load(Ordering::Relaxed));
        assert_eq!(queue.next().map(|j| j.track), Some(Track::System));
        assert!(final_waiting.load(Ordering::Relaxed));
        assert_eq!(queue.next().map(|j| j.track), Some(Track::Mic));
        assert!(!final_waiting.load(Ordering::Relaxed));
    }

    #[test]
    fn the_stop_signal_whisper_reads_is_the_queues_final_waiting_flag() {
        let queue = JobQueue::default();
        let final_waiting = queue.final_waiting();
        let read = || unsafe { a_final_is_waiting(Arc::as_ptr(&final_waiting).cast_mut().cast()) };
        assert!(!read());
        queue.push(job(Track::Mic, 1, false));
        assert!(read());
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
