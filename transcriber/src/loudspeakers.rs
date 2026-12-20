use std::collections::VecDeque;

use crate::{Track, rms};

const FRAME_SAMPLES: usize = 160;
const WINDOW_FRAMES: usize = 200;
const STEP_FRAMES: usize = 50;
const MIC_EARLIEST_FRAMES: i32 = -5;
const MIC_LATEST_FRAMES: i32 = 50;
const ALIKE: f32 = 0.8;
const REMEMBERED: usize = 30;
const SHARE_ALIKE_TO_BE_ON: f32 = 0.34;
const FEWEST_LOUD_FRAMES: usize = 20;
const LOUD_DB: f32 = -45.0;
const MARGIN_DB: f32 = 6.0;
const CALL_TAIL_PER_FRAME: f32 = 0.75;
const TAIL_WARM_UP_FRAMES: usize = 60;
const PRE_EMPHASIS: f32 = 0.97;

#[derive(Default)]
struct Levels {
    frames: Vec<f32>,
    squares: f32,
    counted: usize,
    before: f32,
}

impl Levels {
    fn hear(&mut self, samples: &[f32]) {
        for &x in samples {
            let v = x - PRE_EMPHASIS * self.before;
            self.squares += v * v;
            self.counted += 1;
            self.before = x;
            if self.counted == FRAME_SAMPLES {
                let level = (self.squares / FRAME_SAMPLES as f32).sqrt();
                self.frames.push(if level.is_finite() { level } else { 0.0 });
                (self.squares, self.counted) = (0.0, 0);
            }
        }
    }
}

struct Measured {
    alike: f32,
    echo: Echo,
}

struct Echo {
    mic_later_by: i32,
    mic_per_call: f32,
}

#[derive(Default)]
pub struct Loudspeakers {
    levels: [Levels; 2],
    measured: VecDeque<Measured>,
    next: usize,
}

impl Loudspeakers {
    pub fn hear(&mut self, track: Track, samples: &[f32]) {
        self.levels[track.index()].hear(samples);
    }

    pub fn restarted(&mut self) {
        self.measured.clear();
        self.next = self.levels.iter().map(|l| l.frames.len()).max().unwrap_or(0);
    }

    pub fn leave_out(&mut self, mic: &mut [f32], first_sample: u64) {
        self.learn();
        let Some(echo) = self.echo() else { return };
        let first = first_sample as usize;
        let from = first / FRAME_SAMPLES;
        let mic_levels = &self.levels[Track::Mic.index()].frames;
        let call = &self.levels[Track::System.index()].frames;
        let to = ((first + mic.len()) / FRAME_SAMPLES)
            .min(mic_levels.len())
            .min((call.len() as i64 + echo.mic_later_by as i64).max(0) as usize);
        let margin = amplitude(MARGIN_DB);
        let mut tail = 0f32;
        for (i, mic_level) in mic_levels.iter().enumerate().take(to).skip(from.saturating_sub(TAIL_WARM_UP_FRAMES)) {
            let c = i.checked_add_signed(-(echo.mic_later_by as isize)).map_or(0.0, |j| call[j]);
            tail = c.max(tail * CALL_TAIL_PER_FRAME);
            if i >= from && tail > 0.0 && *mic_level <= tail * echo.mic_per_call * margin {
                let a = (i * FRAME_SAMPLES).max(first) - first;
                let b = ((i + 1) * FRAME_SAMPLES).min(first + mic.len()) - first;
                mic[a..b].fill(0.0);
            }
        }
    }

    fn learn(&mut self) {
        let loud = amplitude(LOUD_DB);
        let mic = &self.levels[Track::Mic.index()].frames;
        let call = &self.levels[Track::System.index()].frames;
        while self.next + WINDOW_FRAMES + MIC_LATEST_FRAMES as usize <= mic.len() && self.next + WINDOW_FRAMES <= call.len() {
            let a = self.next;
            self.next += STEP_FRAMES;
            let c = &call[a..a + WINDOW_FRAMES];
            if a < MIC_EARLIEST_FRAMES.unsigned_abs() as usize || rms(c) < loud {
                continue;
            }
            let (alike, mic_later_by) = (MIC_EARLIEST_FRAMES..=MIC_LATEST_FRAMES)
                .map(|lag| (correlation(&mic[shifted(a, lag)..][..WINDOW_FRAMES], c), lag))
                .max_by(|x, y| x.0.total_cmp(&y.0))
                .expect("a range of delays");
            let m = shifted(a, mic_later_by);
            let ratios: Vec<f32> = (0..WINDOW_FRAMES).filter(|i| c[*i] > loud).map(|i| mic[m + i] / c[i]).collect();
            if ratios.len() >= FEWEST_LOUD_FRAMES {
                self.measured.push_back(Measured { alike, echo: Echo { mic_later_by, mic_per_call: median(ratios) } });
                if self.measured.len() > REMEMBERED {
                    self.measured.pop_front();
                }
            }
        }
    }

    fn echo(&self) -> Option<Echo> {
        let alike: Vec<&Measured> = self.measured.iter().filter(|m| m.alike >= ALIKE).collect();
        if alike.is_empty() || (alike.len() as f32) < SHARE_ALIKE_TO_BE_ON * self.measured.len() as f32 {
            return None;
        }
        Some(Echo {
            mic_later_by: median(alike.iter().map(|m| m.echo.mic_later_by as f32).collect()) as i32,
            mic_per_call: median(alike.iter().map(|m| m.echo.mic_per_call).collect()),
        })
    }
}

fn shifted(frame: usize, by: i32) -> usize {
    (frame as i64 + by as i64) as usize
}

fn amplitude(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn correlation(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len() as f32;
    let (ma, mb) = (a.iter().sum::<f32>() / n, b.iter().sum::<f32>() / n);
    let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        ab += (x - ma) * (y - mb);
        aa += (x - ma).powi(2);
        bb += (y - mb).powi(2);
    }
    if aa <= 0.0 || bb <= 0.0 { 0.0 } else { ab / (aa * bb).sqrt() }
}

fn median(mut v: Vec<f32>) -> f32 {
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{RATE, SAMPLE_RATE};

    pub(crate) const ANALYSIS_STEP: usize = (crate::session::ANALYSIS_INTERVAL.as_millis() as usize) * SAMPLE_RATE as usize / 1000;

    struct Dice(u64);

    impl Dice {
        fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 40) as f32 / (1u64 << 24) as f32
        }

        fn between(&mut self, low: f32, high: f32) -> f32 {
            low + (high - low) * self.next()
        }

        fn noise(&mut self, level: f32) -> f32 {
            level * 3f32.sqrt() * (2.0 * self.next() - 1.0)
        }
    }

    fn samples(seconds: f32) -> usize {
        (seconds * RATE) as usize
    }

    fn say(dice: &mut Dice, seconds: f32, level: f32, out: &mut Vec<f32>) {
        let end = out.len() + samples(seconds);
        while out.len() < end {
            let loudness = level * dice.between(0.2, 1.0);
            for _ in 0..samples(dice.between(0.08, 0.25)) {
                out.push(dice.noise(loudness));
            }
            out.resize(out.len() + samples(dice.between(0.02, 0.06)), 0.0);
        }
    }

    pub(crate) fn talk(seconds: f32, seed: u64, level: f32) -> Vec<f32> {
        let mut dice = Dice(seed);
        let mut out = Vec::new();
        while out.len() < samples(seconds) {
            let seconds = dice.between(0.3, 1.5);
            say(&mut dice, seconds, level, &mut out);
            out.resize(out.len() + samples(dice.between(0.1, 0.8)), 0.0);
        }
        out.truncate(samples(seconds));
        out
    }

    fn turns(seconds: f32, seed: u64, levels: [f32; 2]) -> (Vec<f32>, Vec<f32>) {
        let mut dice = Dice(seed);
        let (mut first, mut second) = (Vec::new(), Vec::new());
        while first.len() < samples(seconds) {
            for (turn, level) in levels.into_iter().enumerate() {
                let (speaking, quiet) = if turn == 0 { (&mut first, &mut second) } else { (&mut second, &mut first) };
                let seconds = dice.between(0.3, 1.5);
                say(&mut dice, seconds, level, speaking);
                speaking.resize(speaking.len() + samples(dice.between(0.1, 0.3)), 0.0);
                quiet.resize(speaking.len(), 0.0);
            }
        }
        first.truncate(samples(seconds));
        second.truncate(samples(seconds));
        (first, second)
    }

    pub(crate) fn played_back(call: &[f32], delay_ms: f32, gain: f32) -> Vec<f32> {
        let delay = samples(delay_ms / 1000.0);
        (0..call.len()).map(|i| if i < delay { 0.0 } else { gain * call[i - delay] }).collect()
    }

    fn room(length: usize, seed: u64) -> Vec<f32> {
        let mut dice = Dice(seed);
        (0..length).map(|_| dice.noise(0.0003)).collect()
    }

    fn plus(a: &[f32], b: &[f32]) -> Vec<f32> {
        a.iter().zip(b).map(|(x, y)| x + y).collect()
    }

    fn until_then_from(before: Vec<f32>, after: Vec<f32>, seconds: f32) -> Vec<f32> {
        before[..samples(seconds)].iter().chain(&after[samples(seconds)..]).copied().collect()
    }

    fn as_heard(mic: &[f32], call: &[f32]) -> Vec<f32> {
        let mut rule = Loudspeakers::default();
        let mut heard = Vec::new();
        for (m, c) in mic.chunks(ANALYSIS_STEP).zip(call.chunks(ANALYSIS_STEP)) {
            rule.hear(Track::System, c);
            rule.hear(Track::Mic, m);
            let mut copy = m.to_vec();
            rule.leave_out(&mut copy, heard.len() as u64);
            heard.extend(copy);
        }
        heard
    }

    fn left_out(heard: &[f32], part: &[f32], from_s: f32, to_s: f32) -> f32 {
        let range = samples(from_s)..samples(to_s);
        let sounding: Vec<usize> = range.filter(|i| part[*i] != 0.0).collect();
        sounding.iter().filter(|i| heard[**i] == 0.0).count() as f32 / sounding.len() as f32
    }

    #[test]
    fn the_calls_sound_from_the_speakers_is_left_out_of_the_microphone() {
        let call = talk(60.0, 1, 0.05);
        let echo = played_back(&call, 17.0, 0.3);
        let heard = as_heard(&plus(&echo, &room(call.len(), 2)), &call);
        assert!(left_out(&heard, &echo, 20.0, 60.0) > 0.9);
    }

    #[test]
    fn my_words_after_the_other_persons_stay() {
        let (call, me) = turns(60.0, 3, [0.05, 0.005]);
        let echo = played_back(&call, 17.0, 0.3);
        let heard = as_heard(&plus(&plus(&echo, &me), &room(call.len(), 4)), &call);
        assert!(left_out(&heard, &echo, 20.0, 60.0) > 0.8);
        assert!(left_out(&heard, &me, 20.0, 60.0) < 0.05);
    }

    #[test]
    fn with_headphones_the_microphone_is_left_alone() {
        let call = talk(60.0, 5, 0.05);
        let mic = plus(&talk(60.0, 6, 0.05), &room(call.len(), 7));
        assert_eq!(as_heard(&mic, &call), mic);
    }

    #[test]
    fn my_voice_coming_back_on_the_call_later_is_not_taken_for_the_speakers() {
        let mic = plus(&talk(60.0, 8, 0.05), &room(samples(60.0), 9));
        let call = played_back(&mic, 220.0, 0.5);
        assert_eq!(as_heard(&mic, &call), mic);
    }

    #[test]
    fn another_delay_and_volume_are_learned_during_the_call() {
        let call = talk(120.0, 10, 0.05);
        let echo = until_then_from(played_back(&call, 20.0, 0.1), played_back(&call, 300.0, 0.3), 60.0);
        let heard = as_heard(&plus(&echo, &room(call.len(), 11)), &call);
        assert!(left_out(&heard, &echo, 30.0, 60.0) > 0.9);
        assert!(left_out(&heard, &echo, 90.0, 120.0) > 0.9);
    }

    #[test]
    fn headphones_halfway_switch_the_rule_off() {
        let call = talk(120.0, 12, 0.05);
        let me = until_then_from(vec![0.0; call.len()], talk(120.0, 13, 0.015), 60.0);
        let echo = until_then_from(played_back(&call, 17.0, 0.3), vec![0.0; call.len()], 60.0);
        let heard = as_heard(&plus(&plus(&echo, &me), &room(call.len(), 14)), &call);
        assert!(left_out(&heard, &echo, 30.0, 60.0) > 0.9);
        assert!(left_out(&heard, &me, 90.0, 120.0) < 0.01);
    }

    #[test]
    fn a_louder_speaker_is_followed() {
        let call = talk(120.0, 15, 0.05);
        let echo = until_then_from(played_back(&call, 17.0, 0.1), played_back(&call, 17.0, 0.3), 60.0);
        let heard = as_heard(&plus(&echo, &room(call.len(), 16)), &call);
        assert!(left_out(&heard, &echo, 90.0, 120.0) > 0.9);
    }

    #[test]
    fn my_sentence_is_not_held_back_when_the_calls_sound_arrives_late() {
        let call = talk(31.0, 17, 0.05);
        let echo = played_back(&call, 17.0, 0.3);
        let mic = plus(&echo, &room(call.len(), 18));
        let mut rule = Loudspeakers::default();
        rule.hear(Track::System, &call[..samples(30.0)]);
        rule.hear(Track::Mic, &mic);
        let mut heard = mic[samples(29.0)..].to_vec();
        rule.leave_out(&mut heard, samples(29.0) as u64);
        let unknown = samples(1.02);
        assert_eq!(heard[unknown..], mic[samples(29.0) + unknown..]);
        let known: Vec<f32> = std::iter::repeat_n(0.0, samples(29.0)).chain(heard[..samples(1.0)].iter().copied()).collect();
        assert!(left_out(&known, &echo, 29.0, 30.0) > 0.8);
    }

    #[test]
    fn one_broken_sample_from_the_call_does_not_silence_my_words_after_it() {
        let (mut call, me) = turns(60.0, 3, [0.05, 0.005]);
        let echo = played_back(&call, 17.0, 0.3);
        call[samples(30.0)] = f32::INFINITY;
        let mic = plus(&plus(&echo, &me), &room(call.len(), 4));
        let mut rule = Loudspeakers::default();
        rule.hear(Track::System, &call);
        rule.hear(Track::Mic, &mic);
        let mut pending = mic[samples(29.0)..].to_vec();
        rule.leave_out(&mut pending, samples(29.0) as u64);
        let heard: Vec<f32> = std::iter::repeat_n(0.0, samples(29.0)).chain(pending).collect();
        assert!(left_out(&heard, &echo, 31.0, 60.0) > 0.8);
        assert!(left_out(&heard, &me, 31.0, 60.0) < 0.05);
    }
}
