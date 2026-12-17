#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Speech {
    pub start: f32,
    pub end: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct Tuning {
    pub end_silence: f32,
    pub keep_when_silent: f32,
    pub partial_min_speech: f32,
    pub open_segment_gap: f32,
    pub longest_sentence: f32,
    pub same_turn_gap: f32,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            end_silence: 0.6,
            keep_when_silent: 0.5,
            partial_min_speech: 0.7,
            open_segment_gap: 0.2,
            longest_sentence: 20.0,
            same_turn_gap: 0.8,
        }
    }
}

impl Tuning {
    pub fn nothing_more_will_come() -> Self {
        Self { end_silence: f32::NEG_INFINITY, ..Self::default() }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Decision {
    pub finalize: Vec<Speech>,
    pub drop_before: f32,
    pub ongoing_from: Option<f32>,
}

pub fn decide(speech: &[Speech], buffered: f32, tuning: &Tuning) -> Decision {
    let Some(last) = speech.last() else {
        return Decision {
            drop_before: (buffered - tuning.keep_when_silent).max(0.0),
            ..Decision::default()
        };
    };
    let still_talking = buffered - last.end < tuning.end_silence
        && buffered - last.start <= tuning.longest_sentence;
    let finished = if still_talking { &speech[..speech.len() - 1] } else { speech };
    let mut finalize: Vec<Speech> = Vec::new();
    for part in finished {
        match finalize.last_mut() {
            Some(turn) if part.start - turn.end < tuning.same_turn_gap => turn.end = part.end,
            _ => finalize.push(*part),
        }
    }
    let mut talking_since = last.start;
    if still_talking
        && let Some(turn) = finalize.pop_if(|turn| last.start - turn.end < tuning.same_turn_gap && buffered - turn.start <= tuning.longest_sentence)
    {
        talking_since = turn.start;
    }
    let segment_closed = buffered - last.end > tuning.open_segment_gap;
    let ongoing_from = (still_talking && !segment_closed && buffered - talking_since >= tuning.partial_min_speech).then_some(talking_since);
    let drop_before = finalize.last().map_or(0.0, |turn| turn.end);
    Decision { finalize, drop_before, ongoing_from }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(start: f32, end: f32) -> Speech {
        Speech { start, end }
    }

    #[test]
    fn silence_is_trimmed_to_a_short_tail() {
        let d = decide(&[], 4.0, &Tuning::default());
        assert_eq!(d, Decision { finalize: Vec::new(), drop_before: 3.5, ongoing_from: None });
    }

    #[test]
    fn a_sentence_followed_by_a_pause_is_finalized() {
        let d = decide(&[s(0.4, 2.0)], 2.8, &Tuning::default());
        assert_eq!(d.finalize, [s(0.4, 2.0)]);
        assert_eq!(d.drop_before, 2.0);
        assert_eq!(d.ongoing_from, None);
    }

    #[test]
    fn speech_still_running_is_not_cut() {
        let d = decide(&[s(0.4, 2.7)], 2.8, &Tuning::default());
        assert_eq!(d.finalize, []);
        assert_eq!(d.drop_before, 0.0);
        assert_eq!(d.ongoing_from, Some(0.4));
    }

    #[test]
    fn earlier_sentences_are_finalized_while_the_last_one_continues() {
        let d = decide(&[s(0.2, 1.5), s(2.1, 3.0), s(4.0, 6.9)], 7.0, &Tuning::default());
        assert_eq!(d.finalize, [s(0.2, 3.0)]);
        assert_eq!(d.drop_before, 3.0);
        assert_eq!(d.ongoing_from, Some(4.0));
    }

    #[test]
    fn a_sentence_that_runs_on_after_a_short_pause_waits_for_the_rest() {
        let running_on = decide(&[s(0.2, 2.9), s(3.3, 4.5)], 4.6, &Tuning::default());
        assert_eq!(running_on, Decision { finalize: Vec::new(), drop_before: 0.0, ongoing_from: Some(0.2) });
        let paused = decide(&[s(0.2, 2.9), s(3.3, 4.5)], 5.3, &Tuning::default());
        assert_eq!(paused.finalize, [s(0.2, 4.5)]);
    }

    #[test]
    fn only_the_sentence_right_before_waits_for_what_is_being_said() {
        let d = decide(&[s(0.2, 1.5), s(3.0, 5.0), s(5.4, 6.9)], 7.0, &Tuning::default());
        assert_eq!(d, Decision { finalize: vec![s(0.2, 1.5)], drop_before: 1.5, ongoing_from: Some(3.0) });
    }

    #[test]
    fn someone_who_keeps_running_on_is_still_cut_at_the_limit() {
        let d = decide(&[s(1.0, 20.5), s(20.9, 21.9)], 22.0, &Tuning::default());
        assert_eq!(d.finalize, [s(1.0, 20.5)]);
        assert_eq!(d.ongoing_from, Some(20.9));
    }

    #[test]
    fn a_sentence_that_never_pauses_is_cut_at_the_limit() {
        let d = decide(&[s(1.0, 21.9)], 22.0, &Tuning::default());
        assert_eq!(d.finalize, [s(1.0, 21.9)]);
        assert_eq!(d.ongoing_from, None);
    }

    #[test]
    fn sounds_far_apart_stay_separate_turns_with_their_own_start_times() {
        let d = decide(&[s(1.1, 1.8), s(4.2, 9.3)], 10.0, &Tuning::default());
        assert_eq!(d.finalize, [s(1.1, 1.8), s(4.2, 9.3)]);
        assert_eq!(d.drop_before, 9.3);
    }

    #[test]
    fn speech_still_running_when_recording_stops_is_kept() {
        let ended = Tuning::nothing_more_will_come();
        assert_eq!(decide(&[s(0.2, 1.0), s(1.3, 2.0)], 2.0, &ended).finalize, [s(0.2, 2.0)]);
        assert_eq!(decide(&[s(1.0, 2.03)], 2.0, &ended).finalize, [s(1.0, 2.03)]);
        assert_eq!(decide(&[s(1.0, 30.0)], 30.0, &ended).ongoing_from, None);
    }

    #[test]
    fn seven_tenths_of_a_second_of_speech_get_a_preview() {
        let d = decide(&[s(0.2, 0.9)], 0.95, &Tuning::default());
        assert_eq!(d.ongoing_from, Some(0.2));
    }

    #[test]
    fn a_draft_is_asked_while_the_speech_detectors_segment_is_open_but_not_once_it_has_closed_it() {
        assert_eq!(decide(&[s(0.2, 2.0)], 2.003, &Tuning::default()).ongoing_from, Some(0.2));
        assert_eq!(decide(&[s(0.2, 2.0)], 2.35, &Tuning::default()).ongoing_from, None);
    }

    #[test]
    fn a_sentence_whose_segment_has_closed_is_still_finalized_after_six_tenths_of_silence() {
        assert_eq!(decide(&[s(0.2, 2.0)], 2.35, &Tuning::default()).finalize, []);
        assert_eq!(decide(&[s(0.2, 2.0)], 2.65, &Tuning::default()).finalize, [s(0.2, 2.0)]);
    }

    #[test]
    fn a_speaker_who_resumes_after_the_segment_closed_gets_drafts_again() {
        let d = decide(&[s(0.2, 2.0), s(2.45, 3.0)], 3.0, &Tuning::default());
        assert_eq!((d.finalize, d.ongoing_from), (Vec::new(), Some(0.2)));
    }

    #[test]
    fn a_just_started_word_gets_no_preview() {
        let d = decide(&[s(0.2, 0.7)], 0.8, &Tuning::default());
        assert_eq!(d.ongoing_from, None);
    }
}
