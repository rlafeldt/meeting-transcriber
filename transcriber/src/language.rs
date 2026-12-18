use crate::Track;

const STAYS_THE_SAME: f32 = 0.9;
const USUAL_LANGUAGE: f32 = 0.9;
const DOUBT: f32 = 0.03;
const ENOUGH_TO_JUDGE_S: f32 = 1.5;

pub fn enough_to_judge(speech_s: f32) -> bool {
    speech_s >= ENOUGH_TO_JUDGE_S
}

#[derive(Debug)]
pub struct CallLanguage {
    belief: Vec<f32>,
    settled: bool,
}

impl CallLanguage {
    pub fn new(languages: usize) -> Self {
        let others = (1.0 - USUAL_LANGUAGE) / languages.saturating_sub(1).max(1) as f32;
        let mut belief = vec![others; languages];
        if let Some(usual) = belief.first_mut() {
            *usual = USUAL_LANGUAGE;
        }
        Self { belief, settled: false }
    }

    pub fn choose(&mut self, sounds_like: &[f32], speech_s: f32, preview: bool) -> usize {
        if self.settled && !preview && !enough_to_judge(speech_s) {
            return self.likeliest();
        }
        let after = self.after(sounds_like, speech_s);
        let chosen = after.likeliest();
        if !preview {
            *self = after;
        }
        chosen
    }

    fn likeliest(&self) -> usize {
        (0..self.belief.len()).max_by(|a, b| self.belief[*a].total_cmp(&self.belief[*b])).unwrap_or(0)
    }

    fn after(&self, sounds_like: &[f32], speech_s: f32) -> Self {
        let others = self.belief.len().saturating_sub(1).max(1) as f32;
        let weight = (speech_s / ENOUGH_TO_JUDGE_S).min(1.0);
        let mut belief: Vec<f32> = self
            .belief
            .iter()
            .zip(sounds_like)
            .map(|(b, score)| {
                let before = b * STAYS_THE_SAME + (1.0 - b) * (1.0 - STAYS_THE_SAME) / others;
                before * (score + DOUBT).powf(weight)
            })
            .collect();
        let total: f32 = belief.iter().sum::<f32>().max(f32::EPSILON);
        belief.iter_mut().for_each(|b| *b /= total);
        Self { belief, settled: self.settled || enough_to_judge(speech_s) }
    }
}

#[derive(Debug, Default)]
pub struct TrackLanguages {
    judged: [Option<usize>; 2],
}

impl TrackLanguages {
    pub fn judged(&self, track: Track) -> Option<usize> {
        self.judged[track.index()]
    }

    pub fn heard(&mut self, track: Track, language: usize, speech_s: f32) {
        if enough_to_judge(speech_s) {
            self.judged[track.index()] = Some(language);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PT: usize = 0;
    const EN: usize = 1;

    fn languages(sentences: &[(f32, f32, f32)]) -> Vec<usize> {
        let mut call = CallLanguage::new(2);
        sentences
            .iter()
            .map(|(speech_s, pt, en)| {
                call = call.after(&[*pt, *en], *speech_s);
                call.likeliest()
            })
            .collect()
    }

    #[test]
    fn short_unclear_replies_in_a_portuguese_call_stay_portuguese() {
        let scores_from_a_real_call = [
            (1.5, 0.200, 0.390),
            (1.6, 0.006, 0.012),
            (1.3, 0.824, 0.040),
            (1.3, 0.917, 0.051),
            (1.1, 0.122, 0.184),
            (3.6, 0.668, 0.014),
            (3.4, 0.873, 0.048),
            (2.1, 0.111, 0.114),
            (0.9, 0.772, 0.008),
        ];
        assert_eq!(languages(&scores_from_a_real_call), [PT; 9]);
    }

    #[test]
    fn a_clear_sentence_in_the_other_language_switches_at_once_and_back() {
        let sentences = [(4.0, 0.98, 0.01), (4.0, 0.98, 0.01), (4.0, 0.01, 0.97), (4.0, 0.97, 0.01)];
        assert_eq!(languages(&sentences), [PT, PT, EN, PT]);
    }

    #[test]
    fn an_english_call_is_english_from_the_first_clear_sentence() {
        assert_eq!(languages(&[(2.0, 0.01, 0.95), (0.8, 0.2, 0.2)]), [EN, EN]);
    }

    #[test]
    fn a_portuguese_preview_in_a_call_believed_english_is_portuguese_and_leaves_the_belief_alone() {
        let mut call = CallLanguage::new(2).after(&[0.05, 0.9], 1.0).after(&[0.1, 0.8], 0.8);
        assert_eq!(call.likeliest(), EN);
        let before = format!("{call:?}");
        assert_eq!(call.choose(&[0.9, 0.05], 2.0, true), PT);
        assert_eq!(format!("{call:?}"), before);
        assert_eq!(call.choose(&[0.9, 0.05], 2.0, false), PT);
        assert_eq!(call.likeliest(), PT);
    }

    #[test]
    fn a_tracks_language_is_the_one_its_latest_piece_long_enough_to_judge_was_in() {
        let mut tracks = TrackLanguages::default();
        tracks.heard(Track::Mic, EN, 1.1);
        assert_eq!(tracks.judged(Track::Mic), None);
        tracks.heard(Track::Mic, PT, 2.0);
        tracks.heard(Track::Mic, EN, 0.9);
        assert_eq!(tracks.judged(Track::Mic), Some(PT));
        assert_eq!(tracks.judged(Track::System), None);
    }

    #[test]
    fn a_speaker_who_switches_language_gets_previews_in_it_from_their_next_long_sentence() {
        let mut tracks = TrackLanguages::default();
        tracks.heard(Track::System, PT, 4.0);
        tracks.heard(Track::System, EN, 3.0);
        assert_eq!(tracks.judged(Track::System), Some(EN));
    }

    #[test]
    fn short_replies_that_sound_english_stay_in_the_language_the_call_has_settled_on() {
        let mut call = CallLanguage::new(2);
        assert_eq!(call.choose(&[0.98, 0.01], 4.0, false), PT);
        let settled = format!("{call:?}");
        for _ in 0..5 {
            assert_eq!(call.choose(&[0.003, 0.9], 0.9, false), PT);
        }
        assert_eq!(format!("{call:?}"), settled);
    }

    #[test]
    fn short_replies_follow_the_call_when_a_long_sentence_changes_its_language() {
        let mut call = CallLanguage::new(2);
        assert_eq!(call.choose(&[0.98, 0.01], 4.0, false), PT);
        assert_eq!(call.choose(&[0.01, 0.97], 4.0, false), EN);
        assert_eq!(call.choose(&[0.3, 0.2], 0.9, false), EN);
    }

    #[test]
    fn until_a_long_sentence_settles_the_call_short_replies_decide_its_language_themselves() {
        let mut call = CallLanguage::new(2);
        assert_eq!(call.choose(&[0.02, 0.9], 1.1, false), EN);
        assert_eq!(call.choose(&[0.9, 0.02], 1.1, false), PT);
    }

    #[test]
    fn a_draft_neither_settles_the_call_nor_is_held_to_its_language() {
        let mut call = CallLanguage::new(2);
        call.choose(&[0.98, 0.01], 4.0, true);
        assert_eq!(call.choose(&[0.02, 0.9], 1.1, false), EN);
        call.choose(&[0.98, 0.01], 4.0, false);
        assert_eq!(call.choose(&[0.001, 0.99], 1.4, true), EN);
    }

    #[test]
    fn one_configured_language_is_always_used() {
        assert_eq!(CallLanguage::new(1).after(&[0.0], 0.2).likeliest(), 0);
    }
}
