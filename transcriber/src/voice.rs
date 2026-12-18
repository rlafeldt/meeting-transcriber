use std::f32::consts::PI;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::AutoDevicePolicy;
use ort::value::Tensor;
use rustfft::{Fft, FftPlanner, num_complex::Complex};

use crate::{RATE, SAMPLE_RATE};
use crate::segmenter::Speech;

fn load(model: &Path) -> Result<Session, String> {
    static ONE_PER_PROCESS: OnceLock<Result<Environment, String>> = OnceLock::new();
    let environment = ONE_PER_PROCESS
        .get_or_init(|| ort::init().with_telemetry(false).build().map_err(failed))
        .as_ref()
        .map_err(Clone::clone)?;
    Session::builder(environment)
        .and_then(|builder| Ok(builder.with_auto_device(AutoDevicePolicy::PreferCPU)?))
        .and_then(|mut builder| builder.commit_from_file(model))
        .map_err(|e| format!("the voice model {} could not be loaded ({e}).", model.display()))
}

fn failed(e: ort::Error) -> String {
    format!("The voice model failed on one sentence ({e}).")
}

const FRAME: usize = 400;
const HOP: usize = 160;
const FFT: usize = 512;
const MELS: usize = 80;

pub struct VoicePrinter {
    session: Session,
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    mel: Vec<Vec<f32>>,
}

impl VoicePrinter {
    pub fn load(model: &Path) -> Result<Self, String> {
        Ok(Self {
            session: load(model)?,
            fft: FftPlanner::new().plan_fft_forward(FFT),
            window: (0..FRAME).map(|n| 0.54 - 0.46 * (2.0 * PI * n as f32 / (FRAME - 1) as f32).cos()).collect(),
            mel: mel_bank(),
        })
    }

    pub fn print(&mut self, samples: &[f32]) -> Result<Vec<f32>, String> {
        let (features, frames) = self.features(samples);
        if frames == 0 {
            return Err("too little audio for a voice print".into());
        }
        let input = Tensor::from_array(([1usize, frames, MELS], features)).map_err(failed)?;
        let outputs = self.session.run(ort::inputs![input]).map_err(failed)?;
        let (_, values) = outputs[0].try_extract_tensor::<f32>().map_err(failed)?;
        Ok(unit(values))
    }

    fn features(&self, samples: &[f32]) -> (Vec<f32>, usize) {
        if samples.len() < FRAME {
            return (Vec::new(), 0);
        }
        let frames = (samples.len() - FRAME) / HOP + 1;
        let mut out = Vec::with_capacity(frames * MELS);
        let mut spectrum = vec![Complex::default(); FFT];
        for f in 0..frames {
            let frame = &samples[f * HOP..f * HOP + FRAME];
            let mean = frame.iter().sum::<f32>() / FRAME as f32;
            let at = |n: usize| (frame[n] - mean) * 32768.0;
            spectrum.fill(Complex::default());
            for n in 0..FRAME {
                let previous = at(n.saturating_sub(1));
                spectrum[n].re = (at(n) - 0.97 * previous) * self.window[n];
            }
            self.fft.process(&mut spectrum);
            for filter in &self.mel {
                let energy: f32 = filter.iter().zip(&spectrum).map(|(w, c)| w * c.norm_sqr()).sum();
                out.push(energy.max(f32::EPSILON).ln());
            }
        }
        for m in 0..MELS {
            let mean = (0..frames).map(|f| out[f * MELS + m]).sum::<f32>() / frames as f32;
            (0..frames).for_each(|f| out[f * MELS + m] -= mean);
        }
        (out, frames)
    }
}

fn mel_bank() -> Vec<Vec<f32>> {
    let mel = |hz: f32| 1127.0 * (1.0 + hz / 700.0).ln();
    let (low, high) = (mel(20.0), mel(8000.0));
    let step = (high - low) / (MELS + 1) as f32;
    (0..MELS)
        .map(|m| {
            let (left, center, right) = (low + m as f32 * step, low + (m + 1) as f32 * step, low + (m + 2) as f32 * step);
            (0..FFT / 2)
                .map(|bin| {
                    let x = mel(bin as f32 * RATE / FFT as f32);
                    if x <= left || x >= right {
                        0.0
                    } else if x <= center {
                        (x - left) / (center - left)
                    } else {
                        (right - x) / (right - center)
                    }
                })
                .collect()
        })
        .collect()
}

pub fn unit(values: &[f32]) -> Vec<f32> {
    let norm = values.iter().map(|v| v * v).sum::<f32>().sqrt().max(f32::EPSILON);
    values.iter().map(|v| v / norm).collect()
}

pub fn likeness(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

const WINDOW: usize = 10 * SAMPLE_RATE as usize;
const WINDOW_STEP: usize = WINDOW / 2;
const FIRST_FRAME_CENTER: usize = 495;
const FRAME_STEP: usize = 270;
const VOICES: usize = 3;
const CLASSES: usize = 7;
const VOICES_IN_CLASS: [&[usize]; CLASSES] = [&[], &[0], &[1], &[2], &[0, 1], &[0, 2], &[1, 2]];
const ORDERS: [[usize; VOICES]; 6] = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];

type Activity = [f32; VOICES];

pub struct TurnSplitter {
    session: Session,
}

impl TurnSplitter {
    pub fn load(model: &Path) -> Result<Self, String> {
        Ok(Self { session: load(model)? })
    }

    pub fn split(&mut self, samples: &[f32]) -> Result<Vec<Speech>, String> {
        let whole = samples.len() as f32 / RATE;
        let activity = self.activity(samples)?;
        Ok(turns(&activity, whole, SHORTEST_TURN_S))
    }

    fn activity(&mut self, samples: &[f32]) -> Result<Vec<Activity>, String> {
        let mut joined: Vec<Activity> = Vec::new();
        let mut start = 0;
        loop {
            let mut window = samples[start..samples.len().min(start + WINDOW)].to_vec();
            let frames = window.len().saturating_sub(FIRST_FRAME_CENTER) / FRAME_STEP;
            window.resize(WINDOW, 0.0);
            let mut heard = self.window_activity(window)?;
            heard.truncate(frames);
            join(&mut joined, &heard, (start as f32 / FRAME_STEP as f32).round() as usize);
            if start + WINDOW >= samples.len() {
                return Ok(joined);
            }
            start += WINDOW_STEP;
        }
    }

    fn window_activity(&mut self, window: Vec<f32>) -> Result<Vec<Activity>, String> {
        let input = Tensor::from_array(([1usize, 1, WINDOW], window)).map_err(failed)?;
        let outputs = self.session.run(ort::inputs![input]).map_err(failed)?;
        let (_, scores) = outputs[0].try_extract_tensor::<f32>().map_err(failed)?;
        Ok(scores
            .as_chunks::<CLASSES>()
            .0
            .iter()
            .map(|frame| {
                let mut activity = [0.0; VOICES];
                for (score, voices) in frame.iter().zip(VOICES_IN_CLASS) {
                    voices.iter().for_each(|v| activity[*v] += score.exp());
                }
                activity
            })
            .collect())
    }
}

fn join(joined: &mut Vec<Activity>, next: &[Activity], at: usize) {
    let shared = joined.len().saturating_sub(at).min(next.len());
    let agreement = |order: &[usize; VOICES]| -> f32 {
        (0..shared).map(|f| (0..VOICES).map(|v| joined[at + f][v] * next[f][order[v]]).sum::<f32>()).sum()
    };
    let order = ORDERS.iter().max_by(|a, b| agreement(a).total_cmp(&agreement(b))).copied().unwrap_or(ORDERS[0]);
    for (f, frame) in next.iter().enumerate() {
        let renamed = order.map(|v| frame[v]);
        match joined.get_mut(at + f) {
            Some(known) if f < shared => (0..VOICES).for_each(|v| known[v] = (known[v] + renamed[v]) / 2.0),
            _ => joined.push(renamed),
        }
    }
}

fn turns(activity: &[Activity], whole_s: f32, shortest_s: f32) -> Vec<Speech> {
    struct Run {
        voice: usize,
        from: usize,
        to: usize,
    }
    let mut runs: Vec<Run> = Vec::new();
    for (f, frame) in activity.iter().enumerate() {
        let voice = (0..VOICES).max_by(|a, b| frame[*a].total_cmp(&frame[*b])).unwrap_or(0);
        if frame[voice] < 0.5 {
            continue;
        }
        match runs.last_mut() {
            Some(run) if run.voice == voice => run.to = f + 1,
            _ => runs.push(Run { voice, from: f, to: f + 1 }),
        }
    }
    let shortest = (shortest_s * RATE / FRAME_STEP as f32) as usize;
    while runs.len() > 1 {
        let (at, length) = runs.iter().enumerate().map(|(i, r)| (i, r.to - r.from)).min_by_key(|(_, l)| *l).unwrap();
        if length >= shortest {
            break;
        }
        runs.remove(at);
        if at > 0 && at < runs.len() && runs[at - 1].voice == runs[at].voice {
            runs[at - 1].to = runs[at].to;
            runs.remove(at);
        }
    }
    let seconds = |frame: usize| (FIRST_FRAME_CENTER + frame * FRAME_STEP) as f32 / RATE;
    let mut turns = Vec::new();
    let mut start = 0.0;
    for pair in runs.windows(2) {
        let change = (seconds(pair[0].to) + seconds(pair[1].from)) / 2.0;
        turns.push(Speech { start, end: change });
        start = change;
    }
    turns.push(Speech { start, end: whole_s });
    turns
}

const SHORTEST_TURN_S: f32 = 0.5;
const SHORTEST_PRINT_S: f32 = 0.1;
const SAME_VOICE_ACROSS_A_CUT: f32 = 0.6;

#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub speech: Speech,
    pub print: Option<Vec<f32>>,
}

pub struct TurnReader {
    splitter: TurnSplitter,
    printer: VoicePrinter,
}

impl TurnReader {
    pub fn load(turn_model: &Path, voice_model: &Path) -> Result<Self, String> {
        Ok(Self { splitter: TurnSplitter::load(turn_model)?, printer: VoicePrinter::load(voice_model)? })
    }

    pub fn read(&mut self, samples: &[f32]) -> Result<Vec<Turn>, String> {
        let mut turns: Vec<Turn> = Vec::new();
        for speech in self.splitter.split(samples)? {
            let print = self.print(samples, speech)?;
            match turns.last_mut() {
                Some(last) if same_voice(&last.print, &print) => {
                    last.speech.end = speech.end;
                    last.print = self.print(samples, last.speech)?;
                }
                _ => turns.push(Turn { speech, print }),
            }
        }
        Ok(turns)
    }

    fn print(&mut self, samples: &[f32], speech: Speech) -> Result<Option<Vec<f32>>, String> {
        let cut = cut(samples, speech);
        if (cut.len() as f32) < SHORTEST_PRINT_S * RATE {
            return Ok(None);
        }
        self.printer.print(cut).map(Some)
    }
}

pub fn cut(samples: &[f32], speech: Speech) -> &[f32] {
    let at = |seconds: f32| ((seconds * RATE) as usize).min(samples.len());
    &samples[at(speech.start)..at(speech.end)]
}

fn same_voice(a: &Option<Vec<f32>>, b: &Option<Vec<f32>>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if likeness(a, b) >= SAME_VOICE_ACROSS_A_CUT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(voices: &[(Option<usize>, usize)]) -> Vec<Activity> {
        let frame = |voice: Option<usize>| std::array::from_fn(|v| if Some(v) == voice { 0.9 } else { 0.05 });
        voices.iter().flat_map(|(voice, count)| std::iter::repeat_n(frame(*voice), *count)).collect()
    }

    fn seconds(activity: &[Activity]) -> f32 {
        (activity.len() * FRAME_STEP) as f32 / RATE
    }

    #[test]
    fn one_voice_with_a_pause_is_one_turn() {
        let activity = frames(&[(Some(0), 100), (None, 30), (Some(0), 100)]);
        assert_eq!(turns(&activity, 4.0, 0.5), [Speech { start: 0.0, end: 4.0 }]);
    }

    #[test]
    fn a_reply_after_a_short_gap_is_cut_in_the_middle_of_the_gap() {
        let activity = frames(&[(Some(0), 100), (None, 20), (Some(1), 100)]);
        let found = turns(&activity, seconds(&activity), 0.5);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].end, found[1].start);
        assert!((found[0].end - 110.0 * FRAME_STEP as f32 / RATE).abs() < 0.05);
    }

    #[test]
    fn a_flicker_to_another_voice_is_ignored() {
        let activity = frames(&[(Some(0), 100), (Some(2), 8), (Some(0), 100)]);
        assert_eq!(turns(&activity, 4.0, 0.5).len(), 1);
    }

    #[test]
    fn a_voice_keeps_its_number_when_the_next_window_names_it_differently() {
        let mut joined = frames(&[(Some(0), 50), (Some(1), 50)]);
        join(&mut joined, &frames(&[(Some(2), 50), (Some(0), 50)]), 50);
        assert_eq!(joined.len(), 150);
        assert!(joined[60][1] > 0.8);
        assert!(joined[120][1] < 0.1);
    }

    #[test]
    fn sentences_shorter_than_one_frame_still_give_a_turn() {
        assert_eq!(turns(&[], 0.02, 0.5), [Speech { start: 0.0, end: 0.02 }]);
    }
}
