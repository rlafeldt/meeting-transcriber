use std::collections::BTreeMap;
use std::fmt::Write;

use crate::session::SENTENCE_PADDING;

#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct Seen {
    pub at: f32,
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    pub track: String,
    pub start_s: f32,
    pub end_s: f32,
    pub text: String,
    pub partial: bool,
    pub calls: usize,
    pub busy_s: f32,
}

pub fn read(timeline: &str) -> Result<Vec<Seen>, String> {
    timeline.lines().filter(|line| !line.trim().is_empty()).map(|line| serde_json::from_str(line).map_err(|e| e.to_string())).collect()
}

pub fn words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase())
        .filter(|word| !word.is_empty())
        .collect()
}

pub fn agreed(a: &[String], b: &[String]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x == y).count()
}

#[derive(Debug, Default, PartialEq)]
pub struct Timing {
    pub first_draft_s: Vec<f32>,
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
}

fn sentence_of(id: &str) -> String {
    id.splitn(3, '-').take(2).collect::<Vec<_>>().join("-")
}

struct Sentence<'a> {
    drafts: Vec<&'a Seen>,
    finals: Vec<&'a Seen>,
}

pub fn measure(timeline: &[Seen]) -> Timing {
    let mut timing = Timing { replay_s: timeline.iter().map(|seen| seen.at).fold(0.0, f32::max), ..Timing::default() };
    let mut sentences: BTreeMap<String, Sentence> = BTreeMap::new();
    for seen in timeline {
        match seen.kind.as_str() {
            "heard" if seen.partial => {
                timing.draft_calls += seen.calls;
                timing.draft_busy_s += seen.busy_s;
            }
            "heard" => {
                timing.final_calls += seen.calls;
                timing.final_busy_s += seen.busy_s;
            }
            "line" if !seen.text.is_empty() => {
                let sentence = sentences.entry(sentence_of(&seen.id)).or_insert(Sentence { drafts: Vec::new(), finals: Vec::new() });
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
        if sentence.finals.is_empty() {
            continue;
        }
        timing.final_late_s.extend(sentence.finals.iter().map(|f| f.at - f.end_s));
        let Some(first) = sentence.drafts.first() else {
            timing.sentences_without_draft += 1;
            continue;
        };
        timing.first_draft_s.push(first.at - (first.start_s + SENTENCE_PADDING));
        timing.draft_gap_s.extend(sentence.drafts.windows(2).map(|pair| pair[1].at - pair[0].at));
        let drafts: Vec<Vec<String>> = sentence.drafts.iter().map(|d| words(&d.text)).collect();
        let final_words = words(&sentence.finals.iter().map(|f| f.text.as_str()).collect::<Vec<_>>().join(" "));
        for pair in drafts.windows(2) {
            timing.shown_words += pair[0].len();
            timing.shown_words_the_next_draft_changed += (0..pair[0].len()).filter(|&i| pair[1].get(i) != Some(&pair[0][i])).count();
        }
        let mut settled: Vec<(usize, &String)> = Vec::new();
        for (k, pair) in drafts.windows(2).enumerate() {
            let newly = settled.len()..agreed(&pair[0], &pair[1]);
            settled.extend(newly.map(|i| (k + 1, &pair[1][i])));
        }
        timing.settled_words += settled.len();
        for (i, (since, word)) in settled.iter().enumerate() {
            if drafts[since + 1..].iter().any(|later| later.get(i) != Some(word)) {
                timing.settled_words_a_draft_changed += 1;
            }
            if final_words.get(i) != Some(word) {
                timing.settled_words_the_final_changed += 1;
            }
        }
    }
    timing
}

pub fn pooled(runs: &[Timing]) -> Timing {
    let mut all = Timing::default();
    for run in runs {
        all.first_draft_s.extend(&run.first_draft_s);
        all.sentences_without_draft += run.sentences_without_draft;
        all.draft_gap_s.extend(&run.draft_gap_s);
        all.final_late_s.extend(&run.final_late_s);
        all.settled_words += run.settled_words;
        all.settled_words_a_draft_changed += run.settled_words_a_draft_changed;
        all.settled_words_the_final_changed += run.settled_words_the_final_changed;
        all.shown_words += run.shown_words;
        all.shown_words_the_next_draft_changed += run.shown_words_the_next_draft_changed;
        all.draft_calls += run.draft_calls;
        all.final_calls += run.final_calls;
        all.draft_busy_s += run.draft_busy_s;
        all.final_busy_s += run.final_busy_s;
        all.replay_s += run.replay_s;
    }
    all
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
    let _ = writeln!(out, "sentences with no draft: {}", timing.sentences_without_draft);
    let _ = writeln!(out, "gap between drafts s: {}", spread(&timing.draft_gap_s));
    let _ = writeln!(out, "sentence end to final s: {}", spread(&timing.final_late_s));
    let _ = writeln!(out, "settled words a later draft changed: {}", share(timing.settled_words_a_draft_changed, timing.settled_words));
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

    fn draft(at: f32, text: &str) -> Seen {
        Seen { at, kind: "line".into(), id: "system-1".into(), start_s: 1.0 - SENTENCE_PADDING, end_s: at, text: text.into(), partial: true, ..Seen::default() }
    }

    fn last(at: f32, id: &str, end_s: f32, text: &str) -> Seen {
        Seen { at, kind: "line".into(), id: id.into(), end_s, text: text.into(), ..Seen::default() }
    }

    #[test]
    fn words_are_compared_without_case_or_punctuation() {
        assert_eq!(words("Bom dia, Ana Lima!"), ["bom", "dia", "ana", "lima"]);
        assert_eq!(agreed(&words("Bom dia, Ana."), &words("bom dia Rui")), 2);
    }

    #[test]
    fn a_word_two_drafts_agreed_on_and_a_later_draft_changed_is_counted() {
        let timeline = [
            draft(2.5, "Bom dia"),
            draft(3.5, "Bom dia Ana"),
            draft(4.5, "Bom tia Ana Lima"),
            last(6.0, "system-1", 5.0, "Bom dia, Ana Lima."),
        ];
        let timing = measure(&timeline);
        assert_eq!(timing.settled_words, 2);
        assert_eq!(timing.settled_words_a_draft_changed, 1);
        assert_eq!(timing.settled_words_the_final_changed, 0);
        assert_eq!(timing.shown_words_the_next_draft_changed, 1);
        assert_eq!(timing.shown_words, 5);
    }

    #[test]
    fn latency_runs_from_speech_start_to_the_first_draft_and_from_speech_end_to_the_final() {
        let timeline = [draft(2.5, "Bom"), draft(3.5, "Bom dia"), last(6.0, "system-1", 5.2, "Bom dia.")];
        let timing = measure(&timeline);
        assert!((timing.first_draft_s[0] - 1.5).abs() < 1e-4);
        assert_eq!(timing.draft_gap_s, [1.0]);
        assert!((timing.final_late_s[0] - 0.8).abs() < 1e-4);
    }

    #[test]
    fn a_sentence_split_between_two_speakers_is_one_sentence_with_two_finals() {
        let timeline = [last(6.0, "system-1", 3.0, "Bom dia."), last(7.0, "system-1-1", 5.0, "Oi."), last(8.0, "mic-1", 7.5, "Tudo bem?")];
        let timing = measure(&timeline);
        assert_eq!(timing.sentences_without_draft, 2);
        assert_eq!(timing.final_late_s, [0.5, 3.0, 2.0]);
    }

    #[test]
    fn model_time_is_kept_apart_for_drafts_and_finals() {
        let heard = |partial, busy_s| Seen { at: 10.0, kind: "heard".into(), partial, calls: 1, busy_s, ..Seen::default() };
        let timing = measure(&[heard(true, 0.7), heard(true, 0.8), heard(false, 1.5)]);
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
