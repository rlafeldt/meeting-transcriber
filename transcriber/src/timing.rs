use std::collections::BTreeMap;
use std::fmt::Write;

use crate::agreement::{Agreement, Fit, agreed, compared_words};
use crate::session::SENTENCE_PADDING;

#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct Seen {
    pub at: f32,
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    pub start_s: f32,
    pub end_s: f32,
    pub text: String,
    pub partial: bool,
    pub calls: usize,
    pub waited_s: f32,
    pub busy_s: f32,
    pub draft: String,
    pub stopped: bool,
}

pub fn read(timeline: &str) -> Result<Vec<Seen>, String> {
    timeline.lines().filter(|line| !line.trim().is_empty()).map(|line| serde_json::from_str(line).map_err(|e| e.to_string())).collect()
}

fn kept_in(a: &[String], b: &[String]) -> Vec<bool> {
    let mut longest = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            longest[i][j] = if a[i] == b[j] { longest[i + 1][j + 1] + 1 } else { longest[i + 1][j].max(longest[i][j + 1]) };
        }
    }
    let mut kept = vec![false; a.len()];
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            kept[i] = true;
            (i, j) = (i + 1, j + 1);
        } else if longest[i + 1][j] >= longest[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    kept
}

fn changed_in(a: &[String], b: &[String]) -> usize {
    kept_in(a, b).iter().filter(|kept| !**kept).count()
}

#[derive(Debug, Default, PartialEq)]
pub struct Timing {
    pub first_draft_s: Vec<f32>,
    pub first_draft_asked_after_speech_s: Vec<f32>,
    pub first_draft_waited_for_the_model_s: Vec<f32>,
    pub first_draft_model_call_s: Vec<f32>,
    pub first_drafts_sharing_no_word_with_the_final: usize,
    pub sentences: usize,
    pub sentences_without_draft: usize,
    pub draft_gap_s: Vec<f32>,
    pub final_late_s: Vec<f32>,
    pub settled_words: usize,
    pub settled_words_a_draft_changed: usize,
    pub settled_words_the_final_changed: usize,
    pub shown_words: usize,
    pub shown_words_the_next_draft_changed: usize,
    pub draft_calls: usize,
    pub final_calls: usize,
    pub draft_busy_s: f32,
    pub final_busy_s: f32,
    pub replay_s: f32,
    pub drafts_after_settled: usize,
    pub drafts_anchored: usize,
    pub drafts_cut: usize,
    pub final_waited_for_the_model_s: Vec<f32>,
    pub final_waited_behind_a_stopped_draft_s: Vec<f32>,
    pub drafts_stopped_of_asked: BTreeMap<String, (usize, usize)>,
    pub most_drafts_stopped_in_a_row: usize,
    pub drafts_held_in_a_pause: BTreeMap<String, usize>,
}

fn sentence_of(id: &str) -> String {
    id.splitn(3, '-').take(2).collect::<Vec<_>>().join("-")
}

fn track_of(id: &str) -> &str {
    id.split('-').next().unwrap_or_default()
}

#[derive(Default)]
struct Sentence<'a> {
    drafts: Vec<&'a Seen>,
    draft_jobs: Vec<&'a Seen>,
    finals: Vec<&'a Seen>,
}

impl Timing {
    pub fn measure(mut self, timeline: &[Seen]) -> Self {
        self.replay_s += timeline.iter().map(|seen| seen.at).fold(0.0, f32::max);
        let mut sentences: BTreeMap<String, Sentence> = BTreeMap::new();
        let mut stopped_in_a_row: BTreeMap<&str, usize> = BTreeMap::new();
        let mut last_draft_stopped = false;
        for seen in timeline {
            match seen.kind.as_str() {
                "heard" if seen.partial => {
                    self.draft_calls += seen.calls;
                    self.draft_busy_s += seen.busy_s;
                    let (stopped, asked) = self.drafts_stopped_of_asked.entry(track_of(&seen.id).to_string()).or_default();
                    *asked += 1;
                    let in_a_row = stopped_in_a_row.entry(track_of(&seen.id)).or_default();
                    if seen.stopped {
                        *stopped += 1;
                        *in_a_row += 1;
                        self.most_drafts_stopped_in_a_row = self.most_drafts_stopped_in_a_row.max(*in_a_row);
                    } else {
                        *in_a_row = 0;
                        sentences.entry(sentence_of(&seen.id)).or_default().draft_jobs.push(seen);
                    }
                    last_draft_stopped = seen.stopped;
                }
                "heard" => {
                    self.final_calls += seen.calls;
                    self.final_busy_s += seen.busy_s;
                    self.final_waited_for_the_model_s.push(seen.waited_s);
                    if last_draft_stopped {
                        self.final_waited_behind_a_stopped_draft_s.push(seen.waited_s);
                    }
                }
                "draft_held" => *self.drafts_held_in_a_pause.entry(track_of(&seen.id).to_string()).or_default() += 1,
                "line" if !seen.text.is_empty() => {
                    let sentence = sentences.entry(sentence_of(&seen.id)).or_default();
                    if seen.partial {
                        sentence.drafts.push(seen);
                    } else {
                        sentence.finals.push(seen);
                    }
                }
                _ => {}
            }
        }
        for sentence in sentences.values() {
            let mut agreement = Agreement::default();
            for job in &sentence.draft_jobs {
                if let Some(fit) = agreement.show(1, job.start_s, &job.draft).1 {
                    self.drafts_after_settled += 1;
                    match fit {
                        Fit::Anchored => self.drafts_anchored += 1,
                        Fit::Cut => self.drafts_cut += 1,
                        Fit::BeginsWithSettled => {}
                    }
                }
            }
            if sentence.finals.is_empty() {
                continue;
            }
            self.sentences += 1;
            self.final_late_s.extend(sentence.finals.iter().map(|f| f.at - f.end_s));
            let Some(first) = sentence.drafts.first() else {
                self.sentences_without_draft += 1;
                continue;
            };
            let speech_began = first.start_s + SENTENCE_PADDING;
            self.first_draft_s.push(first.at - speech_began);
            if let Some(job) = sentence.draft_jobs.iter().find(|job| job.at >= first.at) {
                let asked = job.at - job.busy_s - job.waited_s;
                self.first_draft_asked_after_speech_s.push(asked - speech_began);
                self.first_draft_waited_for_the_model_s.push(job.waited_s);
                self.first_draft_model_call_s.push(job.busy_s);
            }
            self.draft_gap_s.extend(sentence.drafts.windows(2).map(|pair| pair[1].at - pair[0].at));
            let drafts: Vec<Vec<String>> = sentence.drafts.iter().map(|d| compared_words(&d.text)).collect();
            let final_words = compared_words(&sentence.finals.iter().map(|f| f.text.as_str()).collect::<Vec<_>>().join(" "));
            if !drafts[0].iter().any(|word| final_words.contains(word)) {
                self.first_drafts_sharing_no_word_with_the_final += 1;
            }
            for pair in drafts.windows(2) {
                self.shown_words += pair[0].len();
                self.shown_words_the_next_draft_changed += changed_in(&pair[0], &pair[1]);
            }
            let mut settled: Vec<String> = Vec::new();
            let mut changed_later = Vec::new();
            for (k, pair) in drafts.windows(2).enumerate() {
                if let Some(newly) = pair[1].get(settled.len()..agreed(&pair[0], &pair[1]).max(settled.len())) {
                    settled.extend(newly.iter().cloned());
                }
                changed_later.resize(settled.len(), false);
                if let Some(next) = drafts.get(k + 2) {
                    for (changed, kept) in changed_later.iter_mut().zip(kept_in(&settled, next)) {
                        *changed |= !kept;
                    }
                }
            }
            self.settled_words += settled.len();
            self.settled_words_a_draft_changed += changed_later.iter().filter(|changed| **changed).count();
            self.settled_words_the_final_changed += changed_in(&settled, &final_words);
        }
        self
    }
}

fn percentile(values: &[f32], p: f32) -> Option<f32> {
    let mut sorted = values.to_vec();
    sorted.sort_by(f32::total_cmp);
    let rank = ((p / 100.0) * sorted.len() as f32).ceil() as usize;
    sorted.get(rank.max(1) - 1).copied()
}

fn spread(values: &[f32]) -> String {
    let show = |p: f32| percentile(values, p).map_or("-".into(), |v| format!("{v:.2}"));
    format!("p50 {} p90 {} max {} (n {})", show(50.0), show(90.0), show(100.0), values.len())
}

fn share(part: usize, whole: usize) -> String {
    format!("{part} of {whole}")
}

pub fn report(timing: &Timing) -> String {
    let busy_s = timing.draft_busy_s + timing.final_busy_s;
    let mut out = String::new();
    let _ = writeln!(out, "speech start to first draft s: {}", spread(&timing.first_draft_s));
    let _ = writeln!(out, "  of which asked after speech start s: {}", spread(&timing.first_draft_asked_after_speech_s));
    let _ = writeln!(out, "  of which waited for the model s: {}", spread(&timing.first_draft_waited_for_the_model_s));
    let _ = writeln!(out, "  of which the model call s: {}", spread(&timing.first_draft_model_call_s));
    let with_draft = timing.sentences - timing.sentences_without_draft;
    let _ = writeln!(out, "sentences with a draft: {}", share(with_draft, timing.sentences));
    let _ = writeln!(out, "first drafts sharing no word with their final: {}", share(timing.first_drafts_sharing_no_word_with_the_final, with_draft));
    let _ = writeln!(out, "gap between drafts s: {}", spread(&timing.draft_gap_s));
    let _ = writeln!(out, "sentence end to final s: {}", spread(&timing.final_late_s));
    let _ = writeln!(out, "  finals waited for the model s: {}", spread(&timing.final_waited_for_the_model_s));
    let _ = writeln!(out, "  of which behind a stopped draft s: {}", spread(&timing.final_waited_behind_a_stopped_draft_s));
    let stopped: Vec<String> = timing.drafts_stopped_of_asked.iter().map(|(track, (stopped, asked))| format!("{track} {}", share(*stopped, *asked))).collect();
    let stopped = if stopped.is_empty() { "-".to_string() } else { stopped.join(", ") };
    let _ = writeln!(out, "drafts stopped for a final: {stopped} (most in a row on one track {})", timing.most_drafts_stopped_in_a_row);
    let held: Vec<String> = timing.drafts_held_in_a_pause.iter().map(|(track, held)| format!("{track} {held}")).collect();
    let held = if held.is_empty() { "-".to_string() } else { held.join(", ") };
    let _ = writeln!(out, "drafts not asked because the speech detector closed the sentence: {held}");
    let _ = writeln!(out, "settled words a later shown draft changed: {}", share(timing.settled_words_a_draft_changed, timing.settled_words));
    let not_beginning = timing.drafts_anchored + timing.drafts_cut;
    let _ = writeln!(out, "drafts not beginning with the settled words: {} (anchor placed {}, cut {})", share(not_beginning, timing.drafts_after_settled), timing.drafts_anchored, timing.drafts_cut);
    let _ = writeln!(out, "settled words the final changed: {}", share(timing.settled_words_the_final_changed, timing.settled_words));
    let _ = writeln!(out, "shown words the next draft changed: {}", share(timing.shown_words_the_next_draft_changed, timing.shown_words));
    let _ = writeln!(out, "model calls: {} drafts, {} finals", timing.draft_calls, timing.final_calls);
    let _ = writeln!(out, "model busy s: {:.1} drafts, {:.1} finals", timing.draft_busy_s, timing.final_busy_s);
    let _ = writeln!(out, "model busy share of the replay: {:.0}% of {:.0} s", 100.0 * busy_s / timing.replay_s.max(f32::EPSILON), timing.replay_s);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Track;
    use crate::session::Event;

    fn draft(at: f32, text: &str) -> Seen {
        Seen { at, kind: "line".into(), id: "system-1".into(), start_s: 1.0 - SENTENCE_PADDING, end_s: at, text: text.into(), partial: true, ..Seen::default() }
    }

    fn final_line(at: f32, id: &str, end_s: f32, text: &str) -> Seen {
        Seen { at, kind: "line".into(), id: id.into(), end_s, text: text.into(), ..Seen::default() }
    }

    #[test]
    fn the_events_a_replay_writes_are_the_ones_the_report_reads() {
        let line = |partial, text: &str| Event::Line { id: "system-1".into(), track: Track::System, speaker: "Ana Lima".into(), start_s: 1.0, end_s: 3.0, text: text.into(), partial };
        let heard = |partial, stopped| Event::Heard { id: "system-1".into(), track: Track::System, partial, start_s: 1.0, draft: String::new(), calls: 1, waited_s: 0.1, busy_s: 0.5, stopped };
        let timeline = [line(true, "Bom"), heard(true, true), heard(false, false), line(false, "Bom dia.")].iter().map(|event| serde_json::to_string(event).unwrap()).collect::<Vec<_>>().join("\n");
        let timing = Timing::default().measure(&read(&timeline).unwrap());
        assert_eq!((timing.sentences, timing.sentences_without_draft, timing.final_calls), (1, 0, 1));
        assert_eq!(timing.drafts_stopped_of_asked["system"], (1, 1));
        let held = serde_json::to_string(&Event::DraftHeld { id: "mic-2".into(), track: Track::Mic }).unwrap();
        let timing = Timing::default().measure(&read(&held).unwrap());
        assert!(report(&timing).contains("drafts not asked because the speech detector closed the sentence: mic 1"));
    }

    #[test]
    fn a_timeline_from_before_drafts_could_be_stopped_reads_as_none_stopped() {
        let timeline = r#"{"at":1.0,"type":"heard","id":"mic-1","partial":true,"calls":1}"#;
        assert_eq!(Timing::default().measure(&read(timeline).unwrap()).drafts_stopped_of_asked["mic"], (0, 1));
    }

    #[test]
    fn a_final_queued_while_a_draft_ran_is_timed_from_queued_to_the_model_being_free() {
        let heard = |id: &str, partial, stopped, waited_s| Seen { at: 5.0, kind: "heard".into(), id: id.into(), partial, stopped, waited_s, ..Seen::default() };
        let timeline = [
            heard("mic-1", true, true, 0.0),
            heard("system-1", false, false, 0.2),
            heard("mic-1", true, true, 0.0),
            heard("mic-1", true, true, 0.0),
            heard("system-2", false, false, 0.1),
            heard("mic-1", true, false, 0.0),
            heard("system-3", false, false, 0.6),
        ];
        let timing = Timing::default().measure(&timeline);
        assert_eq!(timing.final_waited_for_the_model_s, [0.2, 0.1, 0.6]);
        assert_eq!(timing.final_waited_behind_a_stopped_draft_s, [0.2, 0.1]);
        assert_eq!((timing.drafts_stopped_of_asked["mic"], timing.most_drafts_stopped_in_a_row), ((3, 4), 3));
        assert!(report(&timing).contains("drafts stopped for a final: mic 3 of 4 (most in a row on one track 3)"));
    }

    #[test]
    fn every_final_queued_behind_one_stopped_draft_counts_as_waiting_behind_it() {
        let heard = |id: &str, partial, stopped, waited_s| Seen { at: 5.0, kind: "heard".into(), id: id.into(), partial, stopped, waited_s, ..Seen::default() };
        let timeline = [heard("mic-1", true, true, 0.0), heard("system-1", false, false, 0.2), heard("mic-1", false, false, 0.9)];
        assert_eq!(Timing::default().measure(&timeline).final_waited_behind_a_stopped_draft_s, [0.2, 0.9]);
    }

    #[test]
    fn a_timeline_without_drafts_reports_no_stopped_drafts_plainly() {
        assert!(report(&Timing::default()).contains("drafts stopped for a final: - (most in a row on one track 0)"));
    }

    #[test]
    fn a_stopped_draft_is_not_taken_for_the_job_behind_the_first_shown_draft() {
        let job = |at, stopped, waited_s| Seen { at, kind: "heard".into(), id: "system-1".into(), partial: true, calls: 1, stopped, waited_s, ..Seen::default() };
        let timing = Timing::default().measure(&[job(2.3, true, 0.9), draft(2.5, "Bom"), job(2.6, false, 0.3), final_line(6.0, "system-1", 5.2, "Bom dia.")]);
        assert_eq!(timing.first_draft_waited_for_the_model_s, [0.3]);
    }

    #[test]
    fn drafts_after_something_settled_are_counted_by_how_they_fit_the_settled_words() {
        let job = |at, draft: &str| Seen { at, kind: "heard".into(), id: "system-1".into(), partial: true, draft: draft.into(), ..Seen::default() };
        let timeline = [
            job(2.5, "Bom dia, Ana"),
            job(3.5, "bom dia Ana Lima"),
            job(4.5, "Oi, bom dia Ana Lima"),
            job(5.5, "Boa tarde, Rui"),
            job(6.5, "Bom dia Ana Lima chegou"),
        ];
        let timing = Timing::default().measure(&timeline);
        assert_eq!((timing.drafts_after_settled, timing.drafts_anchored, timing.drafts_cut), (3, 1, 1));
        assert!(report(&timing).contains("drafts not beginning with the settled words: 2 of 3 (anchor placed 1, cut 1)"));
    }

    #[test]
    fn words_are_compared_without_case_or_punctuation() {
        assert_eq!(compared_words("Bom dia, Ana Lima!"), ["bom", "dia", "ana", "lima"]);
        assert_eq!(agreed(&compared_words("Bom dia, Ana."), &compared_words("bom dia Rui")), 2);
    }

    #[test]
    fn a_word_two_drafts_agreed_on_and_a_later_draft_changed_is_counted() {
        let timeline = [
            draft(2.5, "Bom dia"),
            draft(3.5, "Bom dia Ana"),
            draft(4.5, "Bom tia Ana Lima"),
            final_line(6.0, "system-1", 5.0, "Bom dia, Ana Lima."),
        ];
        let timing = Timing::default().measure(&timeline);
        assert_eq!(timing.settled_words, 2);
        assert_eq!(timing.settled_words_a_draft_changed, 1);
        assert_eq!(timing.settled_words_the_final_changed, 0);
        assert_eq!(timing.shown_words_the_next_draft_changed, 1);
        assert_eq!(timing.shown_words, 5);
    }

    #[test]
    fn a_draft_shorter_than_the_settled_words_settles_nothing_more() {
        let timeline = [draft(2.5, "Bom dia Ana"), draft(3.5, "Bom dia Ana"), draft(4.5, "Oi"), draft(5.5, "Oi"), final_line(6.0, "system-1", 5.0, "Bom dia, Ana.")];
        let timing = Timing::default().measure(&timeline);
        assert_eq!((timing.settled_words, timing.settled_words_a_draft_changed), (3, 3));
    }

    #[test]
    fn a_word_the_final_inserted_does_not_count_the_settled_words_after_it_as_changed() {
        let timeline = [draft(2.5, "bom dia Ana"), draft(3.5, "bom dia Ana"), final_line(6.0, "system-1", 5.0, "Oi, bom dia, Ana.")];
        let timing = Timing::default().measure(&timeline);
        assert_eq!((timing.settled_words, timing.settled_words_the_final_changed), (3, 0));
        assert_eq!(timing.first_drafts_sharing_no_word_with_the_final, 0);
    }

    #[test]
    fn a_first_draft_in_another_language_shares_no_word_with_its_final() {
        let timeline = [draft(2.5, "Good morning"), final_line(6.0, "system-1", 5.0, "Bom dia.")];
        assert_eq!(Timing::default().measure(&timeline).first_drafts_sharing_no_word_with_the_final, 1);
    }

    #[test]
    fn the_first_drafts_time_splits_into_asking_waiting_and_the_model_call() {
        let job = Seen { at: 2.6, kind: "heard".into(), id: "system-1".into(), partial: true, calls: 1, waited_s: 0.3, busy_s: 0.7, ..Seen::default() };
        let timing = Timing::default().measure(&[draft(2.5, "Bom"), job, final_line(6.0, "system-1", 5.2, "Bom dia.")]);
        assert!((timing.first_draft_asked_after_speech_s[0] - 0.6).abs() < 1e-4);
        assert_eq!(timing.first_draft_waited_for_the_model_s, [0.3]);
        assert_eq!(timing.first_draft_model_call_s, [0.7]);
    }

    #[test]
    fn latency_runs_from_speech_start_to_the_first_draft_and_from_speech_end_to_the_final() {
        let timeline = [draft(2.5, "Bom"), draft(3.5, "Bom dia"), final_line(6.0, "system-1", 5.2, "Bom dia.")];
        let timing = Timing::default().measure(&timeline);
        assert!((timing.first_draft_s[0] - 1.5).abs() < 1e-4);
        assert_eq!(timing.draft_gap_s, [1.0]);
        assert!((timing.final_late_s[0] - 0.8).abs() < 1e-4);
    }

    #[test]
    fn a_sentence_split_between_two_speakers_is_one_sentence_with_two_finals() {
        let timeline = [final_line(6.0, "system-1", 3.0, "Bom dia."), final_line(7.0, "system-1-1", 5.0, "Oi."), final_line(8.0, "mic-1", 7.5, "Tudo bem?")];
        let timing = Timing::default().measure(&timeline);
        assert_eq!(timing.sentences_without_draft, 2);
        assert_eq!(timing.final_late_s, [0.5, 3.0, 2.0]);
    }

    #[test]
    fn model_time_is_kept_apart_for_drafts_and_finals() {
        let heard = |partial, busy_s| Seen { at: 10.0, kind: "heard".into(), partial, calls: 1, busy_s, ..Seen::default() };
        let timing = Timing::default().measure(&[heard(true, 0.7), heard(true, 0.8), heard(false, 1.5)]);
        assert_eq!((timing.draft_calls, timing.final_calls), (2, 1));
        assert!((timing.draft_busy_s - 1.5).abs() < 1e-4);
        assert!(report(&timing).contains("model busy share of the replay: 30% of 10 s"));
    }

    #[test]
    fn every_percentile_is_printed_with_its_count() {
        assert_eq!(spread(&[3.0, 1.0, 2.0]), "p50 2.00 p90 3.00 max 3.00 (n 3)");
        assert_eq!(spread(&[]), "p50 - p90 - max - (n 0)");
    }
}
